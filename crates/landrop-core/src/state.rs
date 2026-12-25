//! A bounded, authoritative view shared by native UI and SSE. A client can
//! always resync here even if it connected late or missed broadcast events.
use super::{DiscoveredDevice, DownloadKind, Event};
use landrop_protocol::FileEntry;
use serde::Serialize;
use std::{
    collections::HashMap,
    net::SocketAddr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const DEVICE_TTL: Duration = Duration::from_secs(9);
const RECENT: usize = 24;
const MAX_DEVICES: usize = 128;

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub device_id: Uuid,
    pub name: String,
    pub pairing_code: String,
    pub port: Option<u16>,
    pub warning: Option<String>,
    pub devices: Vec<DeviceView>,
    pub transfers: Vec<TransferView>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceView {
    pub id: Uuid,
    pub name: String,
    pub address: SocketAddr,
    pub paired: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Send,
    Receive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Preparing,
    Waiting,
    Pending,
    Transferring,
    Completed,
    Cancelled,
    Rejected,
    Failed,
}

impl Phase {
    pub fn finished(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Cancelled | Self::Rejected | Self::Failed
        )
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TransferView {
    pub transfer_id: Uuid,
    pub direction: Direction,
    pub peer: String,
    pub phase: Phase,
    pub files: usize,
    pub directories: usize,
    pub preview: Vec<String>,
    pub current_file: String,
    pub completed: u64,
    pub total: u64,
    pub largest_file: u64,
    pub bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
    pub message: String,
    pub updated_ms: u64,
    pub browser_receive: bool,
    /// Present only while serving an actual HTTP GET, not during preparation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<DownloadKind>,
    /// True for a direct host/browser pipe. Only expose the session's own side.
    pub local: bool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug)]
struct Job {
    view: TransferView,
    sample_time: Instant,
    sample_bytes: u64,
    last_progress: Instant,
}

impl Job {
    fn new(id: Uuid, peer: &str, direction: Direction, phase: Phase) -> Self {
        Self {
            view: TransferView {
                transfer_id: id,
                peer: peer.to_owned(),
                direction,
                phase,
                files: 0,
                directories: 0,
                preview: Vec::new(),
                current_file: String::new(),
                completed: 0,
                total: 0,
                largest_file: 0,
                bytes_per_second: 0,
                eta_seconds: None,
                message: String::new(),
                updated_ms: now_ms(),
                browser_receive: false,
                download: None,
                local: false,
            },
            sample_time: Instant::now(),
            sample_bytes: 0,
            last_progress: Instant::now(),
        }
    }
    fn manifest(&mut self, files: &[FileEntry]) {
        self.view.files = files.iter().filter(|f| !f.is_dir).count();
        self.view.directories = files.len() - self.view.files;
        self.view.total = files.iter().map(|f| f.size).sum();
        self.view.largest_file = files.iter().map(|f| f.size).max().unwrap_or_default();
        self.view.preview = files
            .iter()
            .filter(|f| !f.is_dir)
            .chain(files.iter().filter(|f| f.is_dir))
            .take(5)
            .map(|f| f.relative_path.clone())
            .collect();
        self.view.current_file = self.view.preview.first().cloned().unwrap_or_default();
    }
    fn progress(&mut self, completed: u64, total: u64, path: &str, now: Instant) {
        let v = &mut self.view;
        v.phase = Phase::Transferring;
        self.last_progress = now;
        let elapsed = now.duration_since(self.sample_time).as_secs_f64();
        if elapsed >= 0.15 || (completed == total && elapsed > 0.) {
            let rate = completed.saturating_sub(self.sample_bytes) as f64 / elapsed;
            // Time-based smoothing, independent of chunk rate and UI refresh.
            let alpha = if v.bytes_per_second == 0 {
                1.0
            } else {
                1.0 - (-elapsed / 0.65).exp()
            };
            v.bytes_per_second =
                ((1.0 - alpha) * v.bytes_per_second as f64 + alpha * rate).round() as u64;
            self.sample_time = now;
            self.sample_bytes = completed;
        }
        if v.current_file != path {
            path.clone_into(&mut v.current_file);
        }
        v.completed = completed;
        v.total = total;
        v.eta_seconds = (v.bytes_per_second > 0)
            .then(|| total.saturating_sub(completed).div_ceil(v.bytes_per_second));
    }
    fn snapshot(&self) -> TransferView {
        let mut view = self.view.clone();
        if view.phase == Phase::Transferring
            && self.last_progress.elapsed() > Duration::from_secs(3)
        {
            view.bytes_per_second = 0;
            view.eta_seconds = None;
        }
        view
    }
}

#[derive(Default)]
pub(crate) struct Model {
    pub port: Option<u16>,
    pub warning: Option<String>,
    devices: HashMap<Uuid, (DiscoveredDevice, Instant)>,
    jobs: Vec<Job>,
}

impl Model {
    pub fn reset_network(&mut self) {
        self.devices.clear();
    }
    pub fn resolve(&self, id: Uuid) -> Option<DiscoveredDevice> {
        self.devices
            .get(&id)
            .filter(|(_, t)| t.elapsed() < DEVICE_TTL)
            .map(|(d, _)| d.clone())
    }
    pub fn devices(&self, paired: &[Uuid]) -> Vec<DeviceView> {
        let mut list: Vec<_> = self
            .devices
            .values()
            .filter(|(_, t)| t.elapsed() < DEVICE_TTL)
            .map(|(d, _)| DeviceView {
                id: d.id,
                name: d.name.clone(),
                address: d.address,
                paired: paired.contains(&d.id),
            })
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        list
    }
    pub fn transfers(&self) -> Vec<TransferView> {
        self.jobs.iter().map(Job::snapshot).collect()
    }
    fn find(&mut self, id: &Uuid) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .find(|j| &j.view.transfer_id == id && !j.view.phase.finished())
    }
    pub fn contains(&self, id: Uuid) -> bool {
        self.jobs.iter().any(|j| j.view.transfer_id == id)
    }
    pub fn phase(&self, id: Uuid) -> Option<Phase> {
        self.jobs
            .iter()
            .find(|j| j.view.transfer_id == id)
            .map(|j| j.view.phase)
    }
    pub fn apply(&mut self, event: &Event) {
        use Event::*;
        match event {
            Ready { port, .. } => self.port = Some(*port),
            Info(text) => {
                if text.starts_with("监听失败")
                    || text.starts_with("发现服务失败")
                    || text.starts_with("设备信任")
                {
                    self.warning = Some(text.clone());
                }
            }
            DeviceFound(d) => {
                self.devices.retain(|_, (_, t)| t.elapsed() < DEVICE_TTL);
                if self.devices.len() < MAX_DEVICES || self.devices.contains_key(&d.id) {
                    self.devices.insert(d.id, (d.clone(), Instant::now()));
                }
            }
            Preparing {
                transfer_id,
                peer,
                local,
            } => {
                let mut job = Job::new(*transfer_id, peer, Direction::Send, Phase::Preparing);
                job.view.local = *local;
                self.jobs.insert(0, job);
            }
            DownloadStarted {
                transfer_id,
                peer,
                direction,
                name,
                size,
                kind,
            } => {
                let mut job = Job::new(*transfer_id, peer, *direction, Phase::Transferring);
                job.view.local = true;
                job.view.browser_receive = true;
                job.view.download = Some(*kind);
                job.view.files = 1;
                job.view.total = *size;
                job.view.current_file = name.clone();
                self.jobs.insert(0, job);
            }
            Waiting { transfer_id, files } => {
                if let Some(job) = self.find(transfer_id) {
                    job.view.phase = Phase::Waiting;
                    job.manifest(files);
                }
            }
            IncomingTransfer {
                transfer_id,
                device_name,
                files,
                local,
                ..
            } => {
                let mut job = Job::new(
                    *transfer_id,
                    device_name,
                    Direction::Receive,
                    Phase::Pending,
                );
                job.view.local = *local;
                job.manifest(files);
                self.jobs.insert(0, job);
            }
            Accepted {
                transfer_id,
                browser,
            } => {
                if let Some(job) = self.find(transfer_id) {
                    job.view.phase = Phase::Transferring;
                    job.view.browser_receive = *browser;
                    job.sample_time = Instant::now();
                    job.last_progress = job.sample_time;
                }
            }
            Progress {
                transfer_id,
                completed,
                total,
                current_file,
            } => {
                if let Some(job) = self.find(transfer_id) {
                    job.progress(*completed, *total, current_file, Instant::now());
                }
            }
            Completed { transfer_id } => self.finish(transfer_id, Phase::Completed, ""),
            Failed {
                transfer_id,
                message,
            } => self.finish(transfer_id, Phase::Failed, message),
            Rejected {
                transfer_id,
                message,
            } => self.finish(transfer_id, Phase::Rejected, message),
            Cancelled {
                transfer_id,
                message,
            } => self.finish(transfer_id, Phase::Cancelled, message),
        }
    }
    fn finish(&mut self, id: &Uuid, phase: Phase, message: &str) {
        if let Some(index) = self
            .jobs
            .iter()
            .position(|j| &j.view.transfer_id == id && !j.view.phase.finished())
        {
            let mut job = self.jobs.remove(index);
            let v = &mut job.view;
            v.phase = phase;
            v.message = message.chars().take(200).collect();
            v.updated_ms = now_ms();
            v.eta_seconds = None;
            if phase == Phase::Completed {
                v.completed = v.total;
            }
            self.jobs.insert(0, job);
            let mut count = 0;
            self.jobs.retain(|j| {
                if !j.view.phase.finished() {
                    return true;
                }
                count += 1;
                count <= RECENT
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rate_ignores_confirmation_time_and_smooths_irregular_samples() {
        let mut job = Job::new(
            Uuid::new_v4(),
            "台式机",
            Direction::Send,
            Phase::Transferring,
        );
        let t = job.sample_time;
        job.progress(1000, 10000, "1", t + Duration::from_secs(1));
        assert_eq!(job.view.bytes_per_second, 1000);
        assert_eq!(job.view.eta_seconds, Some(9));
        job.progress(5000, 10000, "2", t + Duration::from_secs(2));
        assert!((1001..4000).contains(&job.view.bytes_per_second));
        assert_eq!(job.view.current_file, "2");
        assert_eq!(job.view.eta_seconds, Some(2));
    }
    #[test]
    fn stale_peer_expires_and_recent_results_are_bounded() {
        let mut m = Model::default();
        let id = Uuid::new_v4();
        m.apply(&Event::DeviceFound(DiscoveredDevice {
            id,
            name: "dev".into(),
            address: "127.0.0.1:80".parse().unwrap(),
            pairing_code: "123456".into(),
        }));
        assert_eq!(m.devices(&[id]).len(), 1);
        m.devices.get_mut(&id).unwrap().1 -= DEVICE_TTL;
        assert!(m.devices(&[]).is_empty() && m.resolve(id).is_none());
        m.apply(&Event::Preparing {
            transfer_id: id,
            peer: "live".into(),
            local: false,
        });
        for _ in 0..50 {
            let transfer_id = Uuid::new_v4();
            m.apply(&Event::Preparing {
                transfer_id,
                peer: "old".into(),
                local: false,
            });
            m.apply(&Event::Completed { transfer_id });
        }
        assert!(m.contains(id));
        assert_eq!(m.transfers().len(), RECENT + 1);
    }
}
