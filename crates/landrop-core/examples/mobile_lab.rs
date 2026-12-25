//! Local test peer for scripts/android-emulator-e2e.py. The private stdin pipe
//! is the only controller. Loopback only unless --wifi <private peer IPv4>
//! explicitly enables normal LAN discovery for a physical-device check.
use anyhow::{ensure, Context, Result};
use landrop_core::{Core, DiscoveredDevice};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, Write},
    net::Ipv4Addr,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn emit(reply: Value) -> Result<()> {
    println!("{reply}");
    io::stdout().flush()?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let address = match args.as_slice() {
        [] => Ipv4Addr::LOCALHOST,
        [flag, addr] if flag == "--wifi" => {
            let target = addr.parse::<Ipv4Addr>()?;
            ensure!(target.is_private(), "private LAN peer required");
            target
        }
        _ => anyhow::bail!("usage: mobile_lab [--wifi <private IPv4>]"),
    };
    let dir = tempfile::Builder::new()
        .prefix("mobile-lab-")
        .tempdir_in(std::env::current_dir()?)?;
    let store = dir.path().join("received");
    let host = Core::new_with_download_dir("LanDrop QA", dir.path().join("host"), store.clone())?;
    if address.is_loopback() {
        host.start_on(Ipv4Addr::LOCALHOST, 0);
    } else {
        host.start();
    }
    let start = Instant::now();
    while host.snapshot().port.is_none() {
        ensure!(start.elapsed() < Duration::from_secs(5), "listener failed");
        thread::sleep(Duration::from_millis(10));
    }
    let folder_name = format!("MobileQA-{}", &host.device_id().simple().to_string()[..8]);
    // These test-only credentials are never printed by the controlling script.
    emit(
        json!({"device":host.device_id(),"port":host.snapshot().port,
        "pin":host.pairing_code(),"store":store,"folder":folder_name}),
    )?;
    for line in io::stdin().lock().lines() {
        let req: Value = serde_json::from_str(&line?)?;
        let id = || -> Result<_> { Ok(Uuid::parse_str(req["id"].as_str().context("id")?)?) };
        let cmd = req["cmd"].as_str().context("cmd")?;
        let reply = match cmd {
            "state" => json!(host.snapshot().transfers),
            "discovered" => {
                let target = id()?;
                json!(host
                    .snapshot()
                    .devices
                    .iter()
                    .any(|d| d.address.ip() == address && d.id == target))
            }
            "accept" | "reject" => json!(host.accept_transfer(id()?, cmd == "accept")),
            "cancel" => json!(host.cancel_transfer(id()?)),
            "send" => {
                let port = u16::try_from(req["port"].as_u64().context("port")?)?;
                let peer = DiscoveredDevice {
                    id: id()?,
                    name: "Android".into(),
                    address: (address, port).into(),
                    pairing_code: req["pin"].as_str().context("pin")?.to_owned(),
                };
                let folder = dir.path().join(&folder_name);
                fs::create_dir_all(folder.join("empty-dir"))?;
                fs::write(folder.join("zero.txt"), [])?;
                let mut data = fs::File::create(folder.join("from-PC.bin"))?;
                for n in 0..37u8 {
                    data.write_all(&vec![n; 65536])?;
                }
                data.write_all(b"LanDrop-EOF")?;
                drop(data);
                json!(host.send_selection(peer, vec![folder]))
            }
            "quit" => break,
            _ => anyhow::bail!("unexpected command"),
        };
        emit(reply)?;
    }
    drop(host);
    dir.close()?;
    Ok(())
}
