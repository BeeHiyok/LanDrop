//! One-file, one-process verification helper for an authorized LAN test.
//! The receiver's first stdout line is PRIVATE to the launcher: it contains
//! a short-lived pairing code. Only the agreed sender, filename and exact
//! size can be accepted. No discovery, installed service or persistent trust.
use anyhow::{bail, ensure, Context, Result};
use landrop_core::{validate_relative, Core, DiscoveredDevice, Event};
use std::{
    env, fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["receive", ip, storage, dir, name, len, sender] => {
            let ip = ip.parse::<Ipv4Addr>()?;
            ensure!(
                ip.is_private() || ip.is_loopback(),
                "need a local test interface"
            );
            let len = len.parse::<u64>()?;
            let relative = validate_relative(name)?;
            ensure!(
                relative.components().count() == 1 && len > 0,
                "expected one named, nonempty file"
            );
            let dest = Path::new(dir).join(relative);
            ensure!(
                Path::new(dir).is_dir() && !dest.try_exists()?,
                "destination unavailable or already exists"
            );
            let available = landrop_core::usable_bytes(Path::new(dir))?;
            ensure!(len <= available, "not enough free space on device");
            let expected = Uuid::parse_str(sender)?;
            let core = Core::new_with_download_dir("LanDrop ARM64", *storage, *dir)?;
            core.start_on(ip, 0);
            let startup = Instant::now();
            let port = loop {
                let state = core.snapshot();
                if let Some(port) = state.port {
                    break port;
                }
                if let Some(warning) = state.warning {
                    bail!("{warning}");
                }
                ensure!(startup.elapsed().as_secs() < 10, "receiver did not start");
                thread::sleep(Duration::from_millis(10));
            };
            println!(
                "{}",
                serde_json::json!({"id":core.device_id(),"port":port,"code":core.pairing_code()})
            );
            io::stdout().flush()?;
            let mut running = None;
            let mut last = Instant::now();
            let mut mark = 0;
            loop {
                ensure!(
                    last.elapsed().as_secs() < 90,
                    "no receiver progress for 90 seconds"
                );
                for e in core.poll_events() {
                    match e {
                        Event::IncomingTransfer {
                            transfer_id,
                            device_id,
                            files,
                            ..
                        } => {
                            let yes = running.is_none()
                                && device_id == expected
                                && files.len() == 1
                                && !files[0].is_dir
                                && files[0].relative_path == *name
                                && files[0].size == len
                                && !dest.try_exists()?;
                            let accepted = core.accept_transfer(transfer_id, yes);
                            if yes && accepted {
                                running = Some(transfer_id);
                                println!("ACCEPT id={transfer_id} bytes={len} file={name}");
                            }
                        }
                        Event::Progress {
                            transfer_id,
                            completed,
                            ..
                        } if running == Some(transfer_id) => {
                            last = Instant::now();
                            if completed >> 30 > mark {
                                mark = completed >> 30;
                                println!("RECEIVE {mark} GiB");
                            }
                        }
                        Event::Completed { transfer_id } if running == Some(transfer_id) => {
                            let meta = fs::metadata(&dest)?;
                            ensure!(
                                meta.is_file() && meta.len() == len,
                                "bad file size after receiving"
                            );
                            println!("SAVED id={transfer_id} bytes={len} path={}", dest.display());
                            return Ok(());
                        }
                        Event::Cancelled {
                            transfer_id,
                            message,
                        }
                        | Event::Failed {
                            transfer_id,
                            message,
                        } if running == Some(transfer_id) => bail!("receiver: {message}"),
                        _ => {}
                    }
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        ["send", ip, store, source] => {
            let ip = ip.parse::<Ipv4Addr>()?;
            ensure!(
                ip.is_private() || ip.is_loopback(),
                "need a local test interface"
            );
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            let peer: serde_json::Value = serde_json::from_str(&line)?;
            let id = Uuid::parse_str(peer["id"].as_str().context("receiver id")?)?;
            let port = u16::try_from(peer["port"].as_u64().context("receiver port")?)?;
            let code = peer["code"].as_str().context("pairing code")?;
            let device = DiscoveredDevice {
                id,
                name: "LanDrop ARM64".into(),
                address: (ip, port).into(),
                pairing_code: code.into(),
            };
            let core = Core::new_with_download_dir(
                "LanDrop Windows",
                *store,
                Path::new(store).join("in"),
            )?;
            let start = Instant::now();
            let id = core.send_selection(device, vec![Path::new(source).to_owned()]);
            println!("SEND via LAN TCP {ip}:{port} id={id}");
            let mut last_progress = start;
            let mut last = 0;
            let mut next = 0;
            loop {
                ensure!(
                    last_progress.elapsed().as_secs() < 90,
                    "no sender progress for 90 seconds"
                );
                let snapshot = core.snapshot();
                let job = snapshot
                    .transfers
                    .iter()
                    .find(|j| j.transfer_id == id)
                    .context("transfer state lost")?;
                if job.completed != last {
                    last_progress = Instant::now();
                    last = job.completed;
                }
                if job.phase.finished() {
                    ensure!(
                        job.phase == landrop_core::Phase::Completed && job.completed == job.total,
                        "sender {:?}: {}",
                        job.phase,
                        job.message
                    );
                    let secs = start.elapsed().as_secs_f64();
                    println!(
                        "ACK id={id} bytes={} seconds={secs:.3} MiB_per_s={:.2}",
                        job.total,
                        job.total as f64 / 1048576. / secs
                    );
                    return Ok(());
                }
                if last >= next && last > 0 {
                    println!(
                        "sent={} total={} elapsed={:.2}s rate_MiB_s={:.2} eta_s={:?}",
                        last,
                        job.total,
                        start.elapsed().as_secs_f64(),
                        job.bytes_per_second as f64 / 1048576.,
                        job.eta_seconds
                    );
                    next = ((last >> 28) + 1) << 28;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        _ => {
            bail!("receive IP NEW_STORE DEST_DIR NAME SIZE SENDER_UUID | send IP NEW_STORE SOURCE")
        }
    }
}
