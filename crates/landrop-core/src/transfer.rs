use super::{
    clean_name,
    files::{self, Manifest},
    push, remember, Control, Decision, DiscoveredDevice, Event, Inner, Received, CHUNK_SIZE,
    MAX_ACTIVE,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use landrop_protocol::{decode, encode, FileEntry, Message, MAX_FRAME_SIZE};
use std::{
    collections::HashMap,
    error::Error,
    fmt::{self, Display, Formatter},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const IO_TIMEOUT: Duration = Duration::from_secs(60);
const SMALL: usize = 4096;
const SOURCE_ABORT_REASON: &str = "发送源读取失败";

/// Marks failures which describe the transfer itself. They must be surfaced
/// to the user instead of reopening the same request on a new TCP connection.
/// A lost connection remains an ordinary anyhow error and can use resume.
#[derive(Debug)]
struct TerminalSendError(String);

impl Display for TerminalSendError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for TerminalSendError {}

#[derive(Debug)]
struct TerminalReceiveError(String);

impl Display for TerminalReceiveError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for TerminalReceiveError {}

fn terminal(error: anyhow::Error) -> anyhow::Error {
    anyhow::Error::new(TerminalSendError(error.to_string()))
}

fn is_retryable(error: &anyhow::Error) -> bool {
    !error
        .chain()
        .any(|cause| cause.downcast_ref::<TerminalSendError>().is_some())
}

#[derive(Clone)]
pub(super) enum Outcome {
    Done,
    Cancelled(String),
    Rejected(String),
}

pub(super) fn finish(inner: &Inner, transfer_id: Uuid, result: Result<Outcome>) {
    let mut active = inner.active.lock();
    let cancelled = active
        .remove(&transfer_id)
        .is_some_and(|c| c.cancel.is_cancelled());
    let event = match result {
        Ok(Outcome::Done) => Event::Completed { transfer_id },
        Ok(Outcome::Cancelled(message)) => Event::Cancelled {
            transfer_id,
            message,
        },
        Ok(Outcome::Rejected(message)) => Event::Rejected {
            transfer_id,
            message,
        },
        Err(_) if cancelled => Event::Cancelled {
            transfer_id,
            message: "本机已取消".into(),
        },
        Err(e) => Event::Failed {
            transfer_id,
            message: e.to_string(),
        },
    };
    push(inner, event);
}

async fn read(reader: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<Message> {
    let size = reader.read_u32().await.context("对方已断开连接")? as usize;
    read_payload(reader, limit, size).await
}

async fn read_payload(
    reader: &mut (impl AsyncRead + Unpin),
    limit: usize,
    size: usize,
) -> Result<Message> {
    ensure!(
        (4..=limit.min(MAX_FRAME_SIZE)).contains(&size),
        "数据帧大小无效"
    );
    let mut payload = vec![0; size];
    reader
        .read_exact(&mut payload)
        .await
        .context("接收数据中断")?;
    decode(&payload).context("无法解析传输消息")
}

// The first byte may take as long as the human needs. Once a control frame
// has actually started, a truncated length or payload is a network fault.
async fn control_after_first(reader: &mut (impl AsyncRead + Unpin), first: u8) -> Result<Message> {
    timeout(IO_TIMEOUT, async {
        let mut header = [first, 0, 0, 0];
        reader
            .read_exact(&mut header[1..])
            .await
            .context("控制帧中断")?;
        read_payload(reader, SMALL, u32::from_be_bytes(header) as usize).await
    })
    .await
    .context("控制帧接收中断")?
}
async fn control(reader: &mut (impl AsyncRead + Unpin)) -> Result<Message> {
    let first = reader.read_u8().await.context("对方已断开连接")?;
    control_after_first(reader, first).await
}

pub(super) fn prepare_tcp(stream: &TcpStream) -> Result<()> {
    stream.set_nodelay(true)?;
    // Probe a silently vanished Wi-Fi peer without imposing an application
    // timeout on a live user or sending any new LAN protocol frames.
    let ka = socket2::TcpKeepalive::new().with_time(Duration::from_secs(30));
    #[cfg(any(
        windows,
        target_os = "android",
        target_os = "linux",
        target_os = "macos"
    ))]
    let ka = ka.with_interval(Duration::from_secs(10));
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&ka);
    Ok(())
}

