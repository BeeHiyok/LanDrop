//! Shared LanDrop runtime. Native and Web controls both observe the same
//! transfer registry. Neither has to consume the other client's messages.
mod delivery;
mod files;
pub use delivery::{Delivery, DownloadKind};
mod space;
pub use space::{usable_bytes, Reservation};
mod state;
mod transfer;

use anyhow::{Context, Result};
pub use files::{validate_manifest, validate_relative};
use landrop_protocol::FileEntry;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
pub use state::{DeviceView, Direction, Phase, Snapshot, TransferView};
use std::{
    collections::{HashMap, VecDeque},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    net::{TcpListener, UdpSocket},
    runtime::Runtime,
    sync::{broadcast, oneshot, watch, Semaphore},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DISCOVERY_PORT: u16 = 39001;
const DISCOVERY_MAGIC: &str = "LANDROP1";
pub const CHUNK_SIZE: usize = 1024 * 1024;
const MAX_ACTIVE: usize = 16;

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredDevice {
    pub id: Uuid,
    pub name: String,
    pub address: SocketAddr,
    #[serde(skip)]
    pub pairing_code: String,
}

#[derive(Debug, Clone, Serialize)]
pub enum Event {
    Ready {
        port: u16,
        pairing_code: String,
    },
    DeviceFound(DiscoveredDevice),
    Preparing {
        transfer_id: Uuid,
        peer: String,
        local: bool,
    },
    /// A browser actually requested an attachment, after the staging job.
    DownloadStarted {
        transfer_id: Uuid,
        peer: String,
        direction: Direction,
        name: String,
        size: u64,
        kind: DownloadKind,
    },
    Waiting {
        transfer_id: Uuid,
        files: Vec<FileEntry>,
    },
    IncomingTransfer {
        transfer_id: Uuid,
        device_id: Uuid,
        device_name: String,
        local: bool,
        files: Vec<FileEntry>,
    },
    Accepted {
        transfer_id: Uuid,
        browser: bool,
    },
    Progress {
        transfer_id: Uuid,
        completed: u64,
        total: u64,
        current_file: String,
    },
    Completed {
        transfer_id: Uuid,
    },
    Rejected {
        transfer_id: Uuid,
        message: String,
    },
    Cancelled {
        transfer_id: Uuid,
        message: String,
    },
    Failed {
        transfer_id: Uuid,
        message: String,
    },
    Info(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct PeerStore {
    trusted: Vec<Uuid>,
    paired: Vec<Uuid>,
    #[serde(skip)]
    pin: String,
}

pub struct Received {
    pub directory: TempDir,
    pub files: Vec<FileEntry>,
}

enum Decision {
    Reject,
    Desktop,
    Temporary(oneshot::Sender<Received>),
}

struct Control {
    decision: Option<oneshot::Sender<Decision>>,
    cancel: CancellationToken,
}

struct Inner {
    events: Mutex<EventLog>,
    event_tx: broadcast::Sender<Event>,
    change: watch::Sender<u64>,
    model: Mutex<state::Model>,
    active: Mutex<HashMap<Uuid, Control>>,
    peers: Mutex<PeerStore>,
    storage_dir: PathBuf,
    download_dir: Arc<Mutex<PathBuf>>,
    id: Uuid,
    name: String,
    closed: CancellationToken,
}

pub struct Core {
    runtime: tokio::runtime::Handle,
    _owner: Option<Runtime>,
    inner: Arc<Inner>,
    started: AtomicBool,
}

impl Core {
    pub fn new(name: impl Into<String>, store: impl Into<PathBuf>) -> Result<Self> {
        Self::new_with_download_dir(name, store, download_dir())
    }
    pub fn new_with_download_dir(
        name: impl Into<String>,
        store: impl Into<PathBuf>,
        downloads: impl Into<PathBuf>,
    ) -> Result<Self> {
        let storage_dir = store.into();
        let download_dir = downloads.into();
        for path in [&storage_dir, &download_dir] {
            std::fs::create_dir_all(path).with_context(|| format!("create {}", path.display()))?;
        }
        let id_path = storage_dir.join("device-id");
        let id = match std::fs::read_to_string(&id_path)
            .ok()
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                std::fs::write(id_path, id.to_string())?;
                id
            }
        };
        let peers = std::fs::read(storage_dir.join("peers.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("landrop-core")
            .build()?;
        let mut core = Self::build(
            rt.handle().clone(),
            storage_dir,
            Arc::new(Mutex::new(download_dir)),
            id,
            name.into(),
            peers,
        );
        core._owner = Some(rt);
        Ok(core)
    }

    fn build(
        runtime: tokio::runtime::Handle,
        storage_dir: PathBuf,
        download_dir: Arc<Mutex<PathBuf>>,
        id: Uuid,
        name: String,
        mut peers: PeerStore,
    ) -> Self {
        peers.pin = fresh_pin("");
        Self {
            runtime,
            _owner: None,
            started: AtomicBool::new(false),
            inner: Arc::new(Inner {
                events: Mutex::default(),
                event_tx: broadcast::channel(128).0,
                change: watch::channel(0).0,
                model: Mutex::new(state::Model::default()),
                active: Mutex::new(HashMap::new()),
                peers: Mutex::new(peers),
                storage_dir,
                download_dir,
                id,
                name: clean_name(&name),
                closed: CancellationToken::new(),
            }),
        }
    }

    /// A Web tab's session has a separate decision queue, not a second
    /// network listener. It uses bounded in-memory pipes on the host runtime.
    pub fn browser_endpoint(&self, platform: &str) -> Self {
        let id = Uuid::new_v4();
        let name = format!(
            "{} · {}",
            platform,
            id.simple().to_string()[..4].to_ascii_uppercase()
        );
        Self::build(
            self.runtime.clone(),
            PathBuf::new(),
            self.inner.download_dir.clone(),
            id,
            name,
            PeerStore::default(),
        )
    }
    pub fn disconnect_browser(&self) {
        if self._owner.is_none() {
            self.inner.closed.cancel();
        }
    }
    pub fn device_id(&self) -> Uuid {
        self.inner.id
    }
    pub fn pairing_code(&self) -> String {
        self.inner.peers.lock().pin.clone()
    }
    pub fn name(&self) -> &str {
        &self.inner.name
    }
    pub fn download_dir(&self) -> PathBuf {
        self.inner.download_dir.lock().clone()
    }
    /// Native settings only. Browser endpoints have no persistent profile.
    pub fn profile_dir(&self) -> Option<&Path> {
        self._owner
            .as_ref()
            .map(|_| self.inner.storage_dir.as_path())
    }
    /// Only called by the native user, never via the Web API. Existing
    /// transfers keep their original staging directory on the same volume.
    pub fn set_download_dir(&self, path: PathBuf) -> Result<()> {
        anyhow::ensure!(
            self._owner.is_some() && path.is_absolute() && path.is_dir(),
            "接收目录不存在"
        );
        tempfile::Builder::new()
            .prefix(".landrop-check-")
            .tempfile_in(&path)
            .context("接收目录不可写")?
            .close()?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.inner.storage_dir)?;
        serde_json::to_writer(tmp.as_file_mut(), &path)?;
        tmp.persist(self.inner.storage_dir.join("receive-dir.json"))?;
        *self.inner.download_dir.lock() = path;
        Ok(())
    }
    pub fn restore_download_dir(&self) -> Result<()> {
        let config = self.inner.storage_dir.join("receive-dir.json");
        if config.exists() {
            let path: PathBuf = serde_json::from_slice(&std::fs::read(config)?)?;
            anyhow::ensure!(
                path.is_absolute() && path.is_dir(),
                "上次选择的接收目录不可用，已改用默认目录"
            );
            *self.inner.download_dir.lock() = path;
        }
        Ok(())
    }

    pub fn start(&self) {
        self.start_on(Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT);
    }

    /// Bind an isolated endpoint for local peers and integration tests.
    /// Port zero disables UDP discovery but keeps the TCP listener.
    pub fn start_on(&self, bind: Ipv4Addr, discovery_port: u16) {
        let _ = self.start_listener(bind, discovery_port, None);
    }

    /// Reserve a private discovery socket for a loopback peer. Never release
    /// the ephemeral port between finding it and handing it to the runtime.
    pub fn start_isolated(&self) -> Result<SocketAddr> {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.set_nonblocking(true)?;
        let addr = socket.local_addr()?;
        anyhow::ensure!(
            self.start_listener(Ipv4Addr::LOCALHOST, addr.port(), Some(socket)),
            "端点已启动或仅支持浏览器连接"
        );
        Ok(addr)
    }

    fn start_listener(
        &self,
        bind: Ipv4Addr,
        discovery_port: u16,
        reserved: Option<std::net::UdpSocket>,
    ) -> bool {
        if self._owner.is_none() || self.started.swap(true, Ordering::AcqRel) {
            return false;
        }
        let inner = self.inner.clone();
        self.runtime.spawn(async move {
            if let Err(e) = listen(inner.clone(), bind, discovery_port, reserved).await {
                push(&inner, Event::Info(format!("监听失败：{e}")));
            }
        });
        true
    }
    /// Bounded compatibility queue. Use snapshot() to recover after lag.
    pub fn poll_events(&self) -> Vec<Event> {
        let mut log = self.inner.events.lock();
        log.weight = 0;
        log.queue.drain(..).map(|(_, event)| event).collect()
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.event_tx.subscribe()
    }
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.inner.change.subscribe()
    }
    /// Look up one producer's state without cloning the entire UI snapshot
    /// (device list, file names, progress and recent history) for every block.
    pub fn transfer_phase(&self, id: Uuid) -> Option<Phase> {
        self.inner.model.lock().phase(id)
    }
    pub fn snapshot(&self) -> Snapshot {
        let peers = self.inner.peers.lock();
        let model = self.inner.model.lock();
        Snapshot {
            device_id: self.device_id(),
            name: self.name().into(),
            pairing_code: peers.pin.clone(),
            port: model.port,
            warning: model.warning.clone(),
            devices: model.devices(&peers.paired),
            transfers: model.transfers(),
        }
    }
    /// Never use the code supplied by a discovery beacon as a user decision.
    pub fn resolve_device(&self, id: Uuid, code: &str) -> Result<DiscoveredDevice> {
        let mut d = self
            .inner
            .model
            .lock()
            .resolve(id)
            .context("设备已离线，请重新选择")?;
        let paired = self.inner.peers.lock().paired.contains(&id);
        anyhow::ensure!(
            (paired && code.is_empty())
                || (code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())),
            "请输入对方的六位配对码"
        );
        d.pairing_code = code.to_owned();
        Ok(d)
    }
    fn decide(&self, id: Uuid, decision: Decision) -> bool {
        self.inner
            .active
            .lock()
            .get_mut(&id)
            .filter(|c| !c.cancel.is_cancelled())
            .and_then(|c| c.decision.take())
            .is_some_and(|tx| tx.send(decision).is_ok())
    }
    pub fn accept_transfer(&self, id: Uuid, accepted: bool) -> bool {
        self.decide(
            id,
            if accepted {
                Decision::Desktop
            } else {
                Decision::Reject
            },
        )
    }
    /// Only the browser that won the confirmation can own the temporary
    /// artifacts. No path in the user's download directory is ever looked up.
    pub fn accept_temporary(&self, id: Uuid) -> Option<oneshot::Receiver<Received>> {
        let (tx, rx) = oneshot::channel();
        self.decide(id, Decision::Temporary(tx)).then_some(rx)
    }
    pub fn cancel_transfer(&self, id: Uuid) -> bool {
        let active = self.inner.active.lock();
        let Some(control) = active.get(&id) else {
            return false;
        };
        if control.cancel.is_cancelled() {
            return false;
        }
        control.cancel.cancel();
        true
    }
    pub fn send_paths(&self, device: DiscoveredDevice, paths: Vec<PathBuf>) -> Uuid {
        self.enqueue(device, transfer::Source::Disk(paths, false), None, None)
    }
    /// Preserve a selected folder itself, not just the children. The original
    /// send_paths continues to accept roots for compatibility with callers.
    pub fn send_selection(&self, device: DiscoveredDevice, paths: Vec<PathBuf>) -> Uuid {
        self.enqueue(device, transfer::Source::Disk(paths, true), None, None)
    }

    pub fn send_to_browser(&self, endpoint: &Core, paths: Vec<PathBuf>) -> Uuid {
        self.enqueue(
            endpoint.descriptor(),
            transfer::Source::Disk(paths, true),
            Some(endpoint.inner.clone()),
            None,
        )
    }
    /// Submit a validated browser manifest only. The HTTP layer retains the
    /// sole producer and must not read its request body until approval.
    pub fn offer_upload(
        &self,
        target: Option<&Core>,
        device: Option<DiscoveredDevice>,
        files: Vec<FileEntry>,
        cancel: CancellationToken,
    ) -> Result<(Uuid, tokio::sync::mpsc::Sender<Vec<u8>>)> {
        anyhow::ensure!(files.iter().all(|f| !f.is_dir), "上传只支持文件清单");
        let (device, local) = match (target, device) {
            (Some(host), None)
                if self._owner.is_none()
                    && host._owner.is_some()
                    && Arc::ptr_eq(&self.inner.download_dir, &host.inner.download_dir) =>
            {
                (host.descriptor(), Some(host.inner.clone()))
            }
            (None, Some(device)) if self._owner.is_some() => (device, None),
            _ => anyhow::bail!("目标设备无效"),
        };
        self.enqueue_stream(device, files, local, Some(cancel))
    }
    /// A document provider has metadata and streams, not trusted disk paths.
    /// Its owner opens each document only after the peer accepted this ID.
    /// Directory entries and zero-length files require no data blocks.
    pub fn offer_documents(
        &self,
        device: DiscoveredDevice,
        files: Vec<FileEntry>,
    ) -> Result<(Uuid, tokio::sync::mpsc::Sender<Vec<u8>>)> {
        anyhow::ensure!(self._owner.is_some(), "需要本机传输核心");
        self.enqueue_stream(device, files, None, None)
    }
    fn enqueue_stream(
        &self,
        device: DiscoveredDevice,
        files: Vec<FileEntry>,
        local: Option<Arc<Inner>>,
        cancel: Option<CancellationToken>,
    ) -> Result<(Uuid, tokio::sync::mpsc::Sender<Vec<u8>>)> {
        let total = files::validate_manifest(&files)?;
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let id = self.enqueue(
            device,
            transfer::Source::Stream(files, total, rx),
            local,
            cancel,
        );
        Ok((id, tx))
    }
    fn descriptor(&self) -> DiscoveredDevice {
        DiscoveredDevice {
            id: self.device_id(),
            name: self.name().to_owned(),
            address: (Ipv4Addr::LOCALHOST, 0).into(),
            pairing_code: self.pairing_code(),
        }
    }
    fn enqueue(
        &self,
        device: DiscoveredDevice,
        source: transfer::Source,
        local: Option<Arc<Inner>>,
        lifetime: Option<CancellationToken>,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let inner = self.inner.clone();
        let cancel = lifetime.unwrap_or_else(|| inner.closed.child_token());
        {
            let mut active = inner.active.lock();
            push(
                &inner,
                Event::Preparing {
                    transfer_id: id,
                    peer: device.name.clone(),
                    local: local.is_some(),
                },
            );
            if active.len() >= MAX_ACTIVE {
                push(
                    &inner,
                    Event::Failed {
                        transfer_id: id,
                        message: "同时进行的传输过多，请稍后重试".into(),
                    },
                );
                return id;
            }
            active.insert(
                id,
                Control {
                    cancel: cancel.clone(),
                    decision: None,
                },
            );
        }
        self.runtime.spawn(async move {
            let result = transfer::send(&inner, device, source, id, &cancel, local).await;
            transfer::finish(&inner, id, result);
        });
        id
    }
}

