//! Shared LanDrop runtime. Native and Web controls both observe the same
//! transfer registry. Neither has to consume the other client's messages.
mod delivery;
mod direct;
mod discovery;
mod network;
pub use direct::QR_TTL;
#[cfg(test)]
use discovery::Replies;
pub use network::{
    adapters, bind_error, Adapter, DiscoveryStatus, HistoryEntry, NetworkConfig, NetworkStatus,
    ServicePhase,
};
mod files;
pub use delivery::{Delivery, DownloadKind};
mod space;
pub use space::{usable_bytes, Reservation};
pub mod resume;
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
    sync::Arc,
};
use tempfile::TempDir;
use tokio::{
    runtime::Runtime,
    sync::{broadcast, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const DISCOVERY_PORT: u16 = 39001;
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
    recent: Vec<HistoryEntry>,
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
    net: network::Network,
}

pub struct Core {
    runtime: tokio::runtime::Handle,
    _owner: Option<Runtime>,
    inner: Arc<Inner>,
    bindings: Mutex<network::Bindings>,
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
            bindings: Mutex::default(),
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
                net: network::Network::default(),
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
        // A successful incoming authorization is also a mutual trust decision.
        // Treat both persisted lists as paired so a reconnect never asks for a
        // PIN again after the other side accepted the first transfer.
        let mut paired = peers.paired.clone();
        let trusted_only: Vec<_> = peers
            .trusted
            .iter()
            .copied()
            .filter(|id| !paired.contains(id))
            .collect();
        paired.extend(trusted_only);
        Snapshot {
            device_id: self.device_id(),
            name: self.name().into(),
            pairing_code: peers.pin.clone(),
            port: model.port,
            warning: model.warning.clone(),
            devices: model.devices(&paired),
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
        let peers = self.inner.peers.lock();
        let paired = peers.paired.contains(&id) || peers.trusted.contains(&id);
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
