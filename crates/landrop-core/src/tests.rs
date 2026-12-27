use super::*;
use std::{fs, thread, time::Duration};

#[test]
fn wifi_replies_are_lan_only_rate_limited_and_never_echo() {
    let now = std::time::Instant::now();
    let mut replies = Replies::default();
    let peer = SocketAddr::from(([192, 168, 10, 18], 41812));
    let target = replies.target(peer, now).unwrap();
    assert_eq!(target, SocketAddr::new(peer.ip(), DISCOVERY_PORT));
    assert!(replies.target(peer, now).is_none());
    let later = now + Duration::from_secs(3);
    assert!(replies.target(target, later).is_none());
    assert!(replies
        .target("127.0.0.1:41234".parse().unwrap(), later)
        .is_none());
    assert!(replies
        .target("203.0.113.1:41234".parse().unwrap(), later)
        .is_none());
    assert_eq!(replies.target(peer, later), Some(target));
}

fn unique_temp_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("landrop-{label}-{}", Uuid::new_v4()))
}

fn wait_ready(core: &Core) -> (u16, String) {
    for _ in 0..200 {
        for event in core.poll_events() {
            if let Event::Ready { port, pairing_code } = event {
                return (port, pairing_code);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("core did not become ready")
}

#[test]
fn safe_join_rejects_traversal() {
    assert_eq!(
        validate_relative("folder/file.txt").unwrap(),
        PathBuf::from("folder/file.txt")
    );
    assert!(validate_relative("../escape.txt").is_err());
    assert!(validate_relative("").is_err());
    assert!(validate_relative("C:\\escape.txt").is_err());
}

#[test]
fn local_transfer_handles_empty_files_and_directories() {
    let base = unique_temp_dir("e2e");
    let source = base.join("source");
    let sender_store = base.join("sender-store");
    let receiver_store = base.join("receiver-store");
    let downloads = base.join("downloads");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::write(source.join("nested/data.txt"), b"hello LanDrop").unwrap();
    fs::write(source.join("nested/empty.bin"), []).unwrap();

    let sender =
        Core::new_with_download_dir("sender", sender_store, base.join("sender-downloads")).unwrap();
    let receiver =
        Core::new_with_download_dir("receiver", receiver_store, downloads.clone()).unwrap();
    sender.start_on(std::net::Ipv4Addr::LOCALHOST, 0);
    receiver.start_on(std::net::Ipv4Addr::LOCALHOST, 0);
    let (receiver_port, receiver_code) = wait_ready(&receiver);
    let _ = wait_ready(&sender);

    let transfer_id = sender.send_paths(
        DiscoveredDevice {
            id: receiver.device_id(),
            name: "receiver".into(),
            address: SocketAddr::from(([127, 0, 0, 1], receiver_port)),
            pairing_code: receiver_code,
        },
        vec![source.clone()],
    );

    let mut accepted = false;
    let mut completed = false;
    for _ in 0..500 {
        for event in receiver.poll_events() {
            match event {
                Event::IncomingTransfer {
                    transfer_id: incoming,
                    ..
                } => {
                    assert_eq!(incoming, transfer_id);
                    receiver.accept_transfer(incoming, true);
                    accepted = true;
                }
                Event::Completed { transfer_id: done } if done == transfer_id => {
                    completed = true;
                }
                Event::Failed {
                    transfer_id: failed,
                    message,
                } => {
                    panic!("receiver failed {failed}: {message}");
                }
                _ => {}
            }
        }
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(accepted, "receiver never requested acceptance");
    assert!(completed, "transfer did not complete");
    assert_eq!(
        fs::read(downloads.join("nested/data.txt")).unwrap(),
        b"hello LanDrop"
    );
    assert!(downloads.join("nested/empty.bin").is_file());
    let _ = fs::remove_dir_all(base);
}

#[test]
fn receiver_can_cancel_before_acceptance() {
    let base = unique_temp_dir("cancel");
    let source = base.join("payload.bin");
    let downloads = base.join("downloads");
    fs::create_dir_all(&base).unwrap();
    fs::write(&source, b"cancel me").unwrap();

    let sender = Core::new_with_download_dir(
        "sender",
        base.join("sender-store"),
        base.join("sender-downloads"),
    )
    .unwrap();
    let receiver =
        Core::new_with_download_dir("receiver", base.join("receiver-store"), downloads.clone())
            .unwrap();
    sender.start_on(std::net::Ipv4Addr::LOCALHOST, 0);
    receiver.start_on(std::net::Ipv4Addr::LOCALHOST, 0);
    let (receiver_port, receiver_code) = wait_ready(&receiver);
    let _ = wait_ready(&sender);
    let transfer_id = sender.send_paths(
        DiscoveredDevice {
            id: receiver.device_id(),
            name: "receiver".into(),
            address: SocketAddr::from(([127, 0, 0, 1], receiver_port)),
            pairing_code: receiver_code,
        },
        vec![source],
    );

    let mut cancelled = false;
    for _ in 0..500 {
        for event in receiver.poll_events() {
            if let Event::IncomingTransfer {
                transfer_id: incoming,
                ..
            } = event
            {
                assert_eq!(incoming, transfer_id);
                receiver.cancel_transfer(incoming);
            }
        }
        for event in sender.poll_events() {
            if let Event::Cancelled {
                transfer_id: cancelled_id,
                ..
            } = event
            {
                cancelled = cancelled_id == transfer_id;
            }
        }
        if cancelled {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(cancelled, "sender did not observe cancellation");
    assert!(!downloads.join("payload.bin").exists());
    let _ = fs::remove_dir_all(base);
}

fn wait_for(core: &Core, id: Uuid, expected: Phase) -> TransferView {
    let now = std::time::Instant::now();
    loop {
        if let Some(view) = core
            .snapshot()
            .transfers
            .into_iter()
            .find(|j| j.transfer_id == id)
        {
            if view.phase == expected {
                return view;
            }
            assert!(
                !view.phase.finished(),
                "unexpected on {}: {:?}, expected {expected:?}",
                core.name(),
                view
            );
        }
        assert!(
            now.elapsed() < Duration::from_secs(8),
            "timed out waiting for {expected:?} on {}",
            core.name()
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn pair(base: &Path) -> (Core, Core, DiscoveredDevice) {
    let a = Core::new_with_download_dir("发送", base.join("A"), base.join("AD")).unwrap();
    let b = Core::new_with_download_dir("接收", base.join("B"), base.join("BD")).unwrap();
    b.start_on(Ipv4Addr::LOCALHOST, 0);
    let (port, code) = wait_ready(&b);
    let target = DiscoveredDevice {
        id: b.device_id(),
        name: b.name().into(),
        address: (Ipv4Addr::LOCALHOST, port).into(),
        pairing_code: code,
    };
    (a, b, target)
}

#[test]
fn windows_and_web_subscriptions_both_receive_every_phase() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, remote) = pair(tmp.path());
    let f = tmp.path().join("本地.bin");
    let data = vec![13; CHUNK_SIZE * 2 + 13];
    fs::write(&f, &data).unwrap();
    let mut windows = b.subscribe();
    let mut web = b.subscribe();
    let mut revision = b.changes();
    let id = a.send_paths(remote, vec![f]);
    wait_for(&b, id, Phase::Pending);
    assert!(b.accept_transfer(id, true));
    assert!(!b.accept_transfer(id, false) && b.accept_temporary(id).is_none());
    let done = wait_for(&a, id, Phase::Completed);
    assert_eq!(done.total, data.len() as u64);
    wait_for(&b, id, Phase::Completed);
    assert!(revision.has_changed().unwrap());
    assert!(*revision.borrow_and_update() >= 6);
    assert!(
        matches!(windows.blocking_recv(),Ok(Event::IncomingTransfer{transfer_id,..}) if transfer_id==id)
    );
    assert!(
        matches!(web.blocking_recv(),Ok(Event::IncomingTransfer{transfer_id,..}) if transfer_id==id)
    );
    for receiver in [&mut windows, &mut web] {
        assert!(
            matches!(receiver.blocking_recv(),Ok(Event::Accepted{transfer_id,..}) if transfer_id==id)
        );
        for n in [CHUNK_SIZE, CHUNK_SIZE * 2, data.len()] {
            assert!(
                matches!(receiver.blocking_recv(),Ok(Event::Progress{transfer_id,completed,..}) if transfer_id==id && completed==n as u64)
            );
        }
        assert!(
            matches!(receiver.blocking_recv(),Ok(Event::Completed{transfer_id}) if transfer_id==id)
        );
    }
    assert_eq!(b.poll_events().len(), 6);
    assert_eq!(fs::read(b.download_dir().join("本地.bin")).unwrap(), data);
    assert!(!b.cancel_transfer(id));
}

#[test]
fn sender_can_cancel_while_waiting_and_receiver_can_reject() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, remote) = pair(tmp.path());
    let path = tmp.path().join("文件.txt");
    fs::write(&path, "不会落盘").unwrap();
    let id = a.send_paths(remote.clone(), vec![path.clone()]);
    wait_for(&b, id, Phase::Pending);
    assert!(a.cancel_transfer(id));
    wait_for(&b, id, Phase::Cancelled);
    wait_for(&a, id, Phase::Cancelled);
    assert!(!b.accept_transfer(id, true));
    let new = a.send_paths(remote, vec![path]);
    wait_for(&b, new, Phase::Pending);
    assert!(b.accept_transfer(new, false));
    wait_for(&b, new, Phase::Rejected);
    wait_for(&a, new, Phase::Rejected);
    assert_eq!(b.download_dir().read_dir().unwrap().count(), 0);
}

#[test]
fn pairing_failure_then_trust_persists_across_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("readme");
    fs::write(&file, "test").unwrap();
    let old = {
        let (a, b, remote) = pair(tmp.path());
        let mut wrong = remote.clone();
        wrong.pairing_code.clear();
        let first = a.send_paths(wrong, vec![file.clone()]);
        assert!(wait_for(&a, first, Phase::Failed)
            .message
            .contains("配对失败"));
        assert!(b.snapshot().transfers.is_empty());
        let second = a.send_paths(remote, vec![file.clone()]);
        wait_for(&b, second, Phase::Pending);
        assert!(b.accept_transfer(second, true));
        wait_for(&a, second, Phase::Completed);
        (a.device_id(), b.device_id())
    };
    let (a, b, mut remote) = pair(tmp.path());
    assert_eq!((a.device_id(), b.device_id()), old);
    remote.pairing_code.clear();
    let id = a.send_paths(remote, vec![file]);
    wait_for(&b, id, Phase::Pending);
    let rx = b.accept_temporary(id).unwrap();
    let received = rx.blocking_recv().unwrap();
    wait_for(&a, id, Phase::Completed);
    let dir = received.directory.path().to_owned();
    assert_eq!(fs::read(dir.join("readme")).unwrap(), b"test");
    drop(received);
    assert!(!dir.exists());
}

#[test]
fn wrong_pairing_code_is_terminal_and_does_not_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let (sender, receiver, mut remote) = pair(tmp.path());
    remote.pairing_code = if receiver.pairing_code() == "111111" {
        "222222".into()
    } else {
        "111111".into()
    };
    let file = tmp.path().join("pairing.txt");
    fs::write(&file, b"pairing failure").unwrap();

    let started = std::time::Instant::now();
    let id = sender.send_paths(remote, vec![file]);
    let failed = wait_for(&sender, id, Phase::Failed);

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "pairing was retried"
    );
    assert!(failed.message.contains("配对失败"));
    assert!(receiver.snapshot().transfers.is_empty());
}

#[test]
fn unfinished_and_malformed_transfers_clean_every_staged_item() {
    use landrop_protocol::{decode, encode, Message};
    use std::io::{Read, Write};
    fn recv(stream: &mut std::net::TcpStream) -> Message {
        let mut len = [0; 4];
        stream.read_exact(&mut len).unwrap();
        let mut body = vec![0; u32::from_be_bytes(len) as usize];
        stream.read_exact(&mut body).unwrap();
        decode(&body).unwrap()
    }
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, remote) = pair(tmp.path());
    for test in [
        "early-payload",
        "partial-cancel",
        "disconnect",
        "bad-offset",
        "cancel",
        "incomplete",
    ] {
        let mut socket = std::net::TcpStream::connect(remote.address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let send = |socket: &mut std::net::TcpStream, msg| {
            socket.write_all(&encode(&msg).unwrap()).unwrap()
        };
        send(
            &mut socket,
            Message::Hello {
                device_id: a.device_id(),
                name: "Probe".into(),
                port: 0,
            },
        );
        assert!(matches!(recv(&mut socket), Message::Hello { .. }));
        send(
            &mut socket,
            Message::PairRequest {
                code: remote.pairing_code.clone(),
            },
        );
        assert!(matches!(recv(&mut socket), Message::PairAccepted));
        let id = Uuid::new_v4();
        let file = |s: &str, size| FileEntry {
            relative_path: s.into(),
            size,
            modified_unix: 0,
            is_dir: false,
        };
        send(
            &mut socket,
            Message::Offer {
                transfer_id: id,
                files: vec![file("part", 10), file("folder/empty", 0)],
            },
        );
        wait_for(&b, id, Phase::Pending);
        if test == "early-payload" {
            send(
                &mut socket,
                Message::FileChunk {
                    transfer_id: id,
                    file_index: 0,
                    offset: 3,
                    data: vec![1, 2, 3],
                    last: false,
                },
            );
            wait_for(&b, id, Phase::Failed);
            assert!(!b.accept_transfer(id, true));
            assert_eq!(b.download_dir().read_dir().unwrap().count(), 0);
            continue;
        }
        if test == "partial-cancel" {
            let bytes = encode(&Message::Cancel {
                transfer_id: id,
                reason: "发送方已取消".into(),
            })
            .unwrap();
            socket.write_all(&bytes[..2]).unwrap();
            // Once the first byte wins select!, its decision receiver is
            // dropped. A late click may already return false; the sender's
            // Cancel must still be decoded, never parsed as a new data frame.
            let _ = b.accept_transfer(id, true);
            socket.write_all(&bytes[2..]).unwrap();
            wait_for(&b, id, Phase::Cancelled);
            assert_eq!(b.download_dir().read_dir().unwrap().count(), 0);
            continue;
        }
        assert!(b.accept_transfer(id, true));
        assert!(matches!(recv(&mut socket), Message::Accept { .. }));
        send(
            &mut socket,
            Message::FileChunk {
                transfer_id: id,
                file_index: 0,
                offset: 3,
                data: vec![1, 2, 3],
                last: false,
            },
        );
        let t = std::time::Instant::now();
        while b.snapshot().transfers[0].completed != 3 {
            assert!(t.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(2));
        }
        match test {
            "disconnect" => drop(socket),
            "bad-offset" => send(
                &mut socket,
                Message::FileChunk {
                    transfer_id: id,
                    file_index: 0,
                    offset: 7,
                    data: vec![4],
                    last: false,
                },
            ),
            "incomplete" => send(&mut socket, Message::TransferDone { transfer_id: id }),
            _ => {
                assert!(b.cancel_transfer(id));
                assert!(matches!(recv(&mut socket), Message::Cancel { .. }));
            }
        }
        wait_for(
            &b,
            id,
            if test == "cancel" {
                Phase::Cancelled
            } else {
                Phase::Failed
            },
        );
        let final_files = b
            .download_dir()
            .read_dir()
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                !e.file_name()
                    .to_string_lossy()
                    .starts_with(".landrop-resume-")
                    && !e
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".landrop-partial-")
            })
            .count();
        if ["disconnect", "bad-offset", "incomplete"].contains(&test) {
            // A disconnected transfer leaves one durable checkpoint for the
            // future ResumeRequest path; no final user file is published.
            assert!(b.download_dir().read_dir().unwrap().count() >= 1, "{test}");
            assert!(
                b.download_dir().read_dir().unwrap().all(|e| {
                    let e = e.unwrap();
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".landrop-resume-")
                        || e.file_name()
                            .to_string_lossy()
                            .starts_with(".landrop-partial-")
                        || !test.eq("disconnect")
                }),
                "{test} left a final file"
            );
            let checkpoint = b.download_dir().join(format!(".landrop-resume-{id}.json"));
            assert_eq!(
                resume::ResumeCheckpoint::load(&checkpoint).unwrap().files[0].offset,
                3
            );
        } else {
            assert_eq!(final_files, 0, "{test}");
        }
    }
}