pub(super) async fn next(reader: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<Message> {
    timeout(IO_TIMEOUT, read(reader, limit))
        .await
        .context("等待对方数据超时")?
}
pub(super) async fn write(writer: &mut (impl AsyncWrite + Unpin), msg: &Message) -> Result<()> {
    timeout(IO_TIMEOUT, writer.write_all(&encode(msg)?))
        .await
        .context("写入网络超时")?
        .context("对方已断开连接")
}
async fn notify_cancel(writer: &mut (impl AsyncWrite + Unpin), id: Uuid, reason: &str) {
    let _ = timeout(
        Duration::from_secs(1),
        write(
            writer,
            &Message::Cancel {
                transfer_id: id,
                reason: reason.into(),
            },
        ),
    )
    .await;
}

trait Channel: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Channel for T {}
type Stream = Box<dyn Channel>;

pub(super) async fn incoming(inner: &Inner, stream: TcpStream) -> Result<()> {
    prepare_tcp(&stream)?;
    let port = stream.local_addr()?.port();
    let ip = stream.peer_addr()?.ip();
    incoming_stream(inner, Box::new(stream), port, Some(ip)).await
}

async fn incoming_stream(
    inner: &Inner,
    mut stream: Stream,
    port: u16,
    ip: Option<std::net::IpAddr>,
) -> Result<()> {
    let local = ip.is_none();
    ensure!(!inner.closed.is_cancelled(), "浏览器已断开");
    let Message::Hello {
        device_id,
        name,
        port: peer_port,
    } = next(&mut stream, SMALL).await?
    else {
        bail!("缺少设备信息")
    };
    ensure!(!device_id.is_nil() && device_id != inner.id, "设备标识无效");
    write(
        &mut stream,
        &Message::Hello {
            device_id: inner.id,
            name: inner.name.clone(),
            port,
        },
    )
    .await?;
    let remote = ip.map(|ip| DiscoveredDevice {
        id: device_id,
        name: clean_name(&name),
        address: (ip, peer_port).into(),
        pairing_code: String::new(),
    });
    let code = match next(&mut stream, SMALL).await? {
        Message::PairRequest { code } => code,
        Message::Goodbye if !local => return Ok(()),
        Message::Connect { proof } if !local => {
            let ok = super::direct::inbound(inner, remote.context("缺少来源地址")?, proof);
            let reply = if ok {
                Message::PairAccepted
            } else {
                Message::PairRejected
            };
            write(&mut stream, &reply).await?;
            return Ok(());
        }
        _ => bail!("缺少配对请求"),
    };
    let permitted = ip.is_none_or(|addr| inner.net.attempts.lock().permit(addr));
    if !permitted || !super::authorize(inner, device_id, &code, local) {
        write(&mut stream, &Message::PairRejected).await?;
        return Ok(());
    }
    if let Some(dev) = remote {
        inner.net.attempts.lock().success(dev.address.ip());
        inner.net.view.lock().last_tcp = format!("收到来自 {} 的连接", dev.address.ip());
        if dev.address.port() != 0 {
            super::direct::remember_history(inner, &dev);
            push(inner, Event::DeviceFound(dev));
        }
    }
    write(&mut stream, &Message::PairAccepted).await?;
    let Message::Offer {
        transfer_id: id,
        files,
    } = next(&mut stream, files::MAX_MANIFEST_BYTES + 1024).await?
    else {
        bail!("未收到文件清单")
    };
    let total = match files::validate_manifest(&files) {
        Ok(size) => size,
        Err(e) => {
            write(
                &mut stream,
                &Message::Reject {
                    transfer_id: id,
                    reason: "文件清单或路径无效".into(),
                },
            )
            .await?;
            return Err(e);
        }
    };
    let checkpoint_path =
        super::resume::ResumeCheckpoint::checkpoint_path(&inner.download_dir.lock(), id);
    let resume_available = super::resume::ResumeCheckpoint::load(&checkpoint_path)
        .ok()
        .is_some_and(|c| c.matches(id, &files))
        || inner.model.lock().phase(id) == Some(super::Phase::Failed);
    let (rx, cancel) = register(inner, id, resume_available)?;
    // Publish only after the decision channel exists. A very fast UI is valid.
    push(
        inner,
        Event::IncomingTransfer {
            transfer_id: id,
            device_id,
            device_name: clean_name(&name),
            local,
            files: files.clone(),
        },
    );
    let job = Inbound {
        inner,
        id,
        files,
        total,
        cancel,
    };
    let result = job.receive(&mut stream, rx).await;
    if result.is_err() {
        notify_cancel(&mut stream, id, "对方接收失败").await;
    }
    finish(inner, id, result);
    Ok(())
}

fn register(
    inner: &Inner,
    id: Uuid,
    resume_available: bool,
) -> Result<(oneshot::Receiver<Decision>, CancellationToken)> {
    let (tx, rx) = oneshot::channel();
    let cancel = inner.closed.child_token();
    let mut active = inner.active.lock();
    ensure!(
        !id.is_nil()
            && !active.contains_key(&id)
            && (!inner.model.lock().contains(id)
                || inner.model.lock().phase(id) == Some(super::Phase::Failed))
            && active.len() < MAX_ACTIVE,
        "请求过多或传输编号重复"
    );
    active.insert(
        id,
        Control {
            decision: Some(tx),
            cancel: cancel.clone(),
        },
    );
    if resume_available {
        // A previously paired sender that reconnects with the same manifest
        // is resumed without a second human click. The first connection still
        // requires the normal approval path.
        let _ = active
            .get_mut(&id)
            .and_then(|c| c.decision.take())
            .map(|tx| tx.send(Decision::Desktop));
    }
    Ok((rx, cancel))
}

struct Inbound<'a> {
    inner: &'a Inner,
    id: Uuid,
    files: Vec<FileEntry>,
    total: u64,
    cancel: CancellationToken,
}

