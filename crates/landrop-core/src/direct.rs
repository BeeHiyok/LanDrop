//! Direct connections are native, short-lived TCP control sessions, not
//! browser logins or file offers. A proof cannot turn into a receive decision.
use super::*;
use anyhow::{bail, ensure};
use landrop_protocol::{LinkProof, Message};
use std::time::{Duration, Instant};
use tokio::{net::TcpStream, time::timeout};
use transfer::{next, prepare_tcp, write};
const CONTROL_LIMIT: usize = 4096;
pub const QR_TTL: Duration = Duration::from_secs(90);

pub(super) struct Grant {
    key: String,
    web: Option<String>,
    pub(super) deadline: Instant,
}
#[derive(Default)]
pub(super) struct Attempts(HashMap<std::net::IpAddr, (Instant, u8)>);
impl Attempts {
    pub fn permit(&mut self, address: std::net::IpAddr) -> bool {
        self.0
            .retain(|_, (t, _)| t.elapsed() < Duration::from_secs(30));
        if self.0.len() >= 128 && !self.0.contains_key(&address) {
            return false;
        }
        let counter = self.0.entry(address).or_insert((Instant::now(), 0));
        counter.1 = counter.1.saturating_add(1);
        counter.1 <= 8
    }
    pub fn success(&mut self, address: std::net::IpAddr) {
        self.0.remove(&address);
    }
}
fn valid_peer(addr: SocketAddr, loopback: bool) -> bool {
    matches!(addr,SocketAddr::V4(a) if a.port()!=0 && (a.ip().is_private() || a.ip().is_link_local() || (loopback && a.ip().is_loopback())))
}
fn validate_pin(pin: &str) -> bool {
    pin.len() == 6 && pin.bytes().all(|b| b.is_ascii_digit())
}

