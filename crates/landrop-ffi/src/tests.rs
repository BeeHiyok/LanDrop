use super::*;
use landrop_core::{DiscoveredDevice, Phase};
use std::{
    fs, thread,
    time::{Duration, Instant},
};
fn wait(mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(8));
        thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn android_decision_uses_exact_pending_id() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let host = Core::new_with_download_dir("Windows", dir.join("a"), dir.join("out")).unwrap();
    let phone =
        Core::new_with_download_dir("Android", dir.join("b"), dir.join("downloads")).unwrap();
    phone.start_on(std::net::Ipv4Addr::LOCALHOST, 0);
    wait(|| phone.snapshot().port.is_some());
    let path = dir.join("photo.bin");
    fs::write(&path, b"payload").unwrap();
    for accept in [false, true] {
        let target = DiscoveredDevice {
            id: phone.device_id(),
            name: "phone".into(),
            address: ([127, 0, 0, 1], phone.snapshot().port.unwrap()).into(),
            pairing_code: phone.pairing_code(),
        };
        let id = host.send_paths(target, vec![path.clone()]);
        wait(|| {
            phone
                .snapshot()
                .transfers
                .iter()
                .any(|j| j.transfer_id == id && j.phase == Phase::Pending)
        });
        let snap = serde_json::to_value(phone.snapshot()).unwrap();
        let key = snap["transfers"][0]["transfer_id"].as_str().unwrap();
        assert_eq!(key, id.to_string());
        assert_eq!(snap["transfers"][0]["phase"], "pending");
        assert!(!respond(&phone, "", true));
        assert_eq!(fs::read_dir(phone.download_dir()).unwrap().count(), 0);
        assert!(respond(&phone, key, accept));
        assert!(!respond(&phone, key, !accept));
        wait(|| {
            host.snapshot().transfers.iter().any(|j| {
                j.transfer_id == id
                    && j.phase
                        == if accept {
                            Phase::Completed
                        } else {
                            Phase::Rejected
                        }
            })
        });
    }
    assert_eq!(
        fs::read(phone.download_dir().join("photo.bin")).unwrap(),
        b"payload"
    );
}

#[test]
fn android_source_is_bound_to_approval_and_exact_document_lengths() {
    use std::net::{Ipv4Addr, UdpSocket};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let host = Core::new_with_download_dir("Windows", dir.join("pc"), dir.join("saved")).unwrap();
    let phone = Phone::new(
        Core::new_with_download_dir("Phone", dir.join("phone"), dir.join("downloads")).unwrap(),
    );
    let udp = phone.core.start_isolated().unwrap();
    host.start_on(Ipv4Addr::LOCALHOST, 0);
    wait(|| host.snapshot().port.is_some());
    let key = host.device_id().to_string();
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .send_to(
            format!(
                "LANDROP1|{}|Windows|{}|",
                key,
                host.snapshot().port.unwrap()
            )
            .as_bytes(),
            udp,
        )
        .unwrap();
    wait(|| !phone.core.snapshot().devices.is_empty());
    let files = vec![
        FileEntry {
            relative_path: "相册".into(),
            is_dir: true,
            size: 0,
            modified_unix: 0,
        },
        FileEntry {
            relative_path: "相册/空目录".into(),
            is_dir: true,
            size: 0,
            modified_unix: 0,
        },
        FileEntry {
            relative_path: "相册/a".into(),
            is_dir: false,
            size: CHUNK_SIZE as u64 + 3,
            modified_unix: 0,
        },
        FileEntry {
            relative_path: "相册/b".into(),
            is_dir: false,
            size: 0,
            modified_unix: 0,
        },
    ];
    let data = serde_json::to_string(&files).unwrap();
    let pin = host.pairing_code();
    assert!(phone.offer(&key, "", &data).is_err());
    assert!(phone
        .offer(&key, &pin, &data.replace("相册/a", "../a"))
        .is_err());
    let id = phone.offer(&key, &pin, &data).unwrap();
    wait(|| host.transfer_phase(id) == Some(Phase::Pending));
    assert!(phone.writer(id, false).is_none());
    assert!(phone.writer(id, true).is_none());
    assert!(phone.offer(&key, "", &data).is_err());
    assert!(host.accept_transfer(id, false));
    wait(|| phone.core.transfer_phase(id) == Some(Phase::Rejected));
    assert!(phone.writer(id, false).is_none());
    for outcome in ["cancel", "abort", "wrong-size", "missing-commit", "ok"] {
        let id = phone.offer(&key, "", &data).unwrap();
        wait(|| host.transfer_phase(id) == Some(Phase::Pending));
        assert_eq!(fs::read_dir(host.download_dir()).unwrap().count(), 0);
        if outcome == "cancel" {
            assert!(phone.cancel(id));
            wait(|| host.transfer_phase(id) == Some(Phase::Cancelled));
            continue;
        }
        assert!(host.accept_transfer(id, true));
        wait(|| phone.core.transfer_phase(id) == Some(Phase::Transferring));
        assert!(phone.writer(Uuid::nil(), false).is_none());
        let tx = phone.writer(id, false).unwrap();
        if outcome == "wrong-size" {
            tx.blocking_send(vec![1; CHUNK_SIZE - 1]).unwrap();
            drop(tx);
            wait(|| phone.core.transfer_phase(id) == Some(Phase::Failed));
            wait(|| host.transfer_phase(id) == Some(Phase::Failed));
            continue;
        }
        tx.blocking_send(vec![1; CHUNK_SIZE]).unwrap();
        wait(|| {
            host.snapshot()
                .transfers
                .iter()
                .any(|t| t.transfer_id == id && t.completed == CHUNK_SIZE as u64)
        });
        if outcome == "abort" {
            assert!(phone.cancel(id));
            wait(|| host.transfer_phase(id) == Some(Phase::Cancelled));
            continue;
        }
        tx.blocking_send(vec![2; 3]).unwrap();
        drop(tx);
        let finish = phone.writer(id, true).unwrap();
        assert!(phone.writer(id, true).is_none());
        if outcome == "missing-commit" {
            drop(finish);
            wait(|| host.transfer_phase(id) == Some(Phase::Failed));
            continue;
        }
        finish.blocking_send(vec![]).unwrap();
        wait(|| phone.core.transfer_phase(id) == Some(Phase::Completed));
        let album = host.download_dir().join("相册");
        assert!(album.join("空目录").is_dir());
        assert_eq!(fs::read(album.join("b")).unwrap(), Vec::<u8>::new());
        assert_eq!(
            fs::read(album.join("a")).unwrap(),
            [vec![1; CHUNK_SIZE], vec![2; 3]].concat()
        );
        assert_eq!(fs::read_dir(phone.core.download_dir()).unwrap().count(), 0);
    }
}