fn checkpoint_files_are_present(
    stage: &std::path::Path,
    files: &[FileEntry],
    checkpoint: &super::resume::ResumeCheckpoint,
) -> bool {
    checkpoint.files.iter().zip(files).all(|(saved, entry)| {
        entry.is_dir
            || saved.offset == 0
            || std::fs::metadata(stage.join(&entry.relative_path))
                .ok()
                .is_some_and(|meta| meta.is_file() && meta.len() == saved.offset)
    })
}

impl Inbound<'_> {
    async fn receive(
        self,
        stream: &mut Stream,
        decision: oneshot::Receiver<Decision>,
    ) -> Result<Outcome> {
        let id = self.id;
        let decision = tokio::select! {
            biased;
            _=self.cancel.cancelled()=> {
                notify_cancel(stream,id,"接收端已取消").await;
                return Ok(Outcome::Cancelled("已取消接收".into()));
            }
            // Never drop a partially read Cancel when the UI responds at
            // the same time: a single-byte read is cancellation-safe.
            first=stream.read_u8()=> {
                let first = first.context("对方已断开连接")?;
                return tokio::select! {
                    biased;
                    _=self.cancel.cancelled()=>Ok(Outcome::Cancelled("已取消接收".into())),
                    msg=control_after_first(stream,first)=>remote_outcome(msg?,id)
                };
            }
            // Human decisions have no deadline. Cancellation and peer EOF still win.
            result=decision=>result.context("接收请求已关闭")?,
        };
        if matches!(decision, Decision::Reject) {
            write(
                stream,
                &Message::Reject {
                    transfer_id: id,
                    reason: "对方拒绝了传输".into(),
                },
            )
            .await?;
            return Ok(Outcome::Rejected("已拒绝接收".into()));
        }
        let browser = matches!(decision, Decision::Temporary(_));
        let root = self.inner.download_dir.lock().clone();
        let stage_path = root.join(format!(".landrop-partial-{id}"));
        fs::create_dir_all(&stage_path)
            .await
            .context("无法创建接收缓存")?;
        let checkpoint_path = super::resume::ResumeCheckpoint::checkpoint_path(&root, id);
        let mut checkpoint = match super::resume::ResumeCheckpoint::load(&checkpoint_path) {
            Ok(existing)
                if existing.matches(id, &self.files)
                    && checkpoint_files_are_present(&stage_path, &self.files, &existing) =>
            {
                existing
            }
            _ => {
                let fresh = super::resume::ResumeCheckpoint::new(id, &self.files)?;
                fresh.save_atomic(&checkpoint_path)?;
                fresh
            }
        };
        let committed: u64 = checkpoint.files.iter().map(|f| f.offset).sum();
        let mut space =
            super::Reservation::new(root.clone(), self.total.saturating_sub(committed)).await?;
        push(
            self.inner,
            Event::Accepted {
                transfer_id: id,
                browser,
            },
        );
        let result: Result<Outcome> = tokio::select! {
            biased;
            _=self.cancel.cancelled()=>{
                notify_cancel(stream,id,"接收端已取消").await;
                Ok(Outcome::Cancelled("已取消接收".into()))
            }
            result=async{
                write(stream,&Message::Accept{transfer_id:id}).await?;
                self.receive_files(stream,&stage_path,&mut space,&mut checkpoint,&checkpoint_path).await
            }=>result,
        };
        if !matches!(result, Ok(Outcome::Done)) {
            if matches!(result, Ok(Outcome::Cancelled(_)) | Ok(Outcome::Rejected(_)))
                || result.as_ref().is_err_and(|error| {
                    error
                        .chain()
                        .any(|cause| cause.downcast_ref::<TerminalReceiveError>().is_some())
                })
            {
                let _ = fs::remove_file(&checkpoint_path).await;
                let _ = fs::remove_dir_all(&stage_path).await;
            }
            return result;
        }
        match decision {
            Decision::Desktop => {
                let stage = stage_path.clone();
                tokio::task::spawn_blocking(move || files::publish(&stage, &root)).await??;
            }
            Decision::Temporary(tx) => {
                let directory = tempfile::Builder::new()
                    .prefix(".landrop-in-")
                    .tempdir_in(&root)
                    .context("无法创建临时接收目录")?;
                for item in std::fs::read_dir(&stage_path)? {
                    let item = item?;
                    std::fs::rename(item.path(), directory.path().join(item.file_name()))?;
                }
                let _ = std::fs::remove_dir(&stage_path);
                tx.send(Received {
                    directory,
                    files: self.files,
                })
                .map_err(|_| anyhow!("浏览器会话已关闭，没有保留临时文件"))?;
            }
            Decision::Reject => unreachable!(),
        }
        let _ = fs::remove_file(&checkpoint_path).await;
        // New peers acknowledge the commit with the existing TransferDone
        // frame. Legacy senders simply close after their last write.
        let _ = write(stream, &Message::TransferDone { transfer_id: id }).await;
        Ok(Outcome::Done)
    }

    async fn receive_files(
        &self,
        stream: &mut Stream,
        root: &std::path::Path,
        space: &mut super::Reservation,
        checkpoint: &mut super::resume::ResumeCheckpoint,
        checkpoint_path: &std::path::Path,
    ) -> Result<Outcome> {
        let id = self.id;
        let mut offsets: Vec<u64> = checkpoint.files.iter().map(|f| f.offset).collect();
        for f in &self.files {
            let path = root.join(&f.relative_path);
            if f.is_dir {
                fs::create_dir_all(path).await.context("创建接收目录失败")?;
            } else {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).await.context("创建父目录失败")?;
                }
                let offset = offsets
                    .get(
                        self.files
                            .iter()
                            .position(|x| x.relative_path == f.relative_path)
                            .unwrap(),
                    )
                    .copied()
                    .unwrap_or_default();
                if offset == 0 {
                    let file = fs::File::create(&path).await.context("创建接收文件失败")?;
                    file.set_len(0).await?;
                } else {
                    let meta = fs::metadata(&path).await.context("恢复文件不存在")?;
                    ensure!(meta.len() == offset, "恢复文件长度与检查点不一致");
                }
            }
        }
        // A reconnecting sender explicitly asks for the durable offsets. The
        // first-ever transfer may begin directly with FileChunk for wire
        // compatibility with 0.3.0 peers.
        let first = next(stream, CHUNK_SIZE + 1024).await?;
        let mut first = match first {
            Message::ResumeRequest {
                transfer_id,
                manifest_hash,
            } if transfer_id == id && manifest_hash == checkpoint.manifest_hash => {
                write(
                    stream,
                    &Message::ResumePlan {
                        transfer_id: id,
                        offsets: offsets.clone(),
                    },
                )
                .await?;
                None
            }
            Message::ResumeRequest { transfer_id, .. } if transfer_id == id => {
                write(
                    stream,
                    &Message::ResumeReject {
                        transfer_id: id,
                        reason: "恢复清单已变化".into(),
                    },
                )
                .await?;
                bail!("恢复清单不匹配")
            }
            message => Some(message),
        };
        let mut handles = HashMap::<usize, fs::File>::new();
        let mut completed: u64 = offsets.iter().sum();
        loop {
            let message = match first {
                Some(message) => {
                    // Only the first iteration uses the already-read frame.
                    // Subsequent iterations read from the socket below.
                    first = None;
                    message
                }
                None => next(stream, CHUNK_SIZE + 1024).await?,
            };
            match message {
                Message::FileChunk {
                    transfer_id,
                    file_index,
                    offset,
                    data,
                    // Old clients leave last=false on exact 1 MiB multiples.
                    // The approved byte count and TransferDone are authoritative.
                    ..
                } if transfer_id == id => {
                    let index = file_index as usize;
                    let f = self.files.get(index).context("文件编号无效")?;
                    ensure!(
                        !f.is_dir && !data.is_empty() && data.len() <= CHUNK_SIZE,
                        "分块长度或文件类型无效"
                    );
                    let end = offsets[index]
                        .checked_add(data.len() as u64)
                        .context("文件偏移溢出")?;
                    ensure!(offset == end && end <= f.size, "文件分块偏移不正确");
                    if offsets[index] == 0 {
                        ensure!(handles.len() < 64, "交错文件过多");
                        let file = fs::File::create(root.join(&f.relative_path))
                            .await
                            .context("不能创建接收文件")?;
                        handles.insert(index, file);
                    }
                    let handle = if let Some(handle) = handles.get_mut(&index) {
                        handle
                    } else {
                        let mut file = fs::OpenOptions::new()
                            .write(true)
                            .open(root.join(&f.relative_path))
                            .await
                            .context("恢复文件无法打开")?;
                        file.seek(std::io::SeekFrom::Start(offsets[index]))
                            .await
                            .context("恢复文件无法定位")?;
                        handles.entry(index).or_insert(file)
                    };
                    handle
                        .write_all(&data)
                        .await
                        .context("写入接收文件失败，请检查剩余空间")?;
                    if end == f.size {
                        handle.flush().await.context("文件写入未完成")?;
                        handles.remove(&index);
                    }
                    offsets[index] = end;
                    checkpoint.set_offset(index, end)?;
                    checkpoint.save_atomic(checkpoint_path)?;
                    completed += data.len() as u64;
                    space.written(data.len() as u64);
                    push(
                        self.inner,
                        Event::Progress {
                            transfer_id: id,
                            completed,
                            total: self.total,
                            current_file: f.relative_path.clone(),
                        },
                    );
                }
                Message::TransferDone { transfer_id } if transfer_id == id => {
                    ensure!(
                        self.files
                            .iter()
                            .zip(offsets)
                            .all(|(f, bytes)| f.size == bytes),
                        "文件未完整接收"
                    );
                    return Ok(Outcome::Done);
                }
                other => return remote_outcome(other, id),
            }
        }
    }
}

