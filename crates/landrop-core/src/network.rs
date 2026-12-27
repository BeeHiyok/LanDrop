//! The network profile is local to a native process. A running listener is
//! replaced only after every requested socket is bound and the profile saved.
//! Accepted connections are independent of their listener's lifetime.
use super::*;
use anyhow::ensure;
use std::{
    io,
    net::{Ipv4Addr, TcpListener as StdTcp, UdpSocket as StdUdp},
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::{TcpListener, UdpSocket},
    sync::{Notify, Semaphore},
};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct NetworkConfig {
    /// Zero is the *mode* automatic, never accepted as a typed custom port.
    pub tcp: u16,
    pub http: u16,
    pub udp: u16,
    pub adapter: String,
    pub mdns: bool,
}
impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            tcp: 0,
            http: 0,
            udp: DISCOVERY_PORT,
            adapter: String::new(),
            mdns: true,
        }
    }
}
impl NetworkConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.udp != 0, "UDP 端口范围为 1–65535");
        ensure!(
            self.tcp == 0 || self.tcp != self.http,
            "TCP 文件传输和 HTTP 网页不能使用同一端口"
        );
        ensure!(
            self.adapter.len() <= 512 && !self.adapter.chars().any(char::is_control),
            "网卡名称无效"
        );
        Ok(())
    }
    fn save(&self, root: &Path) -> Result<()> {
        let mut f = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer_pretty(f.as_file_mut(), self)?;
        f.as_file().sync_all()?;
        f.persist(root.join("network.json"))
            .context("网络设置无法保存，原服务不变")?;
        Ok(())
    }
    fn load(root: &Path) -> Result<Self> {
        let path = root.join("network.json");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let c: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        c.validate()?;
        Ok(c)
    }
    pub fn chosen(&self, all: &[Adapter]) -> Vec<Adapter> {
        all.iter()
            .filter(|a| {
                if self.adapter.is_empty() {
                    !a.virtual_nic
                } else {
                    a.name == self.adapter
                }
            })
            .cloned()
            .collect()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub ip: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub broadcast: Ipv4Addr,
    pub virtual_nic: bool,
}
impl Adapter {
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        (u32::from(ip) & u32::from(self.mask)) == (u32::from(self.ip) & u32::from(self.mask))
    }
    fn new(name: String, ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Self> {
        let n = name.to_ascii_lowercase();
        let p = u32::from(mask);
        if !(ip.is_private() || ip.is_link_local())
            || p == 0
            || !(!p).wrapping_add(1).is_power_of_two()
        {
            return None;
        }
        let virtual_nic = [
            "vethernet",
            "virtual",
            "vmware",
            "vbox",
            "hyper-v",
            "docker",
            "wsl",
            "vpn",
            "tunnel",
            "zerotier",
            "tailscale",
            "utun",
            "rmnet",
            "ccmni",
            "dummy",
            "wintun",
            "tap-",
            "flclash",
        ]
        .iter()
        .any(|s| n.contains(s))
            || [
                "tun", "tap", "wg", "ppp", "clat", "pdp_ip", "veth", "sit", "ipsec",
            ]
            .iter()
            .any(|s| n.starts_with(s));
        let broadcast = Ipv4Addr::from(u32::from(ip) | !p);
        Some(Self {
            name,
            ip,
            mask,
            broadcast,
            virtual_nic,
        })
    }
}
/// Use the actual prefix on each interface. Virtual adapters are shown for
/// explicit selection but never preferred over a physical LAN in auto mode.
pub fn adapters() -> Vec<Adapter> {
    let mut list: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| {
            if let if_addrs::IfAddr::V4(a) = i.addr {
                Adapter::new(i.name, a.ip, a.netmask)
            } else {
                None
            }
        })
        .collect();
    list.sort_by_key(|a| {
        (
            a.virtual_nic,
            a.ip.is_link_local(),
            a.ip.octets()[0] != 192,
            a.ip,
        )
    });
    list.dedup_by_key(|i| i.ip);
    list
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: Uuid,
    pub name: String,
    pub address: SocketAddr,
    pub last_ms: u64,
}
pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServicePhase {
    #[default]
    Idle,
    Starting,
    Running,
    Degraded,
    Failed,
    Stopping,
    Stopped,
}

