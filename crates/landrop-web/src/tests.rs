//! Live HTTP / UDP / TCP tests. No router mock, fake progress or shared disk paths.
use super::*;
use landrop_core::{DiscoveredDevice, Phase};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream, UdpSocket},
};

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

#[track_caller]
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(result) = f() {
            return result;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "timeout");
        thread::sleep(Duration::from_millis(5));
    }
}
fn done(core: &Core, id: Uuid, expected: Phase) {
    until(|| {
        core.snapshot()
            .transfers
            .into_iter()
            .find(|t| t.transfer_id == id)
            .and_then(|t| {
                if t.phase == expected {
                    return Some(());
                }
                assert!(!t.phase.finished(), "expected {expected:?}, got {t:?}");
                None
            })
    })
}

struct ResponseData {
    code: u16,
    headers: String,
    body: Vec<u8>,
}
impl ResponseData {
    fn status(self, expected: u16) -> Self {
        assert_eq!(
            self.code,
            expected,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
        self
    }
    fn json(self) -> Value {
        serde_json::from_slice(&self.status(200).body).unwrap()
    }
}

#[derive(Clone)]
struct Client {
    port: u16,
    cookie: String,
}
impl Client {
    fn new(web: &WebService) -> Self {
        Self {
            port: web.address().port(),
            cookie: String::new(),
        }
    }
    fn request(&self, method: &str, path: &str, extra: &str, body: &[u8]) -> ResponseData {
        let mut socket = TcpStream::connect((LOCAL, self.port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let headers=format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nCookie: {}\r\nContent-Length: {}\r\n{extra}\r\n",self.port,self.cookie,body.len());
        socket.write_all(headers.as_bytes()).unwrap();
        socket.write_all(body).unwrap();
        // A Content-Length reply ends at its declared length, not at TCP EOF.
        // In particular Windows may abort a connection during server teardown.
        let mut reader = BufReader::new(socket);
        let mut headers = String::new();
        loop {
            let len = reader
                .read_line(&mut headers)
                .unwrap_or_else(|e| panic!("{method} {path} headers: {e}"));
            assert_ne!(len, 0, "incomplete headers {method} {path}");
            if len == 2 {
                break;
            }
        }
        let code = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        let mut data = Vec::new();
        if method != "HEAD" {
            if let Some(n) = headers
                .lines()
                .find_map(|h| h.strip_prefix("content-length: "))
            {
                data.resize(n.parse().unwrap(), 0);
                reader
                    .read_exact(&mut data)
                    .unwrap_or_else(|e| panic!("{method} {path} body for {code}: {e}"));
            } else {
                reader.read_to_end(&mut data).unwrap();
            }
        }
        ResponseData {
            code,
            headers,
            body: data,
        }
    }
    fn get(&self, path: &str) -> ResponseData {
        self.request("GET", path, "", &[])
    }
    fn post(&self, path: &str, mime: &str, body: &[u8]) -> ResponseData {
        self.request(
            "POST",
            path,
            &format!(
                "Origin: http://127.0.0.1:{}\r\nContent-Type: {mime}\r\n",
                self.port
            ),
            body,
        )
    }
    fn action(&self, path: &str) -> ResponseData {
        self.post(path, "application/json", b"{}")
    }
    fn state(&self) -> Value {
        self.get("/api/state").json()
    }
    fn login(&mut self, token: &str) {
        let r = self
            .post(
                "/api/session",
                "application/json",
                format!("{{\"token\":\"{token}\"}}").as_bytes(),
            )
            .status(200);
        let cookie = r
            .headers
            .lines()
            .find_map(|s| s.strip_prefix("set-cookie: "))
            .unwrap();
        assert!(
            cookie.contains("HttpOnly")
                && cookie.contains("SameSite=Strict")
                && !cookie.contains(token)
        );
        self.cookie = cookie.split(';').next().unwrap().into();
    }
    fn sse(&self) -> TcpStream {
        let mut s = TcpStream::connect((LOCAL, self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(&mut s,"GET /api/events HTTP/1.1\r\nConnection: close\r\nHost: 127.0.0.1:{}\r\nCookie: {}\r\n\r\n",self.port,self.cookie).unwrap();
        let mut buf = Vec::new();
        while !String::from_utf8_lossy(&buf).contains("data: ") {
            let mut chunk = [0; 2048];
            let len = s.read(&mut chunk).unwrap();
            assert_ne!(len, 0);
            buf.extend_from_slice(&chunk[..len]);
        }
        assert!(String::from_utf8_lossy(&buf).contains("text/event-stream"));
        s
    }
}

struct Lab {
    web: WebService,
    client: Client,
    host: Arc<Core>,
    peer: Core,
    peer_address: SocketAddr,
    _tmp: tempfile::TempDir,
}
impl Lab {
    fn new(limits: files::Limits) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let host = Arc::new(
            Core::new_with_download_dir("主机", base.join("host"), base.join("in")).unwrap(),
        );
        let peer =
            Core::new_with_download_dir("测试电脑", base.join("peer"), base.join("out")).unwrap();
        let udp = host.start_isolated().unwrap();
        peer.start_on(LOCAL, 0);
        let port = until(|| peer.snapshot().port);
        until(|| host.snapshot().port);
        let snapshot = host.snapshot();
        assert!(
            snapshot.warning.is_none(),
            "UDP {udp}: {:?}",
            snapshot.warning
        );
        let socket = UdpSocket::bind((LOCAL, 0)).unwrap();
        socket
            .send_to(
                format!(
                    "LANDROP1|{}|测试电脑|{port}|{}",
                    peer.device_id(),
                    peer.pairing_code()
                )
                .as_bytes(),
                udp,
            )
            .unwrap();
        until(|| host.snapshot().devices.pop());
        let web = WebService::start_with(host.clone(), limits).unwrap();
        let mut client = Client::new(&web);
        client.login(web.token());
        Self {
            web,
            client,
            host,
            peer,
            peer_address: (LOCAL, port).into(),
            _tmp: tmp,
        }
    }
    fn send_to_browser(&self) -> Uuid {
        let path = self._tmp.path().join("source");
        fs::create_dir_all(path.join("相册")).unwrap();
        fs::write(path.join("相册/图片.txt"), "正确内容").unwrap();
        fs::write(path.join("empty.txt"), []).unwrap();
        let id = self.peer.send_paths(
            DiscoveredDevice {
                id: self.host.device_id(),
                name: "主机".into(),
                address: (LOCAL, self.host.snapshot().port.unwrap()).into(),
                pairing_code: self.host.pairing_code(),
            },
            vec![path],
        );
        done(&self.host, id, Phase::Pending);
        id
    }
    fn offer(&self, code: &str, items: &[(&str, &str, &[u8])]) -> ResponseData {
        self.offer_to(self.peer.device_id(), code, items)
    }
    fn offer_to(&self, target: Uuid, code: &str, items: &[(&str, &str, &[u8])]) -> ResponseData {
        let files: Vec<_> = items
            .iter()
            .map(|(path, name, bytes)| {
                serde_json::json!({
                    "path":if path.is_empty(){name}else{path},"name":name,"size":bytes.len()
                })
            })
            .collect();
        let json = serde_json::json!({"device_id":target,"pairing_code":code,"files":files});
        self.client.post(
            "/api/transfers/offer",
            "application/json",
            json.to_string().as_bytes(),
        )
    }
    fn accepted(&self, id: Uuid) {
        until(|| {
            self.client.state()["transfers"]
                .as_array()?
                .iter()
                .find(|j| j["transfer_id"] == id.to_string() && j["phase"] == "transferring")
                .map(|_| ())
        });
    }
    fn body(&self, client: &Client, id: Uuid, items: &[(&str, &str, &[u8])]) -> ResponseData {
        self.page_body(client, id, "", items)
    }
    fn page_body(
        &self,
        client: &Client,
        id: Uuid,
        extra: &str,
        items: &[(&str, &str, &[u8])],
    ) -> ResponseData {
        let mut body = Vec::new();
        let mut field = |name: &str, file: &str, value: &[u8]| {
            let file = if file.is_empty() {
                String::new()
            } else {
                format!("; filename=\"{file}\"")
            };
            write!(
                body,
                "--LDTest\r\nContent-Disposition: form-data; name=\"{name}\"{file}\r\n\r\n"
            )
            .unwrap();
            body.extend_from_slice(value);
            body.extend_from_slice(b"\r\n");
        };
        for (path, name, bytes) in items {
            field(
                "relative_path",
                "",
                if path.is_empty() {
                    name.as_bytes()
                } else {
                    path.as_bytes()
                },
            );
            field("files", name, bytes);
        }
        body.extend_from_slice(b"--LDTest--\r\n");
        client.post(
            "/api/transfers/upload",
            &format!("multipart/form-data; boundary=LDTest\r\nX-LanDrop-Upload: {id}{extra}"),
            &body,
        )
    }
    fn clean(&self) {
        until(|| (fs::read_dir(self.host.download_dir()).unwrap().count() == 0).then_some(()));
    }
}

#[test]
fn serves_real_ui_but_protects_all_api_routes_and_origins() {
    let l = Lab::new(files::Limits::default());
    let bare = Client::new(&l.web);
    let page = bare.get("/").status(200);
    assert!(String::from_utf8_lossy(&page.body).contains("LanDrop"));
    assert!(page.headers.contains("frame-ancestors 'none'"));
    assert!(!page.headers.contains("access-control-allow-origin"));
    for path in ["/api/state", "/api/events", "/api/download/bogus"] {
        bare.get(path).status(401);
    }
    bare.action("/api/transfers/upload").status(401);
    bare.action("/api/transfers/offer").status(401);
    bare.action("/api/incoming/bad/accept").status(401);
    bare.post("/api/session", "application/json", br#"{"token":"bad"}"#)
        .status(401);
    let info = l.client.state();
    assert_eq!(info["devices"][0]["address"], l.peer_address.to_string());
    assert!(info["devices"][0].get("pairing_code").is_none());
    assert!(!info.to_string().contains(l.web.token()));
    for origin in [
        "",
        "Origin: null\r\n",
        "Origin: https://example.invalid\r\n",
        "Origin: http://localhost:1\r\n",
    ] {
        l.client
            .request("POST", "/api/logout", origin, &[])
            .status(403);
    }
    l.client
        .request("GET", "/api/state", "Sec-Fetch-Site: cross-site\r\n", &[])
        .status(403);
    l.client
        .post("/api/session", "application/json", &vec![b' '; 4096])
        .status(413);
    l.client
        .action("/api/incoming/00000000-0000-0000-0000-000000000000/reject")
        .status(409);
    l.client.action("/api/logout").status(200);
    l.client.get("/api/state").status(401);
}

#[test]
fn rotate_and_stop_revoke_sessions_and_disconnect_live_sse() {
    let mut l = Lab::new(files::Limits::default());
    let old = l.web.token().to_owned();
    let mut sse = l.client.sse();
    l.web.rotate_token();
    assert_ne!(old, l.web.token());
    assert_eq!(l.web.sessions(), 0);
    l.client.get("/api/state").status(401);
    l.client
        .post(
            "/api/session",
            "application/json",
            format!("{{\"token\":\"{old}\"}}").as_bytes(),
        )
        .status(401);
    let mut end = Vec::new();
    sse.read_to_end(&mut end).unwrap();
    assert!(end.ends_with(b"0\r\n\r\n"));
    l.client.login(l.web.token());
    let _live = l.client.sse();
    let port = l.client.port;
    let token = l.web.token().to_owned();
    let start = Instant::now();
    l.web.stop();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(!l.web.is_running());
    assert!(TcpStream::connect_timeout(&(LOCAL, port).into(), Duration::from_millis(100)).is_err());
    l.web = WebService::start(l.host.clone()).unwrap();
    assert_ne!(token, l.web.token());
    let fresh = Client::new(&l.web);
    fresh
        .post(
            "/api/session",
            "application/json",
            format!("{{\"token\":\"{token}\"}}").as_bytes(),
        )
        .status(401);
    let id = l.send_to_browser();
    assert!(l.host.accept_transfer(id, true));
    done(&l.peer, id, Phase::Completed);
    let mut browser = fresh;
    browser.login(l.web.token());
    assert_eq!(browser.state()["downloads"].as_array().unwrap().len(), 0);
}

#[test]
fn multipart_rejects_invalid_paths_duplicates_and_limits_with_no_leaks() {
    let l = Lab::new(files::Limits {
        file: 8,
        total: 12,
        ..Default::default()
    });
    let c = &l.peer.pairing_code();
    for name in [
        "../evil",
        "folder/ok",
        r"..\bad",
        "AUX.txt",
        "x:stream",
        "ab.",
    ] {
        l.offer(c, &[("", name, b"1")]).status(400);
        l.clean();
    }
    l.offer(c, &[("../ok", "ok", b"1")]).status(400);
    l.offer(c, &[("", "x", b"1"), ("", "X", b"2")]).status(400);
    l.offer(c, &[("", "x", b"123456789")]).status(413);
    l.offer(c, &[("", "x", b"1234567"), ("", "y", b"7654321")])
        .status(413);
    l.offer("", &[("", "test", b"1")]).status(400);
    l.client
        .post(
            "/api/transfers/upload",
            "multipart/form-data; boundary=bad",
            b"--bad\r\n",
        )
        .status(400);
    l.clean();
    assert!(l.host.snapshot().transfers.is_empty());
}

#[test]
fn browser_upload_reaches_real_peer_without_prefix_then_cancel_and_reject() {
    let l = Lab::new(Default::default());
    let data = vec![123; 1024 * 1024 + 173];
    let payload = l
        .offer(
            &l.peer.pairing_code(),
            &[("照片/文件.txt", "文件.txt", &data), ("", "零字节", b"")],
        )
        .json();
    let id = Uuid::parse_str(payload["transfer_id"].as_str().unwrap()).unwrap();
    done(&l.peer, id, Phase::Pending);
    l.clean();
    assert!(l.peer.accept_transfer(id, true));
    l.accepted(id);
    l.body(
        &l.client,
        id,
        &[("照片/文件.txt", "文件.txt", &data), ("", "零字节", b"")],
    )
    .status(200);
    done(&l.host, id, Phase::Completed);
    assert_eq!(
        fs::read(l.peer.download_dir().join("照片/文件.txt")).unwrap(),
        data
    );
    assert!(l.peer.download_dir().join("零字节").is_file());
    l.clean();
    let payload = l.offer("", &[("", "later", b"abc")]).json();
    let id = Uuid::parse_str(payload["transfer_id"].as_str().unwrap()).unwrap();
    done(&l.peer, id, Phase::Pending);
    l.client
        .action(&format!("/api/transfers/{id}/cancel"))
        .status(200);
    done(&l.peer, id, Phase::Cancelled);
    l.clean();
    let id = l.send_to_browser();
    l.client
        .action(&format!("/api/incoming/{id}/reject"))
        .status(200);
    done(&l.peer, id, Phase::Rejected);
    l.client
        .action(&format!("/api/incoming/{id}/accept"))
        .status(409);
    l.clean();
}

#[test]
fn pending_browser_offers_do_not_consume_http_upload_slots() {
    let l = Lab::new(Default::default());
    let mut ids = Vec::new();
    for name in ["one.txt", "two.txt", "three.txt"] {
        let payload = l.offer(&l.peer.pairing_code(), &[("", name, b"x")]).json();
        let id = Uuid::parse_str(payload["transfer_id"].as_str().unwrap()).unwrap();
        done(&l.peer, id, Phase::Pending);
        ids.push(id);
    }
    assert!(
        !l.web.uploading(),
        "waiting for a human decision must not consume HTTP upload slots"
    );

    let first = ids[0];
    assert!(l.peer.accept_transfer(first, true));
    l.accepted(first);
    l.body(&l.client, first, &[("", "one.txt", b"x")])
        .status(200);
    done(&l.host, first, Phase::Completed);

    for id in ids.into_iter().skip(1) {
        assert!(l.peer.cancel_transfer(id));
        done(&l.host, id, Phase::Cancelled);
    }
    until(|| (!l.web.uploading()).then_some(()));
}

#[test]
fn admission_is_bounded_and_recovered_on_cancel_reject_and_logout() {
    let l = Lab::new(Default::default());
    let send = || l.offer_to(l.host.device_id(), "", &[("", "item", b"1")]);
    let slots = &l.web.state.offer_slots;
    let count = slots.available_permits();
    let mut ids = Vec::new();
    for _ in 0..count {
        let id = send().json()["transfer_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        done(&l.host, id, Phase::Pending);
        ids.push(id);
    }
    send().status(429);
    assert!(!l.web.uploading());
    assert!(l.host.accept_transfer(ids[0], false));
    assert!(l.host.cancel_transfer(ids[1]));
    until(|| (slots.available_permits() == 2).then_some(()));
    send().status(200);
    l.client.action("/api/logout").status(200);
    until(|| (slots.available_permits() == count).then_some(()));
    until(|| {
        l.host
            .snapshot()
            .transfers
            .iter()
            .all(|t| t.phase.finished())
            .then_some(())
    });
    l.clean();
}

#[test]
fn wrong_tab_early_and_oversize_requests_cannot_consume_a_grant() {
    let l = Lab::new(Default::default());
    let page = Uuid::new_v4();
    let json = serde_json::json!({"device_id":l.host.device_id(),"page_id":page,"files":[{"name":"a","path":"a","size":2}]});
    let id = l
        .client
        .post(
            "/api/transfers/offer",
            "application/json",
            json.to_string().as_bytes(),
        )
        .json()["transfer_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let header = format!("\r\nX-LanDrop-Page: {page}");
    let files = &[("", "a", b"ok".as_slice())];
    done(&l.host, id, Phase::Pending);
    l.page_body(&l.client, id, &header, files).status(409);
    assert!(!l.web.uploading());
    l.clean();
    assert!(l.host.accept_transfer(id, true));
    l.accepted(id);
    l.body(&l.client, id, files).status(409);
    l.page_body(
        &l.client,
        id,
        &format!("\r\nX-LanDrop-Page: {}", Uuid::new_v4()),
        files,
    )
    .status(409);
    // Send only the header. A response before the body proves the parser was not polled.
    let port = l.client.port;
    let mut tcp = TcpStream::connect((LOCAL, port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    write!(tcp,"POST /api/transfers/upload HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: {}\r\nX-LanDrop-Upload: {id}{header}\r\nContent-Length: 99999999\r\nConnection: close\r\n\r\n",l.client.cookie).unwrap();
    let mut status = String::new();
    BufReader::new(tcp).read_line(&mut status).unwrap();
    assert!(status.contains("413"), "{status}");
    l.page_body(&l.client, id, &header, files).status(200);
    l.page_body(&l.client, id, &header, files).status(409);
    done(&l.host, id, Phase::Completed);
    assert_eq!(fs::read(l.host.download_dir().join("a")).unwrap(), b"ok");
}

#[test]
fn mismatched_order_missing_empty_and_extra_fields_cannot_commit() {
    let l = Lab::new(Default::default());
    let a = ("", "a", b"payload".as_slice());
    let b = ("", "b", b"".as_slice());
    for invalid in [
        vec![a],
        vec![b, a],
        vec![a, a],
        vec![a, b, b],
        vec![a, ("", "b", b"extra".as_slice())],
    ] {
        let id = l.offer_to(l.host.device_id(), "", &[a, b]).json()["transfer_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        done(&l.host, id, Phase::Pending);
        assert!(l.host.accept_transfer(id, true));
        l.accepted(id);
        l.body(&l.client, id, &invalid).status(400);
        until(|| {
            l.host
                .transfer_phase(id)
                .filter(|p| p.finished() && *p != Phase::Completed)
        });
        assert!(!l.web.uploading());
        l.clean();
    }
}

#[test]
fn only_accepting_browser_can_download_once_including_empty_files() {
    let l = Lab::new(Default::default());
    let mut other = Client::new(&l.web);
    other.login(l.web.token());
    let id = l.send_to_browser();
    assert_eq!(l.client.state()["transfers"][0]["phase"], "pending");
    l.client
        .action(&format!("/api/incoming/{id}/accept"))
        .status(200);
    done(&l.peer, id, Phase::Completed);
    let list = until(|| {
        let v = l.client.state();
        (v["downloads"].as_array()?.len() == 3).then(|| v["downloads"].clone())
    });
    assert_eq!(other.state()["downloads"], serde_json::json!([]));
    let archive = list[0]["url"].as_str().unwrap();
    assert_eq!(list[0]["archive"], true);
    for d in list.as_array().unwrap().iter().skip(1) {
        let url = d["url"].as_str().unwrap();
        other.get(url).status(404);
        l.client.request("HEAD", url, "", &[]).status(405);
        let data = l.client.get(url).status(200);
        let state = l.client.state();
        let record = &state["transfers"][0];
        assert_eq!(record["download"], "file");
        assert_eq!(record["phase"], "completed");
        assert_eq!(record["completed"], d["size"]);
        assert!(other.state()["transfers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t.get("download").is_none()));
        if d["size"] == 0 {
            assert!(data.body.is_empty());
        } else {
            assert!(data.headers.contains("filename*=UTF-8''%"));
            assert_eq!(data.body, "正确内容".as_bytes());
        }
        l.client.get(url).status(404);
        l.client.get(archive).status(404);
    }
    assert_eq!(l.client.state()["downloads"], serde_json::json!([]));
    l.clean();
}

#[test]
fn expired_or_revoked_downloads_clear_temporary_directories() {
    let mut l = Lab::new(files::Limits {
        ttl: Duration::from_millis(400),
        ..Default::default()
    });
    for revoke in [false, true] {
        let id = l.send_to_browser();
        l.client
            .action(&format!("/api/incoming/{id}/accept"))
            .status(200);
        done(&l.peer, id, Phase::Completed);
        let url = until(|| {
            l.client.state()["downloads"][0]["url"]
                .as_str()
                .map(str::to_owned)
        });
        if revoke {
            l.web.rotate_token();
        }
        l.clean();
        l.client.get(&url).status(if revoke { 401 } else { 404 });
    }
}

#[test]
fn browser_and_its_host_exchange_in_both_directions_without_other_devices() {
    let l = Lab::new(Default::default());
    let mut other = Client::new(&l.web);
    other.login(l.web.token());
    assert!(l.web.browsers().is_empty());
    let _online = l.client.sse();
    let peer = l.web.browsers().pop().unwrap();
    let blob = vec![43; 2 * 1024 * 1024 + 29];
    let payload = l
        .offer_to(
            l.host.device_id(),
            "",
            &[("相册/相片.png", "相片.png", &blob), ("", "empty", b"")],
        )
        .json();
    let id = Uuid::parse_str(payload["transfer_id"].as_str().unwrap()).unwrap();
    done(&l.host, id, Phase::Pending);
    assert_eq!(l.client.state()["transfers"][0]["phase"], "waiting");
    assert_eq!(other.state()["transfers"], serde_json::json!([]));
    l.client
        .action(&format!("/api/incoming/{id}/accept"))
        .status(409);
    other
        .action(&format!("/api/transfers/{id}/cancel"))
        .status(409);
    let items: &[(&str, &str, &[u8])] = &[("相册/相片.png", "相片.png", &blob), ("", "empty", b"")];
    l.clean();
    l.body(&l.client, id, &[("", "x", b"1")]).status(409);
    l.clean();
    assert!(l.host.accept_transfer(id, true));
    l.accepted(id);
    l.body(&other, id, &[("", "x", b"1")]).status(409);
    l.body(&l.client, id, items).status(200);
    l.body(&l.client, id, &[("", "x", b"1")]).status(409);
    done(&l.host, id, Phase::Completed);
    until(|| (l.client.state()["transfers"][0]["phase"] == "completed").then_some(()));
    let path = l.host.download_dir().join("相册/相片.png");
    assert_eq!(fs::read(&path).unwrap(), blob);
    assert_eq!(
        fs::metadata(l.host.download_dir().join("empty"))
            .unwrap()
            .len(),
        0
    );
    let id = l.web.send_to_browser(peer.id, vec![path.clone()]).unwrap();
    until(|| {
        l.client.state()["transfers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["transfer_id"] == id.to_string() && t["phase"] == "pending")
            .then_some(())
    });
    assert!(!l.host.accept_transfer(id, true));
    other
        .action(&format!("/api/incoming/{id}/accept"))
        .status(409);
    l.client
        .action(&format!("/api/incoming/{id}/accept"))
        .status(200);
    done(&l.host, id, Phase::Completed);
    let url = until(|| {
        l.client.state()["downloads"][0]["url"]
            .as_str()
            .map(str::to_owned)
    });
    assert_eq!(l.client.get(&url).status(200).body, blob);
    assert!(
        path.exists(),
        "the original source file must not be consumed"
    );
    assert!(!l._tmp.path().join("host/peers.json").exists());
}

#[test]
fn logout_cancels_direct_offer_without_affecting_host_lan() {
    let l = Lab::new(Default::default());
    let online = l.client.sse();
    let peer = l.web.browsers().pop().unwrap();
    let path = l._tmp.path().join("archive.zip");
    fs::write(&path, b"test").unwrap();
    let id = l.web.send_to_browser(peer.id, vec![path]).unwrap();
    until(|| (l.client.state()["transfers"][0]["phase"] == "pending").then_some(()));
    l.client.action("/api/logout").status(200);
    drop(online);
    done(&l.host, id, Phase::Cancelled);
    assert!(l.web.browsers().is_empty());
    let id = l.send_to_browser();
    assert!(l.host.accept_transfer(id, true));
    done(&l.peer, id, Phase::Completed);
}

#[test]
fn preflight_and_body_have_the_same_64_bit_limits() {
    let limits = files::Limits::default();
    assert_eq!(limits.file, 256_u64 << 30);
    assert_eq!(limits.total, 1_u64 << 40);
    assert_eq!(limits.files, 10_000);
    assert!(limits.validate(10_000, limits.file, limits.total).is_ok());
    for (count, max, total) in [
        (10_001, 1, 10_001),
        (2, limits.file + 1, limits.file + 1),
        (5, limits.file, limits.total + 1),
    ] {
        assert_eq!(
            limits.validate(count, max, total).unwrap_err().0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
    let l = Lab::new(files::Limits {
        file: 7,
        total: 12,
        files: 2,
        ..limits
    });
    let url = "/api/transfers/check";
    let mime = "application/json";
    let payload = br#"{"files":2,"total":12,"largest":7}"#;
    Client::new(&l.web).post(url, mime, payload).status(401);
    l.client.post(url, mime, payload).status(200);
    assert_eq!(
        l.client.state()["limits"],
        serde_json::json!({"files":2,"file":7,"total":12})
    );
    l.client
        .post(url, mime, br#"{"files":3,"total":10,"largest":6}"#)
        .status(413);
    l.client
        .post(url, mime, br#"{"files":2,"total":10,"largest":8}"#)
        .status(413);
    l.client
        .post(url, mime, br#"{"files":2,"total":13,"largest":7}"#)
        .status(413);
    l.client
        .post(url, mime, br#"{"files":0,"total":0,"largest":0}"#)
        .status(400);
    l.offer_to(
        l.host.device_id(),
        "",
        &[("", "a", b""), ("", "b", b""), ("", "c", b"")],
    )
    .status(413);
    l.offer_to(l.host.device_id(), "", &[("", "a", b"12345678")])
        .status(413);
    l.offer_to(
        l.host.device_id(),
        "",
        &[("", "a", b"1234567"), ("", "b", b"123456")],
    )
    .status(413);
    l.clean();
    let id = l.send_to_browser();
    l.client
        .action(&format!("/api/incoming/{id}/accept"))
        .status(413);
    // A refused browser acceptance does not consume the native decision.
    assert!(l.host.accept_transfer(id, true));
    done(&l.host, id, Phase::Completed);
}

#[test]
fn download_as_zip_consumes_single_links_and_keeps_folder_names() {
    let l = Lab::new(Default::default());
    let id = l.send_to_browser();
    l.client
        .action(&format!("/api/incoming/{id}/accept"))
        .status(200);
    done(&l.host, id, Phase::Completed);
    let list = until(|| {
        let state = l.client.state();
        (state["downloads"].as_array()?.len() == 3).then(|| state["downloads"].clone())
    });
    let link = list[0]["url"].as_str().unwrap();
    let response = l.client.get(link).status(200);
    assert!(response.headers.contains("application/zip"));
    let mut bytes = &response.body[..];
    let mut zip_body = Vec::new();
    if response.headers.contains("transfer-encoding: chunked") {
        loop {
            let pos = bytes.windows(2).position(|s| s == b"\r\n").unwrap();
            let len =
                usize::from_str_radix(std::str::from_utf8(&bytes[..pos]).unwrap(), 16).unwrap();
            if len == 0 {
                break;
            }
            zip_body.extend_from_slice(&bytes[pos + 2..pos + len + 2]);
            bytes = &bytes[pos + len + 4..];
        }
    } else {
        zip_body.extend_from_slice(bytes);
    }
    let state = l.client.state();
    let delivery = &state["transfers"][0];
    assert_eq!(delivery["download"], "zip");
    assert_eq!(delivery["phase"], "completed");
    assert_eq!(delivery["total"], zip_body.len());
    assert_eq!(delivery["completed"], zip_body.len());
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_body)).unwrap();
    assert!(zip.by_name("相册/").unwrap().is_dir());
    assert_eq!(zip.by_name("empty.txt").unwrap().size(), 0);
    let mut text = String::new();
    zip.by_name("相册/图片.txt")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "正确内容");
    for item in list.as_array().unwrap() {
        l.client.get(item["url"].as_str().unwrap()).status(404);
    }
    l.clean();
}

#[test]
fn new_limits_reach_the_same_session_and_the_streaming_parser() {
    if Capacity::from_environment() {
        return;
    }
    let mut l = Lab::new(Default::default());
    let old = snapshot_limits(&l);
    let host = l.host.device_id();
    let online = l.client.sse();
    let browser = l.web.browsers()[0].id;
    assert!(l
        .web
        .set_capacity(Capacity {
            file_gib: 2,
            batch_gib: 1,
            files: 1
        })
        .is_err());
    assert_eq!(snapshot_limits(&l), old);
    l.web
        .set_capacity(Capacity {
            file_gib: 700,
            batch_gib: 2048,
            files: 1,
        })
        .unwrap();
    assert_eq!(
        snapshot_limits(&l),
        serde_json::json!({"files":1,"file":700u64<<30,"total":2048u64<<30})
    );
    assert_eq!(l.web.browsers()[0].id, browser);
    l.offer_to(host, "", &[("", "a", b""), ("", "b", b"")])
        .status(413);
    l.clean();
    l.web
        .set_capacity(Capacity {
            files: 16384,
            ..Capacity::default()
        })
        .unwrap();
    let res = l
        .offer_to(host, "", &[("", "a", b""), ("", "b", b"")])
        .json();
    let id = Uuid::parse_str(res["transfer_id"].as_str().unwrap()).unwrap();
    done(&l.host, id, Phase::Pending);
    assert!(l.host.accept_transfer(id, false));
    done(&l.host, id, Phase::Rejected);
    l.clean();
    drop(online);
    fn snapshot_limits(l: &Lab) -> Value {
        l.client.state()["limits"].clone()
    }
}

#[test]
fn partial_upload_is_visible_only_to_its_session_and_revocation_cleans_it() {
    let mut l = Lab::new(Default::default());
    let mut other = Client::new(&l.web);
    other.login(l.web.token());
    let payload = l
        .offer_to(
            l.host.device_id(),
            "",
            &[
                ("", "small.txt", b"ok"),
                ("", "large.bin", &vec![0; 4194304]),
            ],
        )
        .json();
    let key = Uuid::parse_str(payload["transfer_id"].as_str().unwrap()).unwrap();
    done(&l.host, key, Phase::Pending);
    assert!(l.host.accept_transfer(key, true));
    l.accepted(key);
    let port = l.client.port;
    let mut s = TcpStream::connect((LOCAL, port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    write!(&mut s,"POST /api/transfers/upload HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: {}\r\nX-LanDrop-Upload: {key}\r\nContent-Type: multipart/form-data; boundary=part\r\nContent-Length: 4194304\r\nConnection: close\r\n\r\n",l.client.cookie).unwrap();
    write!(&mut s,"--part\r\nContent-Disposition: form-data; name=\"relative_path\"\r\n\r\nsmall.txt\r\n--part\r\nContent-Disposition: form-data; name=\"files\"; filename=\"small.txt\"\r\n\r\nok\r\n--part\r\nContent-Disposition: form-data; name=\"relative_path\"\r\n\r\nlarge.bin\r\n--part\r\nContent-Disposition: form-data; name=\"files\"; filename=\"large.bin\"\r\n\r\n").unwrap();
    s.write_all(&[0u8; 16384]).unwrap();
    let current = until(|| {
        let v = l.client.state()["uploads"][0].clone();
        (v["index"] == 2).then_some(v)
    });
    assert_eq!(current["id"], key.to_string());
    assert_eq!(current["current_file"], "large.bin");
    assert!(l.web.uploading());
    assert_eq!(other.state()["uploads"], serde_json::json!([]));
    l.web.rotate_token();
    until(|| {
        l.host
            .snapshot()
            .transfers
            .iter()
            .any(|j| j.transfer_id == key && j.phase.finished())
            .then_some(())
    });
    l.clean();
    until(|| (!l.web.uploading()).then_some(()));
    drop(s);
}

#[test]
fn http_delivery_is_separate_private_and_cancellable_from_both_sides() {
    let l = Lab::new(Default::default());
    let _sse = l.client.sse();
    let peer = l.web.browsers().pop().unwrap();
    let mut other = Client::new(&l.web);
    other.login(l.web.token());
    let path = l._tmp.path().join("source.bin");
    let size = 24 * 1024 * 1024;
    fs::File::create(&path).unwrap().set_len(size).unwrap();
    for mode in ["desktop", "browser", "disconnect"] {
        let mut inputs = vec![path.clone()];
        if mode == "browser" {
            let empty = l._tmp.path().join("also.txt");
            fs::write(&empty, []).unwrap();
            inputs.push(empty);
        }
        let prepared = l.web.send_to_browser(peer.id, inputs).unwrap();
        until(|| {
            l.client.state()["transfers"]
                .as_array()?
                .iter()
                .any(|t| t["transfer_id"] == prepared.to_string() && t["phase"] == "pending")
                .then_some(())
        });
        l.client
            .action(&format!("/api/incoming/{prepared}/accept"))
            .status(200);
        done(&l.host, prepared, Phase::Completed);
        let url = until(|| {
            l.client.state()["downloads"][0]["url"]
                .as_str()
                .map(str::to_owned)
        });
        assert!(l
            .host
            .snapshot()
            .transfers
            .iter()
            .all(|t| t.download.is_none() || t.phase.finished()));
        let mut sock = TcpStream::connect((LOCAL, l.client.port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            &mut sock,
            "GET {url} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nCookie: {}\r\n\r\n",
            l.client.port, l.client.cookie
        )
        .unwrap();
        let mut first = [0u8; 8192];
        sock.read_exact(&mut first).unwrap();
        assert!(first.starts_with(b"HTTP/1.1 200"));
        let active = until(|| {
            l.host
                .snapshot()
                .transfers
                .into_iter()
                .find(|t| t.download.is_some() && t.phase == Phase::Transferring)
        });
        let id = active.transfer_id;
        assert_ne!(id, prepared);
        assert_eq!(active.total, size);
        assert_eq!(
            l.client.state()["transfers"][0]["transfer_id"],
            id.to_string()
        );
        assert!(other.state()["transfers"].as_array().unwrap().is_empty());
        let cancel = format!("/api/transfers/{id}/cancel");
        other.action(&cancel).status(409);
        if mode == "browser" {
            l.client.action(&cancel).status(200);
        }
        if mode == "desktop" {
            assert!(l.host.cancel_transfer(id));
        }
        if mode != "disconnect" {
            let mut bytes = 0;
            while let Ok(n) = sock.read(&mut first) {
                if n == 0 {
                    break;
                }
                bytes += n as u64;
            }
            assert!(bytes < size, "cancel did not interrupt response");
        }
        drop(sock);
        let phase = if mode == "disconnect" {
            Phase::Failed
        } else {
            Phase::Cancelled
        };
        done(&l.host, id, phase);
        let job = until(|| {
            l.client.state()["transfers"]
                .as_array()?
                .iter()
                .find(|t| {
                    t["transfer_id"] == id.to_string() && t["phase"] == serde_json::json!(phase)
                })
                .cloned()
        });
        assert!(job["completed"].as_u64().unwrap() < size);
        assert!(fs::metadata(&path).unwrap().len() == size);
        l.client.get(&url).status(404);
        l.clean();
    }
}

#[test]
fn rejected_or_mismatched_batches_never_publish() {
    let l = Lab::new(Default::default());
    for wrong in [
        None,
        Some(("", "wrong", b"one".as_slice())),
        Some(("", "ok", b"on")),
        Some(("", "ok", b"oner")),
    ] {
        let res = l
            .offer_to(l.host.device_id(), "", &[("", "ok", b"one")])
            .json();
        let id = Uuid::parse_str(res["transfer_id"].as_str().unwrap()).unwrap();
        done(&l.host, id, Phase::Pending);
        assert_eq!(fs::read_dir(l.host.download_dir()).unwrap().count(), 0);
        assert!(l.host.accept_transfer(id, wrong.is_some()));
        if let Some(item) = wrong {
            l.accepted(id);
            l.body(&l.client, id, &[item]).status(400);
            until(|| {
                l.host
                    .snapshot()
                    .transfers
                    .iter()
                    .any(|t| {
                        t.transfer_id == id && t.phase.finished() && t.phase != Phase::Completed
                    })
                    .then_some(())
            });
        } else {
            done(&l.host, id, Phase::Rejected);
        }
        l.body(&l.client, id, &[("", "ok", b"one")]).status(409);
        until(|| (!l.web.uploading()).then_some(()));
        l.clean();
    }
}