#[test]
fn disconnected_transfer_reconnects_and_skips_durable_chunks() {
    use landrop_protocol::{decode, encode, Message};
    use std::io::{Read, Write};
    fn recv(stream: &mut std::net::TcpStream) -> Message {
        let mut len = [0; 4];
        stream.read_exact(&mut len).unwrap();
        let mut body = vec![0; u32::from_be_bytes(len) as usize];
        stream.read_exact(&mut body).unwrap();
        decode(&body).unwrap()
    }
    fn send(stream: &mut std::net::TcpStream, msg: Message) {
        stream.write_all(&encode(&msg).unwrap()).unwrap();
    }

    let tmp = tempfile::tempdir().unwrap();
    let (a, b, remote) = pair(tmp.path());
    let pin = remote.pairing_code.clone();
    let id = Uuid::new_v4();
    let files = vec![FileEntry {
        relative_path: "resume.bin".into(),
        size: 10,
        modified_unix: 0,
        is_dir: false,
    }];
    let connect = |code: String| {
        let mut socket = std::net::TcpStream::connect(remote.address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        send(
            &mut socket,
            Message::Hello {
                device_id: a.device_id(),
                name: "resume-sender".into(),
                port: 0,
            },
        );
        assert!(matches!(recv(&mut socket), Message::Hello { .. }));
        send(&mut socket, Message::PairRequest { code });
        assert!(matches!(recv(&mut socket), Message::PairAccepted));
        send(
            &mut socket,
            Message::Offer {
                transfer_id: id,
                files: files.clone(),
            },
        );
        socket
    };

    let mut first = connect(pin);
    wait_for(&b, id, Phase::Pending);
    assert!(b.accept_transfer(id, true));
    assert!(matches!(recv(&mut first), Message::Accept { .. }));
    send(
        &mut first,
        Message::FileChunk {
            transfer_id: id,
            file_index: 0,
            offset: 3,
            data: b"abc".to_vec(),
            last: false,
        },
    );
    let started = std::time::Instant::now();
    while b.snapshot().transfers[0].completed != 3 {
        assert!(started.elapsed() < Duration::from_secs(2));
        thread::sleep(Duration::from_millis(2));
    }
    drop(first);
    wait_for(&b, id, Phase::Failed);

    let mut second = connect(String::new());
    assert!(matches!(recv(&mut second), Message::Accept { .. }));
    send(
        &mut second,
        Message::ResumeRequest {
            transfer_id: id,
            manifest_hash: resume::manifest_hash(&files),
        },
    );
    assert!(matches!(
        recv(&mut second),
        Message::ResumePlan { transfer_id, offsets }
            if transfer_id == id && offsets == vec![3]
    ));
    send(
        &mut second,
        Message::FileChunk {
            transfer_id: id,
            file_index: 0,
            offset: 10,
            data: b"defghij".to_vec(),
            last: true,
        },
    );
    send(&mut second, Message::TransferDone { transfer_id: id });
    assert!(
        matches!(recv(&mut second), Message::TransferDone { transfer_id } if transfer_id == id)
    );
    wait_for(&b, id, Phase::Completed);
    assert_eq!(
        fs::read(b.download_dir().join("resume.bin")).unwrap(),
        b"abcdefghij"
    );
}

#[test]
fn pin_is_consumed_once_without_broadcast_or_persistence() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, remote) = pair(tmp.path());
    let pin = remote.pairing_code.clone();
    assert_eq!(pin.len(), 6);
    let source = tmp.path().join("paper.txt");
    fs::write(&source, b"Test").unwrap();
    let id = a.send_paths(remote.clone(), vec![source.clone()]);
    wait_for(&b, id, Phase::Pending);
    assert_ne!(pin, b.pairing_code());
    assert_eq!(b.snapshot().pairing_code, b.pairing_code());
    assert!(b.accept_transfer(id, false));
    wait_for(&a, id, Phase::Rejected);
    let other =
        Core::new_with_download_dir("other", tmp.path().join("C"), tmp.path().join("CD")).unwrap();
    let id = other.send_paths(remote, vec![source]);
    assert!(wait_for(&other, id, Phase::Failed)
        .message
        .contains("配对失败"));
    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(tmp.path().join("B/peers.json")).unwrap()).unwrap();
    assert!(stored.get("pin").is_none());
    assert_eq!(stored["trusted"][0], a.device_id().to_string());
}