/// The desktop polls these fields on every repaint, including window moves.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiscoveryStatus {
    pub generation: u64,
    pub udp_failed: bool,
    pub has_adapter: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NetworkStatus {
    pub config: NetworkConfig,
    pub phase: ServicePhase,
    pub interfaces: Vec<Adapter>,
    pub selected: Vec<Adapter>,
    pub tcp: Option<SocketAddr>,
    pub udp: Option<SocketAddr>,
    pub tcp_error: String,
    pub udp_error: String,
    pub mdns: String,
    pub mdns_rx: u64,
    pub broadcasts: u64,
    pub directed: u64,
    pub received: u64,
    pub replies: u64,
    pub replies_received: u64,
    pub last_seen_ms: u64,
    pub last_tcp: String,
    pub last_error: String,
    pub active: usize,
    pub history: Vec<HistoryEntry>,
    pub journal: VecDeque<String>,
    pub generation: u64,
}
impl NetworkStatus {
    pub(super) fn note(&mut self, text: impl AsRef<str>) {
        if self.journal.len() >= 32 {
            self.journal.pop_front();
        }
        self.journal
            .push_back(format!("{}  {}", now_ms() / 1000, text.as_ref()));
    }
    pub fn warning(&self) -> Option<String> {
        let errors = [self.tcp_error.as_str(), self.udp_error.as_str()];
        let text = errors
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("；");
        (!text.is_empty()).then_some(text)
    }
    pub fn diagnostic(&self, online: usize) -> String {
        let mut lines = vec![format!(
            "LanDrop {} · {:?} · 活动任务 {} · 在线设备 {}",
            env!("CARGO_PKG_VERSION"),
            self.phase,
            self.active,
            online
        )];
        for a in &self.interfaces {
            lines.push(format!(
                "{} {}  {} / {}  广播 {}",
                if self.selected.contains(a) {
                    "启用"
                } else {
                    "未选"
                },
                a.name,
                a.ip,
                a.mask,
                a.broadcast
            ));
        }
        if self.selected.is_empty() {
            lines.push("未检测到所选局域网，请检查 WLAN / 以太网。".into())
        }
        for (name, addr, err) in [
            ("TCP 文件", self.tcp, &self.tcp_error),
            ("UDP 发现", self.udp, &self.udp_error),
        ] {
            lines.push(format!(
                "{name}：{}",
                addr.map(|s| format!("监听 {s}"))
                    .unwrap_or_else(|| if err.is_empty() {
                        "已停止".into()
                    } else {
                        err.clone()
                    })
            ));
        }
        lines.push(format!(
            "广播成功 {}（定向 {}） · 收到广播 {} · 单播回应 发 {} / 收 {}",
            self.broadcasts, self.directed, self.received, self.replies, self.replies_received
        ));
        lines.push(format!("mDNS：{} · 解析 {} 次", self.mdns, self.mdns_rx));
        lines.push(format!(
            "最近发现：{} · TCP：{}",
            if self.last_seen_ms == 0 {
                "暂无".into()
            } else {
                format!("{} 秒前", now_ms().saturating_sub(self.last_seen_ms) / 1000)
            },
            if self.last_tcp.is_empty() {
                "暂无记录"
            } else {
                &self.last_tcp
            }
        ));
        if !self.last_error.is_empty() {
            lines.push(format!("最近异常：{}", self.last_error));
        }
        lines.push("服务日志（Unix 秒）".into());
        lines.extend(self.journal.iter().rev().cloned());
        lines.join("\n")
    }
}

#[derive(Default)]
pub(super) struct Network {
    pub view: Mutex<NetworkStatus>,
    pub refresh: Notify,
    pub link: Mutex<Option<direct::Grant>>,
    pub direct: Mutex<HashMap<Uuid, SocketAddr>>,
    pub reconnect: Notify,
    pub attempts: Mutex<direct::Attempts>,
}

