use super::*;
use std::io;
use std::{
    net::IpAddr,
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;

fn announcement(inner: &Inner, port: u16) -> String {
    format!("{DISCOVERY_MAGIC}|{}|{}|{port}|", inner.id, inner.name)
}
#[derive(Default)]
pub(super) struct Replies(HashMap<Ipv4Addr, Instant>);
impl Replies {
    #[cfg(test)]
    pub(super) fn target(&mut self, from: SocketAddr, now: Instant) -> Option<SocketAddr> {
        self.for_port(from, now, DISCOVERY_PORT)
    }
    fn for_port(&mut self, from: SocketAddr, now: Instant, port: u16) -> Option<SocketAddr> {
        let SocketAddr::V4(v4) = from else {
            return None;
        };
        let ip = *v4.ip();
        if from.port() == port || port == 0 || !(ip.is_private() || ip.is_link_local()) {
            return None;
        }
        self.0
            .retain(|_, t| now.saturating_duration_since(*t) < Duration::from_secs(1));
        if self.0.len() >= 128 || self.0.contains_key(&ip) {
            return None;
        }
        self.0.insert(ip, now);
        Some((ip, port).into())
    }
}
fn parse(bytes: &[u8], source: SocketAddr, own: Uuid) -> Option<(DiscoveredDevice, bool)> {
    let mut f = std::str::from_utf8(bytes).ok()?.split('|');
    if f.next()? != DISCOVERY_MAGIC {
        return None;
    };
    let id = Uuid::parse_str(f.next()?).ok()?;
    let name = clean_name(f.next()?);
    let port = f.next()?.parse().ok()?;
    let empty = f.next()?.is_empty();
    if f.next().is_some() || id == own || id.is_nil() || port == 0 {
        return None;
    }
    Some((
        DiscoveredDevice {
            id,
            name,
            address: SocketAddr::new(source.ip(), port),
            pairing_code: String::new(),
        },
        empty,
    ))
}
pub(super) async fn receive(inner: Arc<Inner>, socket: UdpSocket, local: SocketAddr) {
    let mut buf = [0; 2048];
    let mut replies = Replies::default();
    loop {
        let Ok((n, addr)) = socket.recv_from(&mut buf).await else {
            continue;
        };
        let Some((dev, empty)) = parse(&buf[..n], addr, inner.id) else {
            continue;
        };
        let tcp = {
            let mut v = inner.net.view.lock();
            if !local.ip().is_loopback() && !addr.ip().is_loopback() {
                let IpAddr::V4(ip) = addr.ip() else { continue };
                if !v.selected.iter().any(|n| n.contains(ip)) {
                    continue;
                }
            }
            if addr.port() == local.port() {
                v.replies_received += 1
            } else {
                v.received += 1
            }
            v.last_seen_ms = network::now_ms();
            v.tcp.map(|a| a.port())
        };
        push(&inner, Event::DeviceFound(dev));
        if local.ip().is_loopback() || !empty {
            continue;
        }
        if let (Some(port), Some(target)) =
            (tcp, replies.for_port(addr, Instant::now(), local.port()))
        {
            if socket
                .send_to(announcement(&inner, port).as_bytes(), target)
                .await
                .is_ok()
            {
                inner.net.view.lock().replies += 1
            }
        }
    }
}
struct Sender {
    socket: UdpSocket,
    nic: Adapter,
}
impl Sender {
    async fn open(nic: Adapter) -> io::Result<Self> {
        let s = UdpSocket::bind((nic.ip, 0)).await?;
        s.set_broadcast(true)?;
        Ok(Self { socket: s, nic })
    }
    async fn send(&self, inner: &Inner, msg: &[u8], port: u16) {
        let mut targets = vec![Ipv4Addr::BROADCAST];
        if self.nic.broadcast != Ipv4Addr::BROADCAST {
            targets.push(self.nic.broadcast)
        }
        for ip in targets {
            if self.socket.send_to(msg, (ip, port)).await.is_ok() {
                let mut v = inner.net.view.lock();
                v.broadcasts += 1;
                if ip != Ipv4Addr::BROADCAST {
                    v.directed += 1
                }
            }
        }
    }
}
pub(super) async fn watch_network(inner: Arc<Inner>) {
    tokio::spawn(direct::maintain(inner.clone()));
    let mut senders: Vec<Sender> = Vec::new();
    let mut epoch = 0;
    let mut tick = tokio::time::interval(Duration::from_millis(800));
    loop {
        tokio::select! {_=tick.tick()=>{},_=inner.net.refresh.notified()=>{}}
        let (nics, tcp, udp, generation) = {
            let mut v = inner.net.view.lock();
            let all = adapters();
            let chosen = v.config.chosen(&all);
            if v.selected != chosen {
                v.selected = chosen.clone();
                v.interfaces = all;
                v.generation += 1;
                inner.model.lock().reset_network()
            }
            (
                v.selected.clone(),
                v.tcp.map(|a| a.port()),
                v.config.udp,
                v.generation,
            )
        };
        if epoch != generation || senders.len() != nics.len() {
            senders.clear();
            for n in nics.clone() {
                if let Ok(s) = Sender::open(n).await {
                    senders.push(s)
                }
            }
            epoch = generation
        }
        if let Some(port) = tcp {
            if udp != 0 {
                let msg = announcement(&inner, port);
                for s in &senders {
                    s.send(&inner, msg.as_bytes(), udp).await
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_reply_port_and_ignored_credential() {
        let ip: SocketAddr = "192.168.0.2:50000".parse().unwrap();
        let mut r = Replies::default();
        let now = Instant::now();
        assert_eq!(r.for_port(ip, now, 41001).unwrap().port(), 41001);
        assert!(r
            .for_port(
                "192.168.0.2:41001".parse().unwrap(),
                now + Duration::from_secs(3),
                41001
            )
            .is_none());
        let id = Uuid::new_v4();
        let (d, e) = parse(
            format!("LANDROP1|{id}|hello|12345|042222").as_bytes(),
            ip,
            Uuid::new_v4(),
        )
        .unwrap();
        assert!(!e && d.pairing_code.is_empty());
    }
}