fn remote_outcome(msg: Message, id: Uuid) -> Result<Outcome> {
    match msg {
        Message::Cancel {
            transfer_id,
            reason,
        } if transfer_id == id && reason == SOURCE_ABORT_REASON => {
            Err(anyhow::Error::new(TerminalReceiveError(reason)))
        }
        Message::Cancel {
            transfer_id,
            reason,
        } if transfer_id == id => Ok(Outcome::Cancelled(reason)),
        Message::Reject {
            transfer_id,
            reason,
        } if transfer_id == id => Ok(Outcome::Rejected(reason)),
        _ => bail!("对方返回了不匹配的传输消息"),
    }
}

type StreamInput = tokio::sync::mpsc::Receiver<Vec<u8>>;
pub(super) enum Source {
    Disk(Vec<PathBuf>, bool),
    Stream(Vec<FileEntry>, u64, StreamInput),
}

pub(super) async fn send(
    inner: &Inner,
    device: DiscoveredDevice,
    source: Source,
    id: Uuid,
    cancel: &CancellationToken,
    local: Option<Arc<Inner>>,
) -> Result<Outcome> {
    let retryable = matches!(&source, Source::Disk(_, _)) && local.is_none();
    let (paths, keep_folder) = match source {
        Source::Disk(paths, keep_folder) => (Some(paths), keep_folder),
        other => {
            return send_once(inner, device, other, id, cancel, local, false).await;
        }
    };
    for attempt in 0..=5u32 {
        if cancel.is_cancelled() {
            return Ok(Outcome::Cancelled("已取消发送".into()));
        }
        let result = send_once(
            inner,
            device.clone(),
            Source::Disk(paths.clone().unwrap(), keep_folder),
            id,
            cancel,
            local.clone(),
            attempt > 0,
        )
        .await;
        match result {
            Ok(outcome @ (Outcome::Done | Outcome::Cancelled(_) | Outcome::Rejected(_))) => {
                return Ok(outcome)
            }
            // Only transport failures reach the resume path. Authentication,
            // manifest and source failures carry TerminalSendError and are
            // returned immediately so a bad request cannot be replayed.
            Err(error) if retryable && is_retryable(&error) && attempt < 5 => {
                tokio::time::sleep(Duration::from_millis(300 * (attempt as u64 + 1))).await;
            }
            Err(error) => return Err(error),
        }
    }
    Err(anyhow!("恢复连接失败"))
}

