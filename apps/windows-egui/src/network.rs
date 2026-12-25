//! Local-only editor. Port previews never take over a listener. Preparation
//! of a new Web service precedes the native transaction; failure drops the
//! candidate and leaves the old server, transfers and saved policy intact.
use super::*;
use anyhow::{ensure, Context as _, Result};
use landrop_core::{DeviceView, NetworkConfig, NetworkStatus};
use std::{fs, net::TcpListener};

pub(super) struct Panel {
    scan: Instant,
    epoch: u64,
    tcp: String,
    http: String,
    udp: String,
    adapter: String,
    mdns: bool,
    ip: String,
    port: String,
    pub pin: String,
    feedback: Option<(String, bool)>,
    connecting: Option<mpsc::Receiver<Result<DeviceView, String>>>,
    export: Option<mpsc::Receiver<Result<bool, String>>>,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            scan: Instant::now(),
            epoch: 0,
            tcp: String::new(),
            http: String::new(),
            udp: String::new(),
            adapter: String::new(),
            mdns: true,
            ip: String::new(),
            port: String::new(),
            pin: String::new(),
            feedback: None,
            connecting: None,
            export: None,
        }
    }
}
fn port_text(port: u16) -> String {
    if port == 0 {
        String::new()
    } else {
        port.to_string()
    }
}
fn valid_port(value: &str, optional: bool) -> Result<u16> {
    let value = value.trim();
    if optional && value.is_empty() {
        return Ok(0);
    }
    ensure!(
        value.bytes().all(|b| b.is_ascii_digit()),
        "端口只能输入数字"
    );
    value
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
        .context("请输入 1–65535 之间的端口")
}
fn entry(ui: &mut Ui, r: Rect, id: &str, text: &mut String, placeholder: &str, max: usize) {
    ui.put(
        r,
        TextEdit::singleline(text)
            .id_salt(id)
            .font(font(15., false))
            .char_limit(max)
            .hint_text(placeholder)
            .desired_width(r.width())
            .margin(vec2(9., 7.)),
    );
}
fn note(ui: &mut Ui, r: Rect, text: &str, ok: bool) {
    let fg = if ok { GREEN } else { RED };
    ui.painter()
        .rect_filled(r, 9., if ok { MINT } else { ROSE });
    label(ui, r.shrink2(vec2(10., 0.)), text, 12.5, true, fg);
}
impl Panel {
    pub fn scanning(&self) -> bool {
        self.scan.elapsed() < Duration::from_secs(5)
    }
    fn load(&mut self, c: &NetworkConfig) {
        self.tcp = port_text(c.tcp);
        self.http = port_text(c.http);
        self.udp = port_text(c.udp);
        self.adapter = c.adapter.clone();
        self.mdns = c.mdns;
        self.feedback = None;
    }
    fn config(&self) -> Result<NetworkConfig> {
        let cfg = NetworkConfig {
            tcp: valid_port(&self.tcp, true)?,
            http: valid_port(&self.http, true)?,
            udp: valid_port(&self.udp, false)?,
            adapter: self.adapter.clone(),
            mdns: self.mdns,
        };
        cfg.validate()?;
        Ok(cfg)
    }
    fn report(&mut self, result: Result<()>, success: &str) {
        self.feedback = Some(match result {
            Ok(()) => (success.into(), true),
            Err(e) => (e.to_string(), false),
        });
    }
    fn draw_feedback(&self, ui: &mut Ui, r: Rect) {
        if let Some((text, ok)) = &self.feedback {
            note(
                ui,
                area(r.left(), r.bottom() - 86., r.width(), 34.),
                text,
                *ok,
            )
        }
    }
}
impl App {
    pub(super) fn open_network(&mut self, dialog: Dialog) {
        self.close();
        self.net.load(&self.core.network_config());
        self.dialog = Some(dialog);
    }
    pub(super) fn rescan(&mut self) {
        self.net.scan = Instant::now();
        self.core.refresh_discovery();
        self.notify("已重新发送发现请求");
    }
    pub(super) fn discovery_hint(&self) -> &'static str {
        let n = self.core.network_status();
        if !n.udp_error.is_empty() {
            "自动发现受限，请扫码或手动连接"
        } else if n.selected.is_empty() {
            "未检测到可用的局域网网卡"
        } else if self.net.scanning() {
            "正在发现局域网设备"
        } else {
            "后台仍在查找 · 可手动连接"
        }
    }
    pub(super) fn network_tick(&mut self) {
        let n = self.core.network_status();
        if n.generation != self.net.epoch {
            let first = self.net.epoch == 0;
            self.net.epoch = n.generation;
            if !first {
                self.settings.endpoint = 0;
                if let Some(web) = &mut self.web {
                    web.refresh_network();
                }
                if self.dialog == Some(Dialog::Settings) && self.settings.capacity.is_none() {
                    self.show_settings();
                }
            }
        }
        if let Some(result) = self.net.connecting.as_ref().and_then(|q| q.try_recv().ok()) {
            self.net.connecting = None;
            match result {
                Ok(d) => {
                    self.selected = Some(d.id);
                    if self.dialog == Some(Dialog::Manual) {
                        self.close();
                    }
                    self.notify(if d.paired {
                        format!("已配对 · {}", d.name)
                    } else {
                        format!("已连接 {}，发送时请配对", d.name)
                    });
                }
                Err(e) => {
                    self.notify(&e);
                    self.net.feedback = Some((e, false));
                }
            }
        }
        if let Some(result) = self.net.export.as_ref().and_then(|q| q.try_recv().ok()) {
            self.net.export = None;
            match result {
                Ok(true) => self.notify("诊断记录已保存"),
                Ok(false) => {}
                Err(e) => self.notify(e),
            }
        }
    }

    fn configure_network(&mut self, cfg: NetworkConfig, commit: bool) -> Result<()> {
        cfg.validate()?;
        let current = self.core.network_config();
        let old_http = self.web.as_ref().map(|w| w.address().port());
        let need_http = old_http
            .is_some_and(|port| cfg.http != port && (cfg.http != 0 || current.http != 0))
            || (self.web.is_none() && self.web_error.is_some());
        if commit && cfg != current {
            ensure!(
                self.core.network_status().active == 0
                    && !self.web.as_ref().is_some_and(WebService::uploading),
                "正在传输或等待确认，请在结束后再修改。原服务未变。"
            );
        }
        self.core.check_network(&cfg)?;
        if cfg.http != 0 && Some(cfg.http) != old_http {
            TcpListener::bind(("0.0.0.0", cfg.http)).map_err(|e| {
                anyhow::anyhow!(landrop_core::bind_error("网页服务 HTTP", cfg.http, &e))
            })?;
        }
        if !commit {
            return Ok(());
        }
        let next = if need_http {
            Some(WebService::start_on(self.core.clone(), &cfg)?)
        } else {
            None
        };
        self.core.apply_network(cfg)?;
        if let Some(web) = next {
            self.web = Some(web);
            self.web_error = None;
            self.settings = Default::default();
        }
        self.network_tick();
        Ok(())
    }
    fn apply_form(&mut self, commit: bool) {
        let result = self
            .net
            .config()
            .and_then(|cfg| self.configure_network(cfg, commit));
        if let Err(e) = &result {
            self.core
                .record_service(format!("{}失败：{e}", if commit { "应用" } else { "检测" }));
        }
        self.net.report(
            result,
            if commit {
                "已保存并应用。二维码、地址和广播使用当前设置。"
            } else {
                "端口检测通过。保存时将再次验证并实际绑定。"
            },
        );
    }
    pub(super) fn network_dialog(&mut self, ui: &mut Ui, r: Rect) {
        let n = self.core.network_status();
        label(ui, strip(r, 0., 15., 220.), "网络与端口", 22., true, INK);
        if button(
            ui,
            area(r.right() - 170., r.top(), 114., 30.),
            "toDiag",
            "网络诊断",
            Kind::Secondary,
            Some(Icon::Wifi),
        ) {
            self.open_network(Dialog::Diagnostic);
            return;
        }
        let x = r.left();
        let y = r.top();
        label(ui, strip(r, 0., 60., 145.), "网络适配器", 14., true, INK);
        let name = if self.net.adapter.is_empty() {
            "自动选择 · 所有有效局域网".to_string()
        } else {
            self.net.adapter.clone()
        };
        if button(
            ui,
            area(x + 154., y + 43., r.width() - 154., 34.),
            "changeAdapter",
            &format!("{name}   ›"),
            Kind::Subtle,
            Some(Icon::Refresh),
        ) {
            let mut choices = vec![String::new()];
            for nic in &n.interfaces {
                if !choices.contains(&nic.name) {
                    choices.push(nic.name.clone());
                }
            }
            let idx = choices
                .iter()
                .position(|s| s == &self.net.adapter)
                .unwrap_or(choices.len() - 1);
            self.net.adapter = choices[(idx + 1) % choices.len()].clone();
            self.net.feedback = None;
        }
        let cfg = NetworkConfig {
            adapter: self.net.adapter.clone(),
            ..n.config.clone()
        };
        let addresses = cfg
            .chosen(&n.interfaces)
            .iter()
            .map(|a| format!("{}  {}", a.name, a.ip))
            .collect::<Vec<_>>()
            .join("   /   ");
        label(
            ui,
            strip(r, 154., 95., r.width() - 154.),
            if addresses.is_empty() {
                "当前网卡未连接"
            } else {
                &addresses
            },
            13.,
            false,
            MUTED,
        );
        ui.painter()
            .hline(r.x_range(), y + 116., Stroke::new(1_f32, BORDER));
        let actual = self.web.as_ref().map(|w| w.address().port());
        for (i, (title, key, text, active)) in [
            (
                "文件传输 TCP",
                "tcp",
                &mut self.net.tcp,
                n.tcp.map(|a| a.port()),
            ),
            ("网页服务 HTTP", "http", &mut self.net.http, actual),
            (
                "设备发现 UDP",
                "udp",
                &mut self.net.udp,
                n.udp.map(|a| a.port()),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let dy = 149. + i as f32 * 52.;
            label(ui, strip(r, 0., dy, 151.), title, 14., true, INK);
            let prior = text.clone();
            entry(
                ui,
                area(x + 154., y + dy - 17., 155., 34.),
                key,
                text,
                if i == 2 { "39001" } else { "自动分配" },
                5,
            );
            if i < 2 {
                if button(
                    ui,
                    area(x + 320., y + dy - 16., 88., 32.),
                    (key, "mode"),
                    if text.is_empty() {
                        "自定义"
                    } else {
                        "改为自动"
                    },
                    Kind::Secondary,
                    None,
                ) {
                    *text = if text.is_empty() {
                        active.map(|p| p.to_string()).unwrap_or_else(|| {
                            if i == 0 {
                                "39002".into()
                            } else {
                                "39003".into()
                            }
                        })
                    } else {
                        String::new()
                    };
                }
            } else if button(
                ui,
                area(x + 320., y + dy - 16., 88., 32.),
                "stdUdp",
                "默认端口",
                Kind::Subtle,
                None,
            ) {
                *text = landrop_core::DISCOVERY_PORT.to_string();
            }
            if *text != prior {
                self.net.feedback = None
            }
            let (label, fg, bg) = if let Some(p) = active {
                (format!("监听中 · {p}"), GREEN, MINT)
            } else {
                ("未监听".into(), AMBER, WHEAT)
            };
            pill(
                ui,
                area(x + 431., y + dy - 14., r.width() - 431., 28.),
                &label,
                fg,
                bg,
            );
        }
        if button(
            ui,
            area(x, y + 287., 138., 30.),
            "mdns",
            if self.net.mdns {
                "mDNS · 已开启"
            } else {
                "mDNS · 已关闭"
            },
            Kind::Subtle,
            None,
        ) {
            self.net.mdns = !self.net.mdns;
            self.net.feedback = None;
        }
        label(
            ui,
            strip(r, 154., 302., r.width() - 154.),
            "两端的 UDP 发现端口应一致。TCP 和 HTTP 留空即为自动。",
            13.,
            false,
            MUTED,
        );
        label(
            ui,
            strip(r, 0., 339., r.width()),
            "建议使用 1024–65535。更换 HTTP 端口后浏览器需重新扫码。",
            13.,
            false,
            MUTED,
        );
        self.net.draw_feedback(ui, r);
        if button(
            ui,
            area(x, r.bottom() - 40., 120., 40.),
            "defaults",
            "恢复默认",
            Kind::Subtle,
            None,
        ) {
            self.net.load(&NetworkConfig::default());
        }
        if button(
            ui,
            area(r.right() - 292., r.bottom() - 40., 128., 40.),
            "probe",
            "检测端口",
            Kind::Secondary,
            None,
        ) {
            self.apply_form(false);
        }
        if button(
            ui,
            area(r.right() - 150., r.bottom() - 40., 150., 40.),
            "applyNet",
            "保存并应用",
            Kind::Primary,
            Some(Icon::Check),
        ) {
            self.apply_form(true);
        }
    }

    fn dial(&mut self, ctx: &eframe::egui::Context, peer: Option<Uuid>) {
        if self.net.connecting.is_some() {
            return;
        }
        let addr = format!("{}:{}", self.net.ip.trim(), self.net.port.trim());
        let pin = std::mem::take(&mut self.net.pin);
        let (tx, rx) = mpsc::channel();
        self.net.connecting = Some(rx);
        let core = self.core.clone();
        let wake = ctx.clone();
        self.net.feedback = None;
        std::thread::spawn(move || {
            let result = if let Some(id) = peer {
                core.reconnect(id)
            } else {
                core.connect_ip(&addr, &pin)
            };
            let _ = tx.send(result.map_err(|e| e.to_string()));
            wake.request_repaint();
        });
    }

    pub(super) fn manual_dialog(&mut self, ui: &mut Ui, r: Rect) {
        label(ui, strip(r, 0., 15., 290.), "手动连接", 22., true, INK);
        label(
            ui,
            strip(r, 0., 49., r.width()),
            "输入对方在「网络与端口」中显示的 IPv4 和文件传输端口，不是 Web 端口。",
            13.5,
            false,
            MUTED,
        );
        let x = r.left();
        let y = r.top();
        for (offset, w, title) in [
            (0., 247., "对方 IP 地址"),
            (262., 130., "TCP 端口"),
            (408., 208., "配对码（选填）"),
        ] {
            label(ui, strip(r, offset, 91., w), title, 14., true, INK);
        }
        entry(
            ui,
            area(x, y + 111., 247., 36.),
            "ip",
            &mut self.net.ip,
            "例如 192.168.1.23",
            15,
        );
        entry(
            ui,
            area(x + 262., y + 111., 130., 36.),
            "peerTCP",
            &mut self.net.port,
            "1–65535",
            5,
        );
        entry(
            ui,
            area(x + 408., y + 111., 208., 36.),
            "optionalPin",
            &mut self.net.pin,
            "留空时发送前再配对",
            6,
        );
        self.net.pin.retain(|c| c.is_ascii_digit());
        ui.painter()
            .hline(r.x_range(), y + 172., Stroke::new(1_f32, BORDER));
        label(
            ui,
            strip(r, 0., 200., r.width()),
            "历史设备",
            16.,
            true,
            INK,
        );
        let history = self.core.network_status().history;
        if history.is_empty() {
            label(
                ui,
                strip(r, 0., 243., r.width()),
                "已配对的设备会显示在这里。",
                13.,
                false,
                MUTED,
            );
        }
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(area(x, y + 218., r.width(), 134.))
                .layout(Layout::top_down(Align::Min)),
        );
        child.shrink_clip_rect(area(x, y + 218., r.width(), 134.));
        let current = self.core.snapshot();
        ScrollArea::vertical()
            .id_salt("history")
            .max_height(134.)
            .show(&mut child, |ui| {
                for h in &history {
                    let online = current.devices.iter().any(|d| d.id == h.id);
                    let (_, row) = ui.allocate_space(vec2(r.width() - 14., 55.));
                    ui.painter().rect_filled(row, 10., BG);
                    label(
                        ui,
                        strip(row, 13., 16., row.width() - 145.),
                        &h.name,
                        14.,
                        true,
                        INK,
                    );
                    label(
                        ui,
                        strip(row, 13., 37., row.width() - 145.),
                        &format!(
                            "{}  ·  {}",
                            h.address,
                            if online { "在线" } else { "当前离线" }
                        ),
                        12.5,
                        false,
                        MUTED,
                    );
                    if button(
                        ui,
                        centered(row.right_center() - vec2(66., 0.), 106., 32.),
                        h.id,
                        "重新连接",
                        Kind::Secondary,
                        None,
                    ) {
                        self.dial(ui.ctx(), Some(h.id));
                    }
                }
            });
        self.net.draw_feedback(ui, r);
        label(
            ui,
            strip(r, 0., r.height() - 20., 360.),
            "连接不代表同意接收；每一批文件都将单独询问。",
            13.,
            false,
            MUTED,
        );
        let busy = self.net.connecting.is_some();
        if button(
            ui,
            area(r.right() - 190., r.bottom() - 41., 190., 41.),
            "dial",
            if busy {
                "正在连接…"
            } else {
                "连接设备"
            },
            if busy { Kind::Disabled } else { Kind::Primary },
            Some(Icon::Wifi),
        ) || ui.input(|i| i.key_pressed(Key::Enter))
        {
            self.dial(ui.ctx(), None)
        }
    }
    fn diagnostics(&self, n: &NetworkStatus, s: &Snapshot) -> String {
        let web = self
            .web
            .as_ref()
            .map(|w| format!("监听 {} · {} 个会话", w.address(), w.sessions()))
            .or_else(|| self.web_error.clone())
            .unwrap_or_else(|| "已停止".into());
        format!("HTTP 网页：{web}\n{}", n.diagnostic(s.devices.len()))
    }
    pub(super) fn diagnostic_dialog(&mut self, ui: &mut Ui, r: Rect, s: &Snapshot) {
        let n = self.core.network_status();
        let text = self.diagnostics(&n, s);
        label(ui, strip(r, 0., 15., 260.), "网络诊断", 22., true, INK);
        label(
            ui,
            strip(r, 0., 49., r.width()),
            "下列记录只包含本机网络状态，不包含授权信息或文件内容。",
            13.,
            false,
            MUTED,
        );
        let panel = area(r.left(), r.top() + 74., r.width(), 281.);
        ui.painter().rect_filled(panel, 14., BG);
        let main = panel.shrink(13.);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(main)
                .layout(Layout::top_down(Align::Min)),
        );
        child.shrink_clip_rect(main);
        ScrollArea::vertical()
            .id_salt("diagText")
            .max_height(main.height())
            .show(&mut child, |ui| {
                for line in text.lines() {
                    let color = if ["失败", "占用", "未监听", "异常", "限制"]
                        .iter()
                        .any(|t| line.contains(t))
                    {
                        RED
                    } else {
                        INK
                    };
                    ui.add(
                        Label::new(RichText::new(line).font(font(13.5, false)).color(color)).wrap(),
                    );
                    ui.add_space(1.);
                }
            });
        self.net.draw_feedback(ui, r);
        let b = |i: f32| {
            area(
                r.left() + (r.width() + 12.) * i / 4.,
                r.bottom() - 40.,
                (r.width() - 36.) / 4.,
                40.,
            )
        };
        if button(
            ui,
            b(0.),
            "redetect",
            "重新检测",
            Kind::Secondary,
            Some(Icon::Refresh),
        ) {
            self.core.refresh_discovery();
            let res = self.configure_network(n.config, true);
            self.net.report(res, "已重新检测服务并发送发现请求。");
        }
        if button(ui, b(1.), "copyDiag", "复制诊断信息", Kind::Subtle, None) {
            ui.ctx().copy_text(text.clone());
            self.notify("已复制诊断信息");
        }
        if button(
            ui,
            b(2.),
            "saveDiag",
            "导出日志",
            Kind::Subtle,
            Some(Icon::Download),
        ) && self.net.export.is_none()
        {
            let (tx, rx) = mpsc::channel();
            self.net.export = Some(rx);
            std::thread::spawn(move || {
                let result = if let Some(path) = rfd::FileDialog::new()
                    .set_file_name("LanDrop-diagnostics.txt")
                    .save_file()
                {
                    fs::write(path, text)
                        .map(|_| true)
                        .map_err(|e| e.to_string())
                } else {
                    Ok(false)
                };
                let _ = tx.send(result);
            });
        }
        if button(ui, b(3.), "tune", "网络与端口", Kind::Primary, None) {
            self.open_network(Dialog::Network);
        }
    }
}