pub fn bind_error(service: &str, port: u16, e: &io::Error) -> String {
    let kind = match e.kind() {
        io::ErrorKind::AddrInUse => "端口已被占用",
        io::ErrorKind::PermissionDenied => "系统限制此端口或权限不足",
        io::ErrorKind::AddrNotAvailable => "指定网络地址不可用",
        io::ErrorKind::NetworkUnreachable | io::ErrorKind::NetworkDown => "网络适配器已断开",
        _ => "启动失败",
    };
    let desc = if port == 0 {
        "自动".into()
    } else {
        port.to_string()
    };
    let mut msg = format!("{service} {desc}：{kind}（{e}）");
    #[cfg(windows)]
    if port != 0
        && matches!(
            e.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
        )
    {
        let proto = if service.contains("UDP") {
            "UDP"
        } else {
            "TCP"
        };
        if let Some(detail) = socket_owner(proto, port, e.kind() == io::ErrorKind::PermissionDenied)
        {
            msg.push_str(&format!(" · {detail}"));
        }
    }
    if service.contains("UDP") {
        msg.push_str("。可改用扫码或 IP 直连。")
    }
    msg
}
#[cfg(windows)]
fn socket_owner(proto: &str, port: u16, denied: bool) -> Option<String> {
    use std::{os::windows::process::CommandExt, process::Command};
    let system = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32");
    let run = |exe: &str, args: &[&str]| -> Option<String> {
        let out = Command::new(system.join(exe))
            .args(args)
            .creation_flags(0x08000000)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let data = run("netstat.exe", &["-ano", "-p", proto])?;
    for row in data.lines() {
        let parts: Vec<_> = row.split_whitespace().collect();
        if parts.first() != Some(&proto) || parts.len() < 4 {
            continue;
        }
        let Ok(addr) = parts[1].parse::<SocketAddr>() else {
            continue;
        };
        if addr.port() != port || !addr.is_ipv4() || (proto == "TCP" && !parts[2].ends_with(":0")) {
            continue;
        }
        let pid = parts.last()?.parse::<u32>().ok()?;
        let query = format!("PID eq {pid}");
        let name = run("tasklist.exe", &["/FI", &query, "/FO", "CSV", "/NH"])
            .and_then(|text| {
                text.lines()
                    .find(|l| l.starts_with('"'))
                    .and_then(|s| s.split('"').nth(1))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "未知进程".into());
        return Some(format!("{name} (PID {pid})"));
    }
    if denied {
        let protocol = format!("protocol={}", proto.to_lowercase());
        let ranges = run(
            "netsh.exe",
            &["interface", "ipv4", "show", "excludedportrange", &protocol],
        )?;
        for row in ranges.lines() {
            let mut numbers = row.split_whitespace().filter_map(|x| x.parse::<u16>().ok());
            if let (Some(lo), Some(hi)) = (numbers.next(), numbers.next()) {
                if (lo..=hi).contains(&port) {
                    return Some(format!("系统保留端口范围 {lo}–{hi}"));
                }
            }
        }
    }
    None
}

struct Listener {
    addr: SocketAddr,
    stop: CancellationToken,
    done: mpsc::Receiver<()>,
}
impl Listener {
    fn launch(
        rt: &tokio::runtime::Handle,
        addr: SocketAddr,
        task: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> Self {
        let stop = CancellationToken::new();
        let stopping = stop.clone();
        let (tx, done) = mpsc::channel();
        rt.spawn(async move {
            tokio::select! {biased; _=stopping.cancelled()=>{}, _=task=>{}}
            // The select expression (including the socket) has been dropped.
            let _ = tx.send(());
        });
        Self { addr, stop, done }
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.cancel();
        let _ = self.done.recv_timeout(Duration::from_secs(2));
    }
}
pub(super) struct Bindings {
    pub(super) bind: Ipv4Addr,
    tcp: Option<Listener>,
    udp: Option<Listener>,
    watcher: Option<Listener>,
    config: Option<NetworkConfig>,
}

fn tcp_bind(ip: Ipv4Addr, port: u16) -> Result<TcpListener> {
    let l = StdTcp::bind((ip, port))
        .map_err(|e| anyhow::anyhow!(bind_error("文件传输 TCP", port, &e)))?;
    l.set_nonblocking(true)?;
    Ok(TcpListener::from_std(l)?)
}
fn udp_bind(ip: Ipv4Addr, port: u16, reserved: Option<StdUdp>) -> Result<UdpSocket> {
    let s = match reserved {
        Some(s) => s,
        None => StdUdp::bind((ip, port))
            .map_err(|e| anyhow::anyhow!(bind_error("自动发现 UDP", port, &e)))?,
    };
    s.set_nonblocking(true)?;
    Ok(UdpSocket::from_std(s)?)
}
async fn listen(inner: Arc<Inner>, listener: TcpListener) {
    let slots = Arc::new(Semaphore::new(MAX_ACTIVE));
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                inner.net.view.lock().last_error = format!("TCP 接收：{e}");
                tokio::time::sleep(Duration::from_millis(240)).await;
                continue;
            }
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let inner = inner.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(e) = transfer::incoming(&inner, stream).await {
                // No remote strings, filenames or credentials in network diagnostics.
                push(&inner, Event::Info(format!("连接失败：{e}")));
            }
        });
    }
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            bind: Ipv4Addr::UNSPECIFIED,
            tcp: None,
            udp: None,
            watcher: None,
            config: None,
        }
    }
}
impl Core {
    pub fn discovery_status(&self) -> DiscoveryStatus {
        let view = self.inner.net.view.lock();
        DiscoveryStatus {
            generation: view.generation,
            udp_failed: !view.udp_error.is_empty(),
            has_adapter: !view.selected.is_empty(),
        }
    }
    pub fn network_status(&self) -> NetworkStatus {
        let mut view = self.inner.net.view.lock().clone();
        view.active = self.inner.active.lock().len();
        view.history = self.inner.peers.lock().recent.clone();
        view
    }
    pub fn network_config(&self) -> NetworkConfig {
        self.inner.net.view.lock().config.clone()
    }
    pub fn record_service(&self, text: impl AsRef<str>) {
        self.inner.net.view.lock().note(text);
    }
    pub fn refresh_discovery(&self) {
        self.inner.net.refresh.notify_one();
        self.inner.net.reconnect.notify_one();
    }
    pub fn start(&self) {
        let cfg = NetworkConfig::load(&self.inner.storage_dir).unwrap_or_else(|_| {
            self.record_service("网络配置无效，临时使用默认端口");
            NetworkConfig::default()
        });
        self.start_profile(Ipv4Addr::UNSPECIFIED, cfg, None);
    }
    pub fn start_on(&self, bind: Ipv4Addr, discovery_port: u16) {
        self.start_profile(
            bind,
            NetworkConfig {
                udp: discovery_port,
                mdns: false,
                ..Default::default()
            },
            None,
        );
    }
    pub fn start_isolated(&self) -> Result<SocketAddr> {
        let socket = StdUdp::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = socket.local_addr()?;
        ensure!(
            self.start_profile(
                Ipv4Addr::LOCALHOST,
                NetworkConfig {
                    udp: addr.port(),
                    mdns: false,
                    ..Default::default()
                },
                Some(socket)
            ),
            "端点已启动或仅支持浏览器连接"
        );
        Ok(addr)
    }
    fn start_profile(&self, bind: Ipv4Addr, cfg: NetworkConfig, reserved: Option<StdUdp>) -> bool {
        if self._owner.is_none() {
            return false;
        }
        let mut state = self.bindings.lock();
        if state.config.is_some() {
            return false;
        }
        state.bind = bind;
        {
            let mut view = self.inner.net.view.lock();
            view.phase = ServicePhase::Starting;
            view.note("启动 TCP / UDP");
        }
        let _enter = self.runtime.enter();
        let tcp = tcp_bind(bind, cfg.tcp);
        let udp = (cfg.udp != 0).then(|| udp_bind(bind, cfg.udp, reserved));
        // Initial startup is fault-isolated: a busy UDP port must never
        // prevent manual/QR pairing or a browser from connecting.
        let mut te = String::new();
        let mut ue = String::new();
        match tcp {
            Ok(l) => self.install_tcp(&mut state, l),
            Err(e) => te = e.to_string(),
        }
        if let Some(udp) = udp {
            match udp {
                Ok(s) => self.install_udp(&mut state, s),
                Err(e) => ue = e.to_string(),
            }
        }
        self.publish(&mut state, cfg, te, ue);
        if !bind.is_loopback() {
            state.watcher = Some(Listener::launch(
                &self.runtime,
                (bind, 0).into(),
                discovery::watch_network(self.inner.clone()),
            ));
        }
        true
    }
    fn install_tcp(&self, state: &mut Bindings, l: TcpListener) {
        let addr = l.local_addr().expect("bound TCP socket");
        state.tcp = Some(Listener::launch(
            &self.runtime,
            addr,
            listen(self.inner.clone(), l),
        ));
    }
    fn install_udp(&self, state: &mut Bindings, s: UdpSocket) {
        let addr = s.local_addr().expect("bound UDP socket");
        state.udp = Some(Listener::launch(
            &self.runtime,
            addr,
            discovery::receive(self.inner.clone(), s, addr),
        ));
    }
    fn publish(&self, state: &mut Bindings, cfg: NetworkConfig, te: String, ue: String) {
        let actual = state.tcp.as_ref().map(|s| s.addr);
        let udp = state.udp.as_ref().map(|s| s.addr);
        let list = if state.bind.is_loopback() {
            Vec::new()
        } else {
            adapters()
        };
        let selected = cfg.chosen(&list);
        let mut view = self.inner.net.view.lock();
        let reset = view.config.adapter != cfg.adapter
            || view.config.udp != cfg.udp
            || view.selected != selected;
        state.config = Some(cfg.clone());
        view.config = cfg;
        view.generation = view.generation.wrapping_add(1);
        view.tcp = actual;
        view.udp = udp;
        view.tcp_error = te;
        view.udp_error = ue;
        view.interfaces = list;
        view.selected = selected;
        view.phase = match (actual, udp) {
            (None, None) => ServicePhase::Failed,
            (None, _) | (_, None) if view.config.udp != 0 => ServicePhase::Degraded,
            _ => ServicePhase::Running,
        };
        let warning = view.warning();
        if let Some(err) = &warning {
            view.last_error = err.clone();
            view.note(err);
        }
        let tcp_str = actual.map_or("未监听".into(), |s| s.to_string());
        let udp_str = udp.map_or("未监听".into(), |s| s.to_string());
        view.note(format!("TCP {tcp_str} · UDP {udp_str}"));
        drop(view);
        self.revoke_native_link();
        {
            let mut model = self.inner.model.lock();
            if reset {
                model.reset_network();
            }
            model.port = actual.map(|s| s.port());
            model.warning = warning.clone();
        }
        if let Some(e) = warning {
            push(&self.inner, Event::Info(e));
        }
        if let Some(addr) = actual {
            push(
                &self.inner,
                Event::Ready {
                    port: addr.port(),
                    pairing_code: self.pairing_code(),
                },
            );
        }
        self.refresh_discovery();
    }
    pub fn check_network(&self, cfg: &NetworkConfig) -> Result<()> {
        self.configure(cfg.clone(), false)
    }
    pub fn apply_network(&self, cfg: NetworkConfig) -> Result<()> {
        self.configure(cfg, true)
    }
    fn configure(&self, cfg: NetworkConfig, commit: bool) -> Result<()> {
        cfg.validate()?;
        ensure!(self._owner.is_some(), "仅限原生端操作");
        let mut state = self.bindings.lock();
        let current = state.config.as_ref().context("监听服务未启动")?;
        if !cfg.adapter.is_empty() && current.adapter != cfg.adapter {
            ensure!(
                adapters().iter().any(|a| a.name == cfg.adapter),
                "所选网络适配器已断开"
            );
        }
        let reuse = |s: &Option<Listener>, desired: u16, old: u16| {
            s.as_ref()
                .is_some_and(|l| l.addr.port() == desired || (desired == 0 && old == 0))
        };
        let want_tcp = !reuse(&state.tcp, cfg.tcp, current.tcp);
        let want_udp = !reuse(&state.udp, cfg.udp, current.udp);
        if commit && !want_udp && !want_tcp && &cfg == current {
            self.refresh_discovery();
            return Ok(());
        }
        if commit {
            ensure!(
                self.inner.active.lock().is_empty(),
                "还有等待或进行中的传输，结束后再应用。现有服务未更改。"
            );
        }
        let _enter = self.runtime.enter();
        // A check is advisory. On commit prebind again and retain exactly
        // these sockets; no check-then-close race or rebinding our own ports.
        let t = want_tcp
            .then(|| tcp_bind(state.bind, cfg.tcp))
            .transpose()?;
        let u = want_udp
            .then(|| udp_bind(state.bind, cfg.udp, None))
            .transpose()?;
        if let Some(http) = std::num::NonZeroU16::new(cfg.http) {
            let port = t
                .as_ref()
                .and_then(|s| s.local_addr().ok())
                .or_else(|| state.tcp.as_ref().map(|s| s.addr))
                .map(|s| s.port());
            ensure!(
                port != Some(http.get()),
                "HTTP 与实际文件传输端口相同，请重新选择"
            );
        }
        if commit {
            cfg.save(&self.inner.storage_dir)?;
            if let Some(t) = t {
                self.install_tcp(&mut state, t)
            }
            if let Some(u) = u {
                self.install_udp(&mut state, u)
            }
            self.publish(&mut state, cfg, String::new(), String::new());
        }
        Ok(())
    }
    pub fn stop_network(&self) -> Result<()> {
        ensure!(
            self.inner.active.lock().is_empty(),
            "仍有活动传输，未停止网络服务"
        );
        self.release_network();
        Ok(())
    }
    fn release_network(&self) {
        let mut b = self.bindings.lock();
        if b.config.is_none() {
            return;
        }
        {
            let mut v = self.inner.net.view.lock();
            v.phase = ServicePhase::Stopping;
            v.note("正在停止监听");
        }
        *b = Bindings::default();
        self.revoke_native_link();
        self.inner.net.direct.lock().clear();
        let mut view = self.inner.net.view.lock();
        view.tcp = None;
        view.udp = None;
        view.phase = ServicePhase::Stopped;
        view.note("TCP / UDP 已停止");
        drop(view);
        let mut m = self.inner.model.lock();
        m.reset_network();
        m.port = None;
        m.warning = None;
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        self.inner.closed.cancel();
        self.release_network();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile(root: &Path, name: &str) -> Core {
        Core::new_with_download_dir(name, root.join(name), root.join(name).join("in")).unwrap()
    }
    fn local(c: &Core) -> SocketAddr {
        c.network_status().tcp.unwrap()
    }
    #[test]
    fn devices_follow_readdress_and_real_subnets_only() {
        let physical = Adapter::new(
            "WLAN".into(),
            "192.168.9.3".parse().unwrap(),
            "255.255.252.0".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(physical.broadcast.to_string(), "192.168.11.255");
        assert!(physical.contains("192.168.8.2".parse().unwrap()));
        assert!(!physical.contains("192.168.12.1".parse().unwrap()));
        let vpn = Adapter::new(
            "vEthernet (WSL)".into(),
            "172.25.16.1".parse().unwrap(),
            "255.255.240.0".parse().unwrap(),
        )
        .unwrap();
        let list = vec![vpn.clone(), physical.clone()];
        let mut cfg = NetworkConfig::default();
        assert_eq!(cfg.chosen(&list), vec![physical]);
        cfg.adapter = vpn.name.clone();
        assert_eq!(cfg.chosen(&list), vec![vpn]);
        let mut m = state::Model::default();
        let id = Uuid::new_v4();
        for ip in [1, 2, 2] {
            m.apply(&Event::DeviceFound(DiscoveredDevice {
                id,
                name: "phone".into(),
                address: ([192, 168, 9, ip], 1111).into(),
                pairing_code: String::new(),
            }));
        }
        assert_eq!(m.devices(&[]).len(), 1);
        assert_eq!(
            m.resolve(id).unwrap().address.to_string(),
            "192.168.9.2:1111"
        );
    }
    #[test]
    fn duplicate_initialization_busy_port_recovery_and_rebind() {
        let tmp = tempfile::tempdir().unwrap();
        let c = profile(tmp.path(), "ports");
        let old = StdUdp::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let occupied = old.local_addr().unwrap().port();
        c.start_on(Ipv4Addr::LOCALHOST, occupied);
        let tcp = local(&c);
        let status = c.network_status();
        assert_eq!(status.phase, ServicePhase::Degraded);
        assert!(status.udp_error.contains("UDP") && status.udp_error.contains("占用"));
        let degraded = c.discovery_status();
        assert_eq!(degraded.generation, status.generation);
        assert!(degraded.udp_failed);
        assert!(!degraded.has_adapter);
        #[cfg(windows)]
        assert!(
            status.udp_error.contains(&std::process::id().to_string()),
            "{}",
            status.udp_error
        );
        c.start();
        assert_eq!(local(&c), tcp);
        drop(old);
        let mut cfg = c.network_config();
        c.apply_network(cfg.clone()).unwrap();
        assert_eq!(c.network_status().udp.unwrap().port(), occupied);
        let recovered = c.discovery_status();
        assert_ne!(recovered.generation, degraded.generation);
        assert!(!recovered.udp_failed);
        assert_eq!(local(&c), tcp);
        for _ in 0..8 {
            c.check_network(&cfg).unwrap();
            c.apply_network(cfg.clone()).unwrap();
            assert_eq!(local(&c), tcp);
        }
        cfg.tcp = tcp.port();
        cfg.udp = tcp.port();
        c.apply_network(cfg.clone()).unwrap();
        assert_eq!(c.network_status().udp.unwrap().port(), tcp.port());
        assert_eq!(c.network_status().phase, ServicePhase::Running);
        let conflict = StdTcp::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let original = std::fs::read(tmp.path().join("ports/network.json")).unwrap();
        let mut bad = cfg.clone();
        bad.tcp = conflict.local_addr().unwrap().port();
        let err = c.apply_network(bad).unwrap_err().to_string();
        assert!(err.contains("占用"), "{err}");
        assert_eq!(
            std::fs::read(tmp.path().join("ports/network.json")).unwrap(),
            original
        );
        assert_eq!(local(&c), tcp);
        cfg.http = cfg.tcp;
        assert!(c.apply_network(cfg.clone()).is_err());
        cfg.http = 0;
        for _ in 0..8 {
            c.stop_network().unwrap();
            assert_eq!(c.network_status().phase, ServicePhase::Stopped);
            assert!(StdTcp::bind(tcp).is_ok());
            assert!(StdUdp::bind(tcp).is_ok());
            c.start_profile(
                Ipv4Addr::LOCALHOST,
                NetworkConfig::load(&tmp.path().join("ports")).unwrap(),
                None,
            );
            assert_eq!(local(&c), tcp);
            assert_eq!(c.network_config(), cfg);
        }
    }
    #[test]
    fn direct_pairing_and_replay_never_give_receive_consent() {
        let tmp = tempfile::tempdir().unwrap();
        let a = profile(tmp.path(), "alice");
        let b = profile(tmp.path(), "bob");
        a.start_isolated().unwrap();
        b.start_isolated().unwrap();
        let source = tmp.path().join("test.bin");
        std::fs::write(&source, b"data").unwrap();
        let target = local(&b).to_string();
        let unpaired = a.connect_ip(&target, "").unwrap();
        assert!(!unpaired.paired);
        let wrong = if b.pairing_code() == "123456" {
            "002233"
        } else {
            "123456"
        };
        assert!(a.connect_ip(&target, wrong).is_err());
        let url = b.issue_native_link(Ipv4Addr::LOCALHOST, None).unwrap();
        let replacement = b.issue_native_link(Ipv4Addr::LOCALHOST, None).unwrap();
        assert!(a.connect_qr(&url).is_err());
        assert!(a.connect_qr(&replacement).unwrap().paired);
        assert!(!b.link_available());
        assert!(a.connect_qr(&replacement).is_err());
        assert!(a.snapshot().transfers.is_empty() && b.snapshot().transfers.is_empty());
        assert_eq!(a.snapshot().devices.len(), 1);
        assert_eq!(b.snapshot().devices.len(), 1);
        assert!(b.resolve_device(a.device_id(), "").is_ok());
        let id = a.send_selection(a.resolve_device(b.device_id(), "").unwrap(), vec![source]);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while b.transfer_phase(id) != Some(Phase::Pending) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_dir(b.download_dir()).unwrap().count(), 0);
        assert_eq!(a.snapshot().transfers[0].completed, 0);
        let mut cfg = b.network_config();
        cfg.tcp = local(&b).port();
        assert!(b.apply_network(cfg).is_err());
        assert!(b.accept_transfer(id, false));
        while a.transfer_phase(id) != Some(Phase::Rejected) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_dir(b.download_dir()).unwrap().count(), 0);
        assert!(!b.network_status().diagnostic(1).contains(&replacement));
        assert!(!b.network_status().diagnostic(1).contains(&b.pairing_code()));
        drop(a);
        let a = profile(tmp.path(), "alice");
        a.start_isolated().unwrap();
        assert!(a.reconnect(b.device_id()).unwrap().paired);
    }
    #[test]
    fn ip_pin_consumption_and_expired_ticket() {
        let tmp = tempfile::tempdir().unwrap();
        let a = profile(tmp.path(), "a");
        let b = profile(tmp.path(), "b");
        a.start_isolated().unwrap();
        b.start_isolated().unwrap();
        let before = b.pairing_code();
        assert!(
            a.connect_ip(&local(&b).to_string(), &before)
                .unwrap()
                .paired
        );
        assert_ne!(b.pairing_code(), before);
        assert!(a.connect_ip(&local(&b).to_string(), &before).is_err());
        let url = b.issue_native_link(Ipv4Addr::LOCALHOST, None).unwrap();
        b.inner.net.link.lock().as_mut().unwrap().deadline = std::time::Instant::now();
        assert!(a.connect_qr(&url).is_err());
        assert!(b.snapshot().transfers.is_empty());
    }
}
