use landrop_core::{Core, Phase};
use serde_json::json;
use std::{
    io::{self, BufRead, Write},
    net::Ipv4Addr,
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
fn out(v: serde_json::Value) {
    println!("{v}");
    io::stdout().flush().unwrap();
}
fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    anyhow::ensure!(
        args.len() >= 3,
        "usage: physical_lab <phone-ip> <pin> [send]"
    );
    let ip = args[1].parse::<Ipv4Addr>()?;
    let pin = args[2].clone();
    let send = args.get(3).is_some_and(|s| s == "send");
    let root = std::env::var_os("LANDROP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("landrop-physical-{0}", Uuid::new_v4()))
        });
    let core =
        Core::new_with_download_dir("Windows QA", root.join("config"), root.join("downloads"))?;
    core.start();
    let deadline = Instant::now() + Duration::from_secs(20);
    let device = loop {
        if let Some(d) = core
            .snapshot()
            .devices
            .into_iter()
            .find(|d| d.address.ip() == ip)
        {
            break d;
        }
        anyhow::ensure!(Instant::now() < deadline, "phone not discovered");
        thread::sleep(Duration::from_millis(150));
    };
    out(
        json!({"event":"ready", "id":device.id, "name":device.name, "address":device.address, "pin":core.pairing_code(), "phone_pin":pin, "root":root}),
    );
    let mut id = None;
    if send {
        let file = root.join("PC_to_phone.bin");
        std::fs::write(
            &file,
            (0..1_048_576).map(|i| (i % 251) as u8).collect::<Vec<_>>(),
        )?;
        id = Some(core.send_selection(core.resolve_device(device.id, &pin)?, vec![file]));
        out(json!({"event":"sent", "id":id}));
    }
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    loop {
        while let Ok(line) = rx.try_recv() {
            let mut fields = line.split_whitespace();
            if fields.next() == Some("accept") {
                if let Some(raw) = fields.next() {
                    let transfer: Uuid = raw.parse()?;
                    out(json!({"event":"accept", "ok":core.accept_transfer(transfer, true)}));
                }
            }
        }
        if !send {
            for job in core.snapshot().transfers {
                if job.phase == Phase::Pending {
                    out(
                        json!({"event":"pending", "id":job.transfer_id, "files":job.files, "total":job.total}),
                    );
                    id = Some(job.transfer_id);
                }
            }
        }
        if let Some(transfer) = id {
            if let Some(phase) = core.transfer_phase(transfer) {
                if phase.finished() {
                    out(json!({"event":"done", "id":transfer, "phase":format!("{phase:?}")}));
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(120));
    }
    Ok(())
}
