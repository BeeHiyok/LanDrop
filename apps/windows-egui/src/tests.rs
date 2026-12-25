use super::*;

#[test]
fn size_uses_binary_units() {
    assert_eq!(desk::bytes(0), "0 B");
    assert_eq!(desk::bytes(1536), "1.5 KiB");
    assert_eq!(desk::bytes(1 << 30), "1.0 GiB");
}

use landrop_core::DiscoveredDevice;
use std::{
    fs,
    net::{Ipv4Addr, UdpSocket},
    thread,
};
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

#[track_caller]
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "status timeout");
        thread::sleep(Duration::from_millis(4));
    }
}
fn phase(c: &Core, id: Uuid, expected: Phase) {
    until(|| {
        c.snapshot()
            .transfers
            .into_iter()
            .find(|j| j.transfer_id == id)
            .and_then(|job| {
                if job.phase == expected {
                    return Some(());
                }
                assert!(!job.phase.finished(), "unexpected: {job:?}");
                None
            })
    })
}

struct UiTest {
    app: App,
    ctx: Context,
    size: Vec2,
    tick: f64,
    discovery: u16,
    _dir: tempfile::TempDir,
}
impl UiTest {
    fn new(width: f32, height: f32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let host = Arc::new(
            Core::new_with_download_dir("测试机", root.join("desk"), root.join("downloads"))
                .unwrap(),
        );
        let discovery = host.start_isolated().unwrap().port();
        until(|| host.snapshot().port);
        let app = App::with_core(host);
        let ctx = Context::default();
        configure(&ctx);
        let mut h = Self {
            ctx,
            app,
            size: vec2(width, height),
            tick: 0.,
            discovery,
            _dir: dir,
        };
        h.idle();
        h
    }
    fn idle(&mut self) {
        self.frame(RawInput::default());
    }
    fn frame(&mut self, mut input: RawInput) {
        self.tick += 0.12;
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, self.size));
        input.time = Some(self.tick);
        let frame = self.ctx.run(input, |ctx| self.app.render(ctx));
        assert!(!frame.shapes.is_empty());
    }
    fn click(&mut self, name: &str) {
        let key = Id::new(("test-action", name));
        self.ctx.data_mut(|d| d.remove::<Rect>(key));
        self.idle();
        self.idle();
        let pos = self
            .ctx
            .data_mut(|d| d.get_temp::<Rect>(key))
            .unwrap_or_else(|| panic!("no enabled {name} control"))
            .center();
        assert!(
            Rect::from_min_size(Pos2::ZERO, self.size).contains(pos),
            "{name}: {pos:?}"
        );
        for pressed in [true, false] {
            self.frame(RawInput {
                events: vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            });
        }
        self.idle();
    }
    fn peer(&self) -> (Core, DiscoveredDevice) {
        let root = self._dir.path();
        let peer = Core::new_with_download_dir("书房电脑", root.join("peer"), root.join("receive"))
            .unwrap();
        peer.start_on(LOCAL, 0);
        let port = until(|| peer.snapshot().port);
        let msg = format!("LANDROP1|{}|书房电脑|{port}|", peer.device_id());
        UdpSocket::bind((LOCAL, 0))
            .unwrap()
            .send_to(msg.as_bytes(), (LOCAL, self.discovery))
            .unwrap();
        until(|| self.app.core.snapshot().devices.pop());
        let addr = DiscoveredDevice {
            id: self.app.core.device_id(),
            name: "测试机".into(),
            address: (LOCAL, self.app.core.snapshot().port.unwrap()).into(),
            pairing_code: self.app.core.pairing_code(),
        };
        (peer, addr)
    }
}

#[test]
fn settings_and_web_lifecycle_on_small_window() {
    let mut h = UiTest::new(740., 536.);
    let old = h.app.web.as_ref().unwrap().token().to_owned();
    let port = h.app.core.snapshot().port;
    h.click("连接设置");
    assert_eq!(h.app.dialog, Some(Dialog::Settings));
    assert!(h.app.web.as_ref().unwrap().link_available());
    h.click("重新生成令牌");
    h.click("确认重置");
    assert_ne!(old, h.app.web.as_ref().unwrap().token());
    h.click("停止 Web 服务");
    h.click("确认停止");
    assert!(h.app.web.is_none());
    assert_eq!(h.app.core.snapshot().port, port);
    h.click("启动 Web 服务");
    assert!(h.app.web.as_ref().unwrap().is_running());
    h.click("关闭");
    assert!(!h.app.web.as_ref().unwrap().link_available());
    assert!(h.app.dialog.is_none());
}