#[derive(Default)]
struct EventLog {
    queue: VecDeque<(usize, Event)>,
    weight: usize,
}
fn push(inner: &Inner, event: Event) {
    inner.model.lock().apply(&event);
    inner.change.send_modify(|v| *v = v.wrapping_add(1));
    if inner.event_tx.receiver_count() > 0 {
        let _ = inner.event_tx.send(event.clone());
    }
    // A queue bounded only by event count could retain hundreds of large manifests.
    let weight = match &event {
        Event::Waiting { files, .. } | Event::IncomingTransfer { files, .. } => {
            files.iter().map(|f| f.relative_path.len() + 64).sum()
        }
        _ => 512,
    };
    let mut log = inner.events.lock();
    while log.queue.len() >= 512 || log.weight + weight > 16 * 1024 * 1024 {
        let Some((weight, _)) = log.queue.pop_front() else {
            break;
        };
        log.weight -= weight;
    }
    log.weight += weight;
    log.queue.push_back((weight, event));
}

fn clean_name(name: &str) -> String {
    let clean: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control() && *c != '|')
        .take(64)
        .collect();
    if clean.is_empty() {
        "LanDrop".into()
    } else {
        clean
    }
}

async fn listen(
    inner: Arc<Inner>,
    bind: Ipv4Addr,
    discovery_port: u16,
    reserved: Option<std::net::UdpSocket>,
) -> Result<()> {
    let listener = TcpListener::bind((bind, 0)).await?;
    let port = listener.local_addr()?.port();
    if discovery_port != 0 {
        let discovery = match reserved {
            Some(socket) => UdpSocket::from_std(socket),
            None => UdpSocket::bind((bind, discovery_port)).await,
        };
        match discovery {
            Ok(socket) => {
                tokio::spawn(discover(inner.clone(), socket, port));
            }
            Err(e) => push(
                &inner,
                Event::Info(format!("发现服务失败，请检查端口 {discovery_port}：{e}")),
            ),
        }
        if !bind.is_loopback() {
            tokio::spawn(beacon(inner.clone(), port, discovery_port));
        }
    }
    let pairing_code = inner.peers.lock().pin.clone();
    push(&inner, Event::Ready { port, pairing_code });
    let slots = Arc::new(Semaphore::new(MAX_ACTIVE));
    loop {
        let (stream, _) = listener.accept().await?;
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let inner = inner.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(e) = transfer::incoming(&inner, stream).await {
                push(&inner, Event::Info(format!("连接失败：{e}")));
            }
        });
    }
}