#[test]
fn receive_location_persists_and_updates_existing_browser_session() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("new location");
    fs::create_dir_all(&path).unwrap();
    {
        let (a, b, remote) = pair(tmp.path());
        let browser = b.browser_endpoint("Web");
        assert!(b.set_download_dir(PathBuf::from("relative")).is_err());
        b.set_download_dir(path.clone()).unwrap();
        assert_eq!(browser.download_dir(), path);
        let left = tmp.path().join("first");
        let right = tmp.path().join("second");
        fs::create_dir_all(left.join("folder")).unwrap();
        fs::create_dir_all(right.join("folder")).unwrap();
        fs::write(left.join("folder/same"), b"one").unwrap();
        fs::write(right.join("folder/same"), b"two").unwrap();
        let id = a.send_selection(remote, vec![left, right]);
        wait_for(&b, id, Phase::Pending);
        assert!(b.accept_transfer(id, true));
        wait_for(&a, id, Phase::Completed);
        assert_eq!(fs::read(path.join("first/folder/same")).unwrap(), b"one");
        assert_eq!(fs::read(path.join("second/folder/same")).unwrap(), b"two");
    }
    let (_, b, _) = pair(tmp.path());
    b.restore_download_dir().unwrap();
    assert_eq!(b.download_dir(), path);
}

#[test]
fn browser_offer_is_cancelled_without_receiving_a_body() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, host, _) = pair(tmp.path());
    let browser = host.browser_endpoint("手机");
    for reject in [true, false] {
        let (id, _tx) = browser
            .offer_upload(
                Some(&host),
                None,
                vec![FileEntry {
                    relative_path: "from-phone".into(),
                    size: 3,
                    is_dir: false,
                    modified_unix: 0,
                }],
                browser.inner.closed.child_token(),
            )
            .unwrap();
        wait_for(&host, id, Phase::Pending);
        assert_eq!(fs::read_dir(host.download_dir()).unwrap().count(), 0);
        assert!(!host.download_dir().join("from-phone").exists());
        if reject {
            assert!(host.accept_transfer(id, false));
        } else {
            assert!(browser.cancel_transfer(id));
        }
        let phase = if reject {
            Phase::Rejected
        } else {
            Phase::Cancelled
        };
        wait_for(&host, id, phase);
        wait_for(&browser, id, phase);
        assert_eq!(fs::read_dir(host.download_dir()).unwrap().count(), 0);
    }
}