#[test]
fn drop_pair_wrong_code_retry_and_cancel_from_native_widgets() {
    let mut h = UiTest::new(1040., 736.);
    let (peer, _) = h.peer();
    let path = h._dir.path().join("清单.txt");
    fs::write(&path, b"contents").unwrap();
    h.frame(RawInput {
        dropped_files: vec![DroppedFile {
            path: Some(path.clone()),
            ..Default::default()
        }],
        ..Default::default()
    });
    until(|| {
        h.idle();
        (h.app.basket.items.len() == 1).then_some(())
    });
    h.click("书房电脑");
    assert_eq!(h.app.selected, Some(peer.device_id()));
    h.click("发送到 书房电脑");
    assert_eq!(h.app.dialog, Some(Dialog::Pair(peer.device_id())));
    h.frame(RawInput {
        events: vec![Event::Text("abc".into())],
        ..Default::default()
    });
    assert_eq!(h.app.pin, "");
    let bad = if peer.pairing_code() == "111111" {
        "222222"
    } else {
        "111111"
    };
    h.frame(RawInput {
        events: vec![Event::Text(bad.into())],
        ..Default::default()
    });
    assert_eq!(h.app.pin.len(), 6, "typed six digits");
    h.click("确认并发送");
    let id = h.app.core.snapshot().transfers[0].transfer_id;
    phase(&h.app.core, id, Phase::Failed);
    h.idle();
    assert_eq!(h.app.basket.items.len(), 1);
    assert_eq!(h.app.dialog, Some(Dialog::Pair(peer.device_id())));
    assert!(h.app.pair_error.contains("配对失败"));
    assert!(h.app.pin.is_empty());
    h.frame(RawInput {
        events: vec![Event::Text(peer.pairing_code())],
        ..Default::default()
    });
    assert_eq!(h.app.pin.len(), 6, "typed retry");
    h.click("确认并发送");
    let id = h.app.core.snapshot().transfers[0].transfer_id;
    phase(&peer, id, Phase::Pending);
    h.click("取消");
    phase(&peer, id, Phase::Cancelled);
    phase(&h.app.core, id, Phase::Cancelled);
    h.click("发送到 书房电脑");
    assert!(h.app.dialog.is_none());
    let id = h.app.core.snapshot().transfers[0].transfer_id;
    phase(&peer, id, Phase::Pending);
    assert!(peer.accept_transfer(id, true));
    phase(&h.app.core, id, Phase::Completed);
    h.idle();
    assert!(h.app.basket.items.is_empty());
    assert_eq!(
        fs::read(peer.download_dir().join("清单.txt")).unwrap(),
        b"contents"
    );
}

#[test]
fn two_concurrent_offers_have_independent_decisions() {
    let mut h = UiTest::new(850., 620.);
    let (peer, remote) = h.peer();
    let a = h._dir.path().join("第一份.txt");
    let b = h._dir.path().join("第二份.txt");
    fs::write(&a, "第一份").unwrap();
    fs::write(&b, "第二份").unwrap();
    let first = peer.send_paths(remote.clone(), vec![a]);
    phase(&h.app.core, first, Phase::Pending);
    let second = peer.send_paths(remote, vec![b]);
    phase(&h.app.core, second, Phase::Pending);
    h.idle();
    assert_eq!(h.app.dialog, Some(Dialog::Incoming(first)));
    h.click("拒绝");
    phase(&peer, first, Phase::Rejected);
    h.idle();
    assert_eq!(h.app.dialog, Some(Dialog::Incoming(second)));
    h.click("在电脑接收");
    phase(&peer, second, Phase::Completed);
    let folder = h.app.core.download_dir();
    assert!(!folder.join("第一份.txt").exists());
    assert_eq!(
        fs::read_to_string(folder.join("第二份.txt")).unwrap(),
        "第二份"
    );
}

#[test]
fn edit_browser_capacity_persists_without_replacing_web_or_invalidating_session() {
    if landrop_web::Capacity::from_environment() {
        return;
    }
    let mut h = UiTest::new(740., 536.);
    let token = h.app.web.as_ref().unwrap().token().to_string();
    h.click("连接设置");
    h.click("传输上限");
    h.app.settings.capacity.as_mut().unwrap().fields =
        ["1024".into(), "512".into(), "12000".into()];
    h.click("保存上限");
    assert!(h.app.settings.capacity.is_some());
    assert_eq!(
        h.app.web.as_ref().unwrap().capacity(),
        landrop_web::Capacity::default()
    );
    h.app.settings.capacity.as_mut().unwrap().fields[1] = "4096".into();
    h.click("保存上限");
    assert!(h.app.settings.capacity.is_none());
    assert_eq!(h.app.web.as_ref().unwrap().token(), token);
    h.click("停止 Web 服务");
    h.click("确认停止");
    h.click("启动 Web 服务");
    assert_eq!(
        h.app.web.as_ref().unwrap().capacity(),
        landrop_web::Capacity {
            file_gib: 1024,
            batch_gib: 4096,
            files: 12000
        }
    );
    h.click("传输上限");
    h.click("恢复默认");
    h.click("保存上限");
    assert_eq!(
        h.app.web.as_ref().unwrap().capacity(),
        landrop_web::Capacity::default()
    );
}