#[test]
fn android_cached_selection_preserves_tree_and_waits_for_approval() {
    use std::net::{Ipv4Addr, UdpSocket};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("outgoing-cache");
    fs::create_dir_all(root.join("相册/空目录")).unwrap();
    fs::write(root.join("相册/照片.bin"), vec![7; CHUNK_SIZE + 19]).unwrap();
    fs::write(root.join("相册/空文件.txt"), []).unwrap();

    let host =
        Core::new_with_download_dir("Windows", tmp.path().join("pc"), tmp.path().join("saved"))
            .unwrap();
    let phone = Phone::new(
        Core::new_with_download_dir(
            "Android",
            tmp.path().join("phone"),
            tmp.path().join("downloads"),
        )
        .unwrap(),
    );
    let udp = phone.core.start_isolated().unwrap();
    host.start_on(Ipv4Addr::LOCALHOST, 0);
    wait(|| host.snapshot().port.is_some());
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .send_to(
            format!(
                "LANDROP1|{}|Windows|{}|",
                host.device_id(),
                host.snapshot().port.unwrap()
            )
            .as_bytes(),
            udp,
        )
        .unwrap();
    wait(|| !phone.core.snapshot().devices.is_empty());

    let id = phone
        .offer_cached(
            &host.device_id().to_string(),
            &host.pairing_code(),
            root.to_str().unwrap(),
        )
        .unwrap();
    wait(|| host.transfer_phase(id) == Some(Phase::Pending));
    assert_eq!(fs::read_dir(host.download_dir()).unwrap().count(), 0);
    assert!(host.accept_transfer(id, true));
    wait(|| phone.core.transfer_phase(id) == Some(Phase::Completed));

    let album = host.download_dir().join("相册");
    assert_eq!(
        fs::read(album.join("照片.bin")).unwrap(),
        vec![7; CHUNK_SIZE + 19]
    );
    assert!(album.join("空文件.txt").is_file());
    assert!(album.join("空目录").is_dir());
}

#[test]
fn stale_android_handles_cannot_access_recreated_cores() {
    let tmp = tempfile::tempdir().unwrap();
    let create =
        || Phone::new(Core::new_with_download_dir("test", tmp.path(), tmp.path()).unwrap());
    let first = register(create());
    let active = get(first).unwrap();
    close(first);
    close(first);
    let second = register(create());
    assert_ne!(first, second);
    assert!(get(first).is_none());
    assert_eq!(
        active.core.device_id(),
        get(second).unwrap().core.device_id()
    );
    close(second);
}