fn announcement(inner: &Inner, port: u16) -> String {
    // Preserve the five-field wire format but never include a pairing PIN.
    format!("{DISCOVERY_MAGIC}|{}|{}|{port}|", inner.id, inner.name)
}

/// Some Wi-Fi clients can broadcast but cannot receive broadcasts. A directed
/// reply from the listening socket makes discovery symmetric. Never reply to
/// replies, to arbitrary ports, to public addresses or to loopback test peers.
#[derive(Default)]
struct Replies(HashMap<Ipv4Addr, std::time::Instant>);

impl Replies {
    fn target(&mut self, from: SocketAddr, now: std::time::Instant) -> Option<SocketAddr> {
        let SocketAddr::V4(v4) = from else {
            return None;
        };
        let ip = *v4.ip();
        if from.port() == DISCOVERY_PORT || !(ip.is_private() || ip.is_link_local()) {
            return None;
        }
        self.0
            .retain(|_, last| now.duration_since(*last) < Duration::from_secs(2));
        if self.0.len() >= 128 || self.0.contains_key(&ip) {
            return None;
        }
        self.0.insert(ip, now);
        Some((ip, DISCOVERY_PORT).into())
    }
}

async fn discover(inner: Arc<Inner>, socket: UdpSocket, local_tcp_port: u16) {
    let mut buf = [0; 2048];
    let mut replies = Replies::default();
    let reply = announcement(&inner, local_tcp_port);
    let lan = socket
        .local_addr()
        .is_ok_and(|a| a.port() == DISCOVERY_PORT && !a.ip().is_loopback());
    while let Ok((n, addr)) = socket.recv_from(&mut buf).await {
        let Ok(txt) = std::str::from_utf8(&buf[..n]) else {
            continue;
        };
        let parts: Vec<_> = txt.split('|').collect();
        if parts.len() != 5 || parts[0] != DISCOVERY_MAGIC {
            continue;
        }
        let (Ok(id), Ok(port)) = (Uuid::parse_str(parts[1]), parts[3].parse::<u16>()) else {
            continue;
        };
        if id == inner.id || id.is_nil() || port == 0 {
            continue;
        }
        push(
            &inner,
            Event::DeviceFound(DiscoveredDevice {
                id,
                name: clean_name(parts[2]),
                address: SocketAddr::new(addr.ip(), port),
                pairing_code: String::new(),
            }),
        );
        if lan && parts[4].is_empty() {
            if let Some(target) = replies.target(addr, std::time::Instant::now()) {
                let _ = socket.send_to(reply.as_bytes(), target).await;
            }
        }
    }
}