async fn send_once(
    inner: &Inner,
    device: DiscoveredDevice,
    source: Source,
    id: Uuid,
    cancel: &CancellationToken,
    local: Option<Arc<Inner>>,
    resume: bool,
) -> Result<Outcome> {
    let direct = local.is_some();
    let prepare = async {
        let (manifest, input) = match source {
            Source::Disk(paths, keep_folder) => {
                let scan_cancel = cancel.clone();
                let result = tokio::task::spawn_blocking(move || {
                    Manifest::collect(paths, scan_cancel, keep_folder)
                })
                .await
                .context("无法扫描发送文件")?;
                (result.map_err(terminal)?, None)
            }
            Source::Stream(entries, total, rx) => (
                Manifest {
                    entries,
                    total,
                    sources: vec![],
                },
                Some(rx),
            ),
        };
        let mut stream: Stream = if let Some(recipient) = local {
            ensure!(!recipient.closed.is_cancelled(), "浏览器已断开");
            let (client, server) = tokio::io::duplex(256 * 1024);
            tokio::spawn(async move {
                if let Err(error) = incoming_stream(&recipient, Box::new(server), 0, None).await {
                    push(&recipient, Event::Info(format!("本机传输中断：{error}")));
                }
            });
            Box::new(client)
        } else {
            let tcp = timeout(Duration::from_secs(12), TcpStream::connect(device.address))
                .await
                .context("连接设备超时")?
                .map_err(|e| {
                    inner.net.view.lock().last_tcp = format!("连接 {} 失败：{e}", device.address);
                    anyhow!("无法连接设备，请检查网络和防火墙：{e}")
                })?;
            prepare_tcp(&tcp)?;
            Box::new(tcp)
        };
        let local_port = if direct {
            0
        } else {
            inner.model.lock().port.unwrap_or_default()
        };
        write(
            &mut stream,
            &Message::Hello {
                device_id: inner.id,
                name: inner.name.clone(),
                port: local_port,
            },
        )
        .await?;
        let Message::Hello {
            device_id: peer,
            port,
            ..
        } = next(&mut stream, SMALL).await?
        else {
            bail!("设备未响应")
        };
        // A successful TCP connection to a different device is a terminal
        // selection error. Retrying it would replay the same offer to an
        // endpoint the user did not choose.
        if !peer.is_nil() && peer != device.id {
            return Err(terminal(anyhow!("设备身份已变化，请重新选择")));
        }
        write(
            &mut stream,
            &Message::PairRequest {
                code: device.pairing_code.clone(),
            },
        )
        .await?;
        let paired = matches!(next(&mut stream, SMALL).await?, Message::PairAccepted);
        if !direct {
            remember(inner, device.id, paired);
            if paired {
                super::direct::remember_history(inner, &device);
            }
            inner.net.view.lock().last_tcp = format!(
                "已连接 {} · {}",
                device.address,
                if paired {
                    "配对通过"
                } else {
                    "配对被拒绝"
                }
            );
        }
        if !paired {
            return Err(terminal(anyhow!("配对失败，请核对对方的六位配对码")));
        }
        let acknowledge = direct || (!peer.is_nil() && port != 0);
        Ok::<_, anyhow::Error>((manifest, stream, acknowledge, input))
    };
    let (manifest, mut stream, acknowledge, input) = tokio::select! {
        biased;
        _=cancel.cancelled()=>return Ok(Outcome::Cancelled("已取消发送".into())),
        result=prepare=>result?,
    };
    push(
        inner,
        Event::Waiting {
            transfer_id: id,
            files: manifest.entries.clone(),
        },
    );
    write(
        &mut stream,
        &Message::Offer {
            transfer_id: id,
            files: manifest.entries.clone(),
        },
    )
    .await?;
    let response = tokio::select! {
        biased;
        _=cancel.cancelled()=>{
            notify_cancel(&mut stream,id,"发送端已取消").await;
            return Ok(Outcome::Cancelled("已取消发送".into()));
        }
        result=control(&mut stream)=>result?,
    };
    if !matches!(response,Message::Accept{transfer_id} if transfer_id==id) {
        return remote_outcome(response, id);
    }
    push(
        inner,
        Event::Accepted {
            transfer_id: id,
            browser: false,
        },
    );
    let (mut reader, mut writer) = tokio::io::split(stream);
    let offsets = if resume {
        let hash = super::resume::manifest_hash(&manifest.entries);
        write(
            &mut writer,
            &Message::ResumeRequest {
                transfer_id: id,
                manifest_hash: hash,
            },
        )
        .await?;
        match control(&mut reader).await? {
            Message::ResumePlan {
                transfer_id,
                offsets,
            } if transfer_id == id => {
                ensure!(
                    offsets.len() == manifest.entries.len(),
                    "恢复计划文件数量不匹配"
                );
                offsets
            }
            Message::ResumeReject { reason, .. } => {
                return Err(terminal(anyhow!("无法恢复传输：{reason}")))
            }
            _ => bail!("接收端未返回恢复计划"),
        }
    } else {
        vec![0; manifest.entries.len()]
    };
    let remote = control(&mut reader);
    tokio::pin!(remote);
    let stream_source = input.is_some();
    let sent = tokio::select! {
        biased;
        msg=&mut remote=>return remote_outcome(msg?,id),
        result=write_files(inner,&mut writer,id,manifest,cancel,input,offsets)=>match result {
            Ok(outcome) => outcome,
            Err(error) => {
                if stream_source {
                    notify_cancel(&mut writer, id, SOURCE_ABORT_REASON).await;
                }
                return Err(error);
            }
        },
        // If the peer stops reading part-way through a frame, a Cancel frame
        // cannot be interleaved. Bound the wait and let EOF discard staging.
        _=async{cancel.cancelled().await;tokio::time::sleep(Duration::from_millis(800)).await;}=>{
            return Ok(Outcome::Cancelled("已取消发送".into()));
        }
    };
    if !matches!(sent, Outcome::Done) || !acknowledge {
        return Ok(sent);
    }
    let reply = tokio::select! {
        biased;
        r=timeout(IO_TIMEOUT,remote)=>r.context("等待接收端落盘确认超时")??,
        _=cancel.cancelled()=>return Ok(Outcome::Cancelled("已取消等待确认，对方可能已收到文件".into())),
    };
    match reply {
        Message::TransferDone { transfer_id } if transfer_id == id => Ok(Outcome::Done),
        msg => remote_outcome(msg, id),
    }
}

