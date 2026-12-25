//! A disposable, pipe-controlled peer pair for scripts/browser-e2e.cjs.
//! Do not use personal files here: every input/output lives in a new TempDir.
//! The first reply on the private pipe contains ephemeral test credentials.
use anyhow::{Context, Result};
use landrop_core::{Core, DiscoveredDevice};
use landrop_web::WebService;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, Write},
    net::{Ipv4Addr, UdpSocket},
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
fn ready(c: &Core) -> Result<u16> {
    let start = Instant::now();
    loop {
        if let Some(port) = c.snapshot().port {
            return Ok(port);
        }
        anyhow::ensure!(
            start.elapsed() < Duration::from_secs(5),
            "TCP listener not ready"
        );
        thread::sleep(Duration::from_millis(5));
    }
}
fn respond(v: Value) {
    println!("{v}");
    io::stdout().flush().unwrap();
}
fn create(dir: &Path, name: &str, mib: usize) -> Result<std::path::PathBuf> {
    let path = dir.join(name);
    let mut file = fs::File::create(&path)?;
    if mib > 0 {
        let bytes: Vec<_> = (0..1048576).map(|i| (i % 251) as u8).collect();
        for _ in 0..mib {
            file.write_all(&bytes)?;
        }
    } else {
        file.write_all("LanDrop · 本机验证\n".as_bytes())?;
    }
    Ok(path)
}
fn main() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("landrop-e2e-")
        .tempdir_in(std::env::current_dir()?)?;
    let root = dir.path();
    let host = Arc::new(Core::new_with_download_dir(
        "Windows 电脑",
        root.join("host"),
        root.join("computer"),
    )?);
    let peer =
        Core::new_with_download_dir("书房工作站", root.join("peer"), root.join("workstation"))?;
    let discovery = host.start_isolated()?;
    peer.start_on(LOCAL, 0);
    let host_port = ready(&host)?;
    let peer_port = ready(&peer)?;
    let web = WebService::start(host.clone())?;
    let mut web = Some(web);
    let endpoint = DiscoveredDevice {
        id: host.device_id(),
        name: host.name().into(),
        address: (LOCAL, host_port).into(),
        pairing_code: host.pairing_code(),
    };
    let announce = format!("LANDROP1|{}|{}|{peer_port}|", peer.device_id(), peer.name());
    let running = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let signal = running.clone();
    thread::spawn(move || {
        let socket = UdpSocket::bind((LOCAL, 0)).unwrap();
        while signal.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = socket.send_to(announce.as_bytes(), discovery);
            thread::sleep(Duration::from_secs(1));
        }
    });
    let status = |w: &WebService| {
        json!({
            "port":w.address().port(),"urls":w.urls(),"token":w.token(),"pin":peer.pairing_code(),
            "peer":peer.device_id(),"host":host.device_id(),"dir":root,"pid":std::process::id(),
        })
    };
    respond(status(web.as_ref().unwrap()));
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let cmd = request["cmd"].as_str().context("cmd")?;
        let w = || web.as_ref().context("web is stopped");
        let id = || -> Result<_> { Ok(Uuid::parse_str(request["id"].as_str().context("id")?)?) };
        let mib = request["mib"].as_u64().unwrap_or(0).min(512) as usize;
        let result = match cmd {
            "qr" => {
                json!({"url":w()?.issue_link(request["endpoint"].as_u64().unwrap_or(0) as usize).0})
            }
            "rotate" => {
                web.as_mut().unwrap().rotate_token();
                status(web.as_ref().unwrap())
            }
            "browsers" => json!(w()?.browsers()),
            "capacity" => {
                let web = web.as_mut().context("web is stopped")?;
                let limits = serde_json::from_value(request["limits"].clone())?;
                web.set_capacity(limits)?;
                json!(web.capacity())
            }
            "stop" => {
                web.take();
                json!(true)
            }
            "start" => {
                web = Some(WebService::start(host.clone())?);
                status(web.as_ref().unwrap())
            }
            "state" => json!({"host":host.snapshot().transfers,"peer":peer.snapshot().transfers}),
            "peer-send" => {
                let path = create(root, "工作站资料.txt", mib)?;
                let empty = root.join("空文件.txt");
                fs::write(&empty, [])?;
                json!(peer.send_paths(endpoint.clone(), vec![path, empty]))
            }
            "desktop-send" => {
                let path = create(root, "项目说明.txt", mib)?;
                json!(w()?.send_to_browser(id()?, vec![path]))
            }
            "return-album" => {
                let path = root.join("computer").join("批量相册");
                anyhow::ensure!(path.is_dir(), "volume fixture not yet received");
                json!(w()?.send_to_browser(id()?, vec![path]))
            }
            "accept" | "reject" | "cancel" => {
                let core = if request["at"] == "peer" {
                    &peer
                } else {
                    &*host
                };
                json!(if cmd == "cancel" {
                    core.cancel_transfer(id()?)
                } else {
                    core.accept_transfer(id()?, cmd == "accept")
                })
            }
            "quit" => break,
            _ => anyhow::bail!("unexpected command"),
        };
        respond(result);
    }
    running.store(false, std::sync::atomic::Ordering::Relaxed);
    drop(web);
    drop(peer);
    drop(host);
    dir.close()?;
    Ok(())
}
