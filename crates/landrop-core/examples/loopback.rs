//! LAN path performance probe. Supply an existing source file and a NEW empty work directory.
use landrop_core::{Core, DiscoveredDevice, Event};
use std::{
    env, fs,
    net::SocketAddr,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

fn main() -> anyhow::Result<()> {
    let mut args = env::args_os().skip(1);
    let source = PathBuf::from(args.next().expect("source file"));
    let dir = PathBuf::from(args.next().expect("new output directory"));
    fs::create_dir(&dir)?;
    let size = fs::metadata(&source)?.len();
    let sender = Core::new_with_download_dir("Probe A", dir.join("a"), dir.join("out"))?;
    let receiver = Core::new_with_download_dir("Probe B", dir.join("b"), dir.join("in"))?;
    receiver.start_on(std::net::Ipv4Addr::LOCALHOST, 0);
    let start = Instant::now();
    let mut remote = None;
    while remote.is_none() {
        anyhow::ensure!(start.elapsed().as_secs() < 10, "listener timeout");
        for event in receiver.poll_events() {
            if let Event::Ready { port, pairing_code } = event {
                remote = Some(DiscoveredDevice {
                    id: receiver.device_id(),
                    name: "Probe B".into(),
                    address: SocketAddr::from(([127, 0, 0, 1], port)),
                    pairing_code,
                });
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    let t0 = Instant::now();
    let id = sender.send_paths(remote.unwrap(), vec![source]);
    let mut samples = 0u64;
    let mut last_mark = 0u64;
    let mut last_progress = Instant::now();
    let mut finished = 0;
    loop {
        anyhow::ensure!(
            last_progress.elapsed().as_secs() < 180,
            "no transfer progress in 180 seconds"
        );
        for event in sender
            .poll_events()
            .into_iter()
            .chain(receiver.poll_events())
        {
            match event {
                Event::IncomingTransfer { transfer_id, .. } if transfer_id == id => {
                    receiver.accept_transfer(id, true);
                }
                Event::Progress {
                    completed, total, ..
                } => {
                    samples += 1;
                    last_progress = Instant::now();
                    if size >= 1 << 30 && completed / (1 << 30) > last_mark {
                        last_mark = completed / (1 << 30);
                        println!("LAN {last_mark} GiB  completed={completed} total={total} elapsed={:.2}s",t0.elapsed().as_secs_f64());
                    }
                }
                Event::Rejected { message, .. } => anyhow::bail!("{message}"),
                Event::Failed { message, .. } | Event::Cancelled { message, .. } => {
                    anyhow::bail!("{message}")
                }
                Event::Completed { transfer_id } if transfer_id == id => finished += 1,
                _ => {}
            }
        }
        if finished == 2 {
            let secs = t0.elapsed().as_secs_f64();
            println!(
                "bytes={size} seconds={secs:.4} MiB_per_s={:.2} progress_events={samples}",
                size as f64 / 1048576. / secs
            );
            return Ok(());
        }
        thread::sleep(Duration::from_millis(1));
    }
}