async fn write_files(
    inner: &Inner,
    writer: &mut (impl AsyncWrite + Unpin),
    id: Uuid,
    manifest: Manifest,
    cancel: &CancellationToken,
    mut input: Option<StreamInput>,
    offsets: Vec<u64>,
) -> Result<Outcome> {
    let mut completed: u64 = offsets.iter().sum();
    if offsets.len() != manifest.entries.len() {
        return Err(terminal(anyhow!("恢复计划文件数量不匹配")));
    }
    for (index, entry) in manifest.entries.iter().enumerate() {
        if cancel.is_cancelled() {
            notify_cancel(writer, id, "发送端已取消").await;
            return Ok(Outcome::Cancelled("已取消发送".into()));
        }
        if entry.is_dir {
            continue;
        }
        let mut file = if input.is_none() {
            Some(
                fs::File::open(&manifest.sources[index])
                    .await
                    .map_err(|error| terminal(anyhow!("源文件无法打开：{error}")))?,
            )
        } else {
            None
        };
        let mut offset = offsets[index];
        if offset > entry.size {
            return Err(terminal(anyhow!("恢复偏移超出文件大小")));
        }
        if input.is_some() && offset != 0 {
            return Err(terminal(anyhow!("文档流无法从恢复偏移重放")));
        }
        if offset > 0 && input.is_none() {
            file.as_mut()
                .ok_or_else(|| terminal(anyhow!("缺少恢复源文件")))?
                .seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(|error| terminal(anyhow!("源文件无法定位到恢复偏移：{error}")))?;
        }
        while offset < entry.size {
            if cancel.is_cancelled() {
                notify_cancel(writer, id, "发送端已取消").await;
                return Ok(Outcome::Cancelled("已取消发送".into()));
            }
            let size = (entry.size - offset).min(CHUNK_SIZE as u64) as usize;
            let data = if let Some(rx) = input.as_mut() {
                let bytes = stream_chunk(rx, cancel, writer, id).await?;
                ensure!(bytes.len() == size, "上传内容与确认清单不符");
                bytes
            } else {
                let mut bytes = vec![0; size];
                file.as_mut()
                    .ok_or_else(|| terminal(anyhow!("缺少源文件")))?
                    .read_exact(&mut bytes)
                    .await
                    .map_err(|error| terminal(anyhow!("源文件已改变或读取失败：{error}")))?;
                bytes
            };
            offset += size as u64;
            write(
                writer,
                &Message::FileChunk {
                    transfer_id: id,
                    file_index: index as u32,
                    offset,
                    data,
                    last: offset == entry.size,
                },
            )
            .await?;
            completed += size as u64;
            push(
                inner,
                Event::Progress {
                    transfer_id: id,
                    completed,
                    total: manifest.total,
                    current_file: entry.relative_path.clone(),
                },
            );
        }
        if let Some(file) = file {
            let size = file
                .metadata()
                .await
                .map_err(|error| terminal(anyhow!("无法检查源文件：{error}")))?
                .len();
            if size != entry.size {
                return Err(terminal(anyhow!("发送期间文件大小发生变化")));
            }
        }
    }
    // EOF alone is not success. Both SAF and multipart must verify the full
    // input, including zero-length files, before committing with an empty block.
    if let Some(rx) = input.as_mut() {
        ensure!(
            stream_chunk(rx, cancel, writer, id).await?.is_empty(),
            "上传清单之外的数据"
        );
    }
    if cancel.is_cancelled() {
        notify_cancel(writer, id, "发送端已取消").await;
        return Ok(Outcome::Cancelled("已取消发送".into()));
    }
    write(writer, &Message::TransferDone { transfer_id: id }).await?;
    Ok(Outcome::Done)
}

async fn stream_chunk(
    rx: &mut StreamInput,
    cancel: &CancellationToken,
    writer: &mut (impl AsyncWrite + Unpin),
    id: Uuid,
) -> Result<Vec<u8>> {
    tokio::select! {
        biased;
        _=cancel.cancelled()=>{
            notify_cancel(writer,id,"发送端已取消").await;
            bail!("已取消发送")
        },
        chunk=timeout(IO_TIMEOUT,rx.recv())=>chunk.context("已同意，但发送端没有继续提供数据")?.context("源文件读取或上传中断"),
    }
}