async fn beacon(inner: Arc<Inner>, port: u16, discovery_port: u16) {
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return;
    };
    let _ = socket.set_broadcast(true);
    let msg = announcement(&inner, port);
    loop {
        let _ = socket
            .send_to(msg.as_bytes(), (Ipv4Addr::BROADCAST, discovery_port))
            .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn fresh_pin(previous: &str) -> String {
    loop {
        let next = format!("{:06}", Uuid::new_v4().as_u128() % 1_000_000);
        if next != previous {
            return next;
        }
    }
}
fn authorize(inner: &Inner, id: Uuid, code: &str, local: bool) -> bool {
    // Checking and consuming a first-pair PIN is a single transition.
    let mut peers = inner.peers.lock();
    if local {
        return peers.pin == code;
    }
    if peers.trusted.contains(&id) {
        return true;
    }
    if peers.pin != code {
        return false;
    }
    peers.pin = fresh_pin(code);
    peers.trusted.push(id);
    persist(inner, peers);
    true
}
fn remember(inner: &Inner, id: Uuid, paired: bool) {
    let mut peers = inner.peers.lock();
    let ids = &mut peers.paired;
    if ids.contains(&id) == paired {
        return;
    }
    if paired {
        ids.push(id);
    } else {
        ids.retain(|&i| i != id);
    }
    persist(inner, peers);
}
fn persist(inner: &Inner, peers: parking_lot::MutexGuard<'_, PeerStore>) {
    let result = (|| -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(&inner.storage_dir)?;
        serde_json::to_writer_pretty(tmp.as_file_mut(), &*peers)?;
        tmp.persist(inner.storage_dir.join("peers.json"))?;
        Ok(())
    })();
    drop(peers);
    inner.change.send_modify(|v| *v = v.wrapping_add(1));
    if result.is_err() {
        push(inner, Event::Info("设备信任记录未能写入磁盘".into()));
    }
}

fn download_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(".").to_owned())
        .join("LanDrop")
        .join("downloads")
}

#[cfg(test)]
mod tests;