fn parse_link(link: &str, local: bool) -> Result<(SocketAddr, Uuid, String)> {
    ensure!(
        link.len() <= 512 && link.is_ascii(),
        "不是有效的 LanDrop 连接码"
    );
    let (location, fragment) = link.split_once("/#").context("不是 LanDrop 连接二维码")?;
    let (addr, web) = if let Some(addr) = location.strip_prefix("http://") {
        (addr, true)
    } else {
        (
            location
                .strip_prefix("landrop://")
                .context("仅支持 LanDrop 连接二维码")?,
            false,
        )
    };
    let origin = addr
        .parse::<SocketAddr>()
        .context("二维码中的局域网地址无效")?;
    ensure!(valid_peer(origin, local), "仅支持局域网 IPv4 地址");
    let native = if web {
        let (join, part) = fragment
            .split_once('&')
            .context("这是仅供浏览器使用的旧二维码，请在新版电脑端刷新")?;
        let key = join.strip_prefix("join=").context("连接码格式无效")?;
        ensure!(hex_key(key), "网页连接码无效");
        part
    } else {
        fragment
    };
    let mut parts = native
        .strip_prefix("native=1.")
        .context("不支持该连接码版本")?
        .split('.');
    let port = parts
        .next()
        .context("缺少端口")?
        .parse::<u16>()
        .context("端口无效")?;
    let raw_id = parts.next().context("缺少设备编号")?;
    let id = Uuid::parse_str(raw_id).context("设备编号无效")?;
    let key = parts.next().context("缺少一次性授权")?;
    ensure!(
        parts.next().is_none()
            && hex_key(raw_id)
            && !id.is_nil()
            && hex_key(key)
            && port != 0
            && (web || origin.port() == port),
        "连接码数据不完整或已损坏"
    );
    Ok((SocketAddr::new(origin.ip(), port), id, key.to_owned()))
}
fn hex_key(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
impl Core {
    /// A phone uses the whole URL. The Windows QR uses just its fragment in
    /// addition to a separate Web-only ticket. Nothing is put in a query.
    pub fn issue_native_link(&self, ip: Ipv4Addr, web: Option<&str>) -> Result<String> {
        let net = self.inner.net.view.lock();
        let addr = net.tcp.context("文件服务未启动，暂不能生成连接码")?;
        ensure!(
            net.selected.iter().any(|a| a.ip == ip)
                || (ip.is_loopback() && addr.ip().is_loopback()),
            "本机网络已变化，请刷新"
        );
        let port = addr.port();
        let key = Uuid::new_v4().simple().to_string();
        let link = format!(
            "landrop://{ip}:{port}/#native=1.{port}.{}.{key}",
            self.device_id().simple()
        );
        *self.inner.net.link.lock() = Some(Grant {
            key,
            web: web.map(str::to_owned),
            deadline: Instant::now() + QR_TTL,
        });
        Ok(link)
    }
    pub fn revoke_native_link(&self) {
        self.inner.net.link.lock().take();
    }
    pub fn link_available(&self) -> bool {
        self.inner
            .net
            .link
            .lock()
            .as_ref()
            .is_some_and(|g| g.deadline > Instant::now())
    }
    /// Consume both halves atomically. A Web ticket never authenticates
    /// TCP and the native proof is never accepted by the HTTP login route.
    pub fn claim_web_link(&self, key: &str) -> bool {
        let mut lock = self.inner.net.link.lock();
        if lock
            .as_ref()
            .is_some_and(|g| g.deadline > Instant::now() && g.web.as_deref() == Some(key))
        {
            lock.take();
            true
        } else {
            false
        }
    }
    fn loopback_test(&self) -> bool {
        self.bindings.lock().bind.is_loopback()
    }
    /// Synchronous API for UI worker threads. No sockets are opened before
    /// validating the literal private IPv4 address; URLs are never fetched.
    pub fn connect_ip(&self, address: &str, pin: &str) -> Result<DeviceView> {
        let addr = address
            .parse::<SocketAddr>()
            .context("请输入 IPv4 地址和 1–65535 的 TCP 端口")?;
        ensure!(
            valid_peer(addr, self.loopback_test()),
            "请输入有效局域网 IPv4 和 TCP 端口"
        );
        ensure!(pin.is_empty() || validate_pin(pin), "配对码应为六位数字");
        let proof = (!pin.is_empty()).then(|| LinkProof::Pin(pin.into()));
        self.connect_now(addr, None, proof)
    }
    pub fn connect_qr(&self, link: &str) -> Result<DeviceView> {
        let (addr, id, key) = parse_link(link.trim(), self.loopback_test())?;
        self.connect_now(addr, Some(id), Some(LinkProof::Ticket(key)))
    }
    pub fn reconnect(&self, id: Uuid) -> Result<DeviceView> {
        let entry = self
            .inner
            .peers
            .lock()
            .recent
            .iter()
            .find(|h| h.id == id)
            .cloned()
            .context("没有该设备的历史地址")?;
        ensure!(
            valid_peer(entry.address, self.loopback_test()),
            "原地址不可用，请手动连接"
        );
        self.connect_now(entry.address, Some(id), None)
    }
    fn connect_now(
        &self,
        addr: SocketAddr,
        expected: Option<Uuid>,
        proof: Option<LinkProof>,
    ) -> Result<DeviceView> {
        ensure!(self._owner.is_some(), "此功能仅用于原生端");
        {
            let v = self.inner.net.view.lock();
            ensure!(
                v.tcp.is_none_or(|s| s.port() != addr.port())
                    || !v
                        .selected
                        .iter()
                        .any(|a| std::net::IpAddr::V4(a.ip) == addr.ip()),
                "不能连接本机"
            );
        }
        let result = self.runtime.block_on(handshake(
            &self.inner,
            addr,
            expected,
            proof,
            Duration::from_secs(5),
        ));
        let mut net = self.inner.net.view.lock();
        net.last_tcp = match &result {
            Ok(_) => format!("已连接 {addr}"),
            Err(e) => format!("连接 {addr} 失败：{e}"),
        };
        let message = net.last_tcp.clone();
        net.note(message);
        result
    }
}
fn make_mutual(inner: &Inner, id: Uuid, proof: Option<LinkProof>) -> bool {
    let mut peers = inner.peers.lock();
    match proof {
        Some(LinkProof::Pin(pin)) => {
            if !validate_pin(&pin) || pin != peers.pin {
                return false;
            }
            peers.pin = fresh_pin(&pin);
        }
        Some(LinkProof::Ticket(key)) => {
            let mut lock = inner.net.link.lock();
            if !lock
                .as_ref()
                .is_some_and(|g| g.key == key && Instant::now() < g.deadline)
            {
                return false;
            }
            lock.take();
        }
        None => {} // locally initiated handshake, after verifying PeerAccepted
    }
    if !peers.trusted.contains(&id) {
        peers.trusted.push(id)
    }
    if !peers.paired.contains(&id) {
        peers.paired.push(id)
    }
    persist(inner, peers);
    true
}
pub(super) fn remember_history(inner: &Inner, peer: &DiscoveredDevice) {
    if !valid_peer(peer.address, true) || inner.storage_dir.as_os_str().is_empty() {
        return;
    }
    let mut peers = inner.peers.lock();
    if !peers.trusted.contains(&peer.id) && !peers.paired.contains(&peer.id) {
        return;
    }
    peers.recent.retain(|h| h.id != peer.id);
    peers.recent.insert(
        0,
        HistoryEntry {
            id: peer.id,
            name: clean_name(&peer.name),
            address: peer.address,
            last_ms: network::now_ms(),
        },
    );
    peers.recent.truncate(12);
    persist(inner, peers);
}
fn track(inner: &Inner, dev: DiscoveredDevice) {
    let mut known = inner.net.direct.lock();
    if known.len() < 16 || known.contains_key(&dev.id) {
        known.insert(dev.id, dev.address);
    }
    drop(known);
    inner.net.view.lock().last_seen_ms = network::now_ms();
    push(inner, Event::DeviceFound(dev));
}
pub(super) fn inbound(inner: &Inner, peer: DiscoveredDevice, proof: LinkProof) -> bool {
    let ip = peer.address.ip();
    if !valid_peer(peer.address, true)
        || !inner.net.attempts.lock().permit(ip)
        || !make_mutual(inner, peer.id, Some(proof))
    {
        return false;
    }
    inner.net.attempts.lock().success(ip);
    inner.net.view.lock().last_tcp = format!("收到直连请求，配对成功：{}", peer.address);
    remember_history(inner, &peer);
    track(inner, peer);
    true
}

async fn handshake(
    inner: &Inner,
    addr: SocketAddr,
    expected: Option<Uuid>,
    proof: Option<LinkProof>,
    limit: Duration,
) -> Result<DeviceView> {
    let port = inner.model.lock().port.unwrap_or(0);
    let pairing = proof.is_some();
    if pairing {
        ensure!(port != 0, "请先恢复本机 TCP 接收服务")
    }
    let peer = timeout(limit, async {
        let mut stream = TcpStream::connect(addr)
            .await
            .map_err(|e| anyhow::anyhow!("无法连接指定 TCP 端口：{e}"))?;
        prepare_tcp(&stream)?;
        write(
            &mut stream,
            &Message::Hello {
                device_id: inner.id,
                name: inner.name.clone(),
                port,
            },
        )
        .await?;
        let Message::Hello {
            device_id: id,
            name,
            port: remote_port,
        } = next(&mut stream, CONTROL_LIMIT).await?
        else {
            bail!("对方不是 LanDrop 设备")
        };
        ensure!(
            !id.is_nil() && id != inner.id && expected.is_none_or(|e| e == id),
            "目标设备标识不符，请重新获取连接码"
        );
        ensure!(
            remote_port == addr.port(),
            "对方端口已变化，请重新扫码或输入当前端口"
        );
        if let Some(proof) = proof {
            let qr = matches!(proof, LinkProof::Ticket(_));
            write(&mut stream, &Message::Connect { proof }).await?;
            if !matches!(
                next(&mut stream, CONTROL_LIMIT).await?,
                Message::PairAccepted
            ) {
                if qr {
                    bail!("二维码已过期、已使用或授权无效，请刷新后重扫")
                }
                bail!("配对失败，请重新输入对方的六位配对码")
            }
        } else {
            let _ = write(&mut stream, &Message::Goodbye).await;
        }
        Ok::<_, anyhow::Error>(DiscoveredDevice {
            id,
            name: clean_name(&name),
            address: addr,
            pairing_code: String::new(),
        })
    })
    .await
    .context("连接超时，请检查局域网、地址和防火墙")??;
    if pairing {
        make_mutual(inner, peer.id, None);
    }
    let paired = {
        let peers = inner.peers.lock();
        peers.paired.contains(&peer.id) || peers.trusted.contains(&peer.id)
    };
    if pairing || (limit.as_secs() >= 5 && paired) {
        remember_history(inner, &peer);
    }
    let view = DeviceView {
        id: peer.id,
        name: peer.name.clone(),
        address: addr,
        paired,
    };
    track(inner, peer);
    Ok(view)
}
/// Bounded keepalive for explicit direct connections. After a lost contact,
/// retire the address. On start/resume only the three most recent *paired*
/// peers on an attached subnet are tried. No PIN, ticket, or file is sent.
pub(super) async fn maintain(inner: Arc<Inner>) {
    let mut tick = tokio::time::interval(Duration::from_secs(4));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last: Option<Instant> = None;
    loop {
        let requested = tokio::select! {
            _=inner.net.reconnect.notified()=>true,
            _=tick.tick()=>false,
        };
        let selected = inner.net.view.lock().selected.clone();
        let mut targets = inner.net.direct.lock().clone();
        if requested && last.is_none_or(|t| t.elapsed() > Duration::from_secs(6)) {
            last = Some(Instant::now());
            for item in inner.peers.lock().recent.iter().take(3) {
                if let SocketAddr::V4(v4) = item.address {
                    if selected.iter().any(|nic| nic.contains(*v4.ip()))
                        && valid_peer(item.address, false)
                        && inner.model.lock().resolve(item.id).is_none()
                    {
                        targets.entry(item.id).or_insert(item.address);
                    }
                }
            }
        }
        let mut tasks = tokio::task::JoinSet::new();
        for (id, addr) in targets {
            if !valid_peer(addr, false) {
                continue;
            }
            let inner = inner.clone();
            tasks.spawn(async move {
                if inner
                    .model
                    .lock()
                    .resolve(id)
                    .is_some_and(|dev| dev.address != addr)
                    || handshake(&inner, addr, Some(id), None, Duration::from_millis(1800))
                        .await
                        .is_err()
                {
                    let mut known = inner.net.direct.lock();
                    if known.get(&id) == Some(&addr) {
                        known.remove(&id);
                    }
                }
            });
        }
        while tasks.join_next().await.is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_parser_rejects_non_lan_or_ambiguous_payloads() {
        let id = Uuid::new_v4().simple();
        let key = Uuid::new_v4().simple();
        let s = format!("landrop://192.168.1.1:4444/#native=1.4444.{id}.{key}");
        assert!(parse_link(&s, false).is_ok());
        for bad in [
            s.replace("192.168.1.1", "127.0.0.1"),
            s.replace("192.168.1.1", "example.com"),
            s.replace("192.168.1.1", "1.1.1.1"),
            s.replace(":4444", ":4443"),
            format!("{s}&native=2"),
            s.replace("landrop://", "http://"),
            s.replace("landrop://", "file://"),
            s.replace("1.4444.", "1.0."),
        ] {
            assert!(parse_link(&bad, false).is_err());
        }
    }
}
