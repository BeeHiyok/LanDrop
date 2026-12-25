use super::*;
use qrcode::QrCode;

#[derive(Default)]
pub(super) struct Settings {
    pub endpoint: usize,
    qr: Option<(QrCode, Instant)>,
    reveal: bool,
    confirm: Option<Action>,
    pub(super) capacity: Option<capacity::Editor>,
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Stop,
    Rotate,
}

impl Settings {
    pub fn clear_private(&mut self) {
        self.qr = None;
        self.reveal = false;
        self.confirm = None;
        self.capacity = None;
    }
    pub fn issue(&mut self, web: &WebService) {
        let (link, ttl) = web.issue_link(self.endpoint);
        self.qr = QrCode::new(link.as_bytes())
            .ok()
            .map(|q| (q, Instant::now() + ttl));
    }
    pub fn issue_offline(&mut self, core: &Core) {
        self.qr = core
            .network_status()
            .selected
            .first()
            .and_then(|a| core.issue_native_link(a.ip, None).ok())
            .and_then(|link| QrCode::new(link.as_bytes()).ok())
            .map(|q| (q, Instant::now() + landrop_core::QR_TTL));
    }
    fn paint_qr(&mut self, ui: &mut Ui, r: Rect, web: Option<&WebService>, core: &Core) {
        let qr_center = r.center_top() + vec2(0., 102.);
        ui.painter().rect(r, 16., BG, Stroke::new(1_f32, BORDER));
        let active = self.qr.as_ref().filter(|(_, until)| {
            *until > Instant::now()
                && web.map_or_else(|| core.link_available(), WebService::link_available)
        });
        let desc = if let Some((qr, until)) = active {
            // Integer physical pixels, with a mandatory four-module quiet zone.
            let ppp = ui.ctx().pixels_per_point();
            let n = qr.width();
            let cell = (184. * ppp / (n + 8) as f32).floor().max(1.) / ppp;
            let width = n as f32 * cell;
            let origin = (qr_center.to_vec2() - Vec2::splat(width / 2.)) * ppp;
            let origin = pos2(origin.x.round() / ppp, origin.y.round() / ppp);
            ui.painter()
                .rect_filled(centered(qr_center, 186., 186.), 10., WHITE);
            for y in 0..n {
                let mut x = 0;
                while x < n {
                    if qr[(x, y)] == qrcode::Color::Light {
                        x += 1;
                        continue;
                    }
                    let start = x;
                    while x < n && qr[(x, y)] == qrcode::Color::Dark {
                        x += 1;
                    }
                    ui.painter().rect_filled(
                        area(
                            origin.x + start as f32 * cell,
                            origin.y + y as f32 * cell,
                            (x - start) as f32 * cell,
                            cell,
                        ),
                        0.,
                        INK,
                    );
                }
            }
            let seconds = until.saturating_duration_since(Instant::now()).as_secs() + 1;
            format!("仅一次有效 · {seconds} 秒后失效")
        } else {
            tile(
                ui.painter(),
                qr_center - vec2(0., 19.),
                Icon::Qr,
                MUTED,
                WHITE,
            );
            center_text(
                ui,
                strip(r, 0., 128., r.width()),
                "请刷新后重新扫码",
                13.,
                false,
                MUTED,
            );
            "二维码已使用或过期".to_string()
        };
        center_text(ui, strip(r, 0., 211., r.width()), &desc, 12.5, false, MUTED);
        if button(
            ui,
            centered(r.center_bottom() - vec2(0., 25.), 146., 33.),
            "refreshQr",
            "刷新二维码",
            Kind::Secondary,
            Some(Icon::Refresh),
        ) {
            if let Some(w) = web {
                self.issue(w);
            } else {
                self.issue_offline(core);
            }
        }
    }
}

impl App {
    pub(super) fn overlay(
        &mut self,
        ctx: &Context,
        dialog: Dialog,
        s: &Snapshot,
        targets: &[Target],
    ) {
        let (w, h) = match dialog {
            Dialog::Settings => (642., 486.),
            Dialog::Pair(_) => (452., 310.),
            Dialog::Manual | Dialog::Diagnostic | Dialog::Network => (664., 500.),
            Dialog::Incoming(_) => (490., 365.),
        };
        let screen = ctx.screen_rect();
        let r = centered(screen.center(), w, h);
        let dim = ctx.layer_painter(LayerId::new(Order::Middle, Id::new("shade")));
        dim.rect_filled(screen, 0., C::from_rgba_unmultiplied(22, 44, 84, 85));
        let mut dismiss = false;
        Area::new(Id::new("overlay"))
            .order(Order::Foreground)
            .fixed_pos(r.min)
            .movable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                let (_, box_rect) = ui.allocate_space(vec2(w, h));
                shadow(ui.painter(), box_rect, 22., 48);
                ui.painter().rect_filled(box_rect, 22., WHITE);
                let rect = box_rect.shrink(24.);
                match dialog {
                    Dialog::Settings => self.connection(ui, rect, s),
                    Dialog::Manual => self.manual_dialog(ui, rect),
                    Dialog::Network => self.network_dialog(ui, rect),
                    Dialog::Diagnostic => self.diagnostic_dialog(ui, rect, s),
                    Dialog::Pair(id) => {
                        if let Some(target) = targets.iter().find(|t| t.id == id) {
                            self.pair(ui, rect, target)
                        } else {
                            dismiss = true;
                        }
                    }
                    Dialog::Incoming(id) => {
                        if let Some(job) = s
                            .transfers
                            .iter()
                            .find(|t| t.transfer_id == id && t.phase == Phase::Pending)
                        {
                            self.offer(ui, rect, job);
                        } else {
                            dismiss = true;
                        }
                    }
                }
                if icon_button(
                    ui,
                    centered(rect.right_top() + vec2(-15., 15.), 33., 33.),
                    "closePanel",
                    "关闭",
                    Icon::Close,
                ) {
                    dismiss = true;
                }
            });
        if dismiss {
            self.close();
        }
    }
    fn pair(&mut self, ui: &mut Ui, r: Rect, t: &Target) {
        tile(
            ui.painter(),
            r.left_top() + vec2(20., 20.),
            Icon::Screen,
            BLUE,
            TINT,
        );
        label(
            ui,
            strip(r, 53., 19., r.width() - 97.),
            &format!("连接到 {}", t.name),
            if t.name.chars().count() > 14 {
                15.
            } else {
                19.
            },
            true,
            INK,
        );
        label(
            ui,
            strip(r, 0., 69., r.width()),
            "请输入对方「连接设置」中的六位配对码。",
            14.,
            false,
            MUTED,
        );
        let input = area(r.left(), r.top() + 96., r.width(), 51.);
        let enter = pin::cells(ui, input, "outgoing", &mut self.pin, &mut self.focus_pin);
        let ready = self.pin.len() == 6 && self.pair_job.is_none();
        if self.pair_job.is_some() {
            label(
                ui,
                strip(r, 0., 176., r.width()),
                "正在验证配对码…",
                13.,
                false,
                MUTED,
            );
        } else if !self.pair_error.is_empty() {
            label(
                ui,
                strip(r, 0., 176., r.width()),
                &self.pair_error,
                13.,
                true,
                RED,
            );
        } else {
            label(
                ui,
                strip(r, 0., 176., r.width()),
                "可粘贴六位数字 · Enter 确认 · Esc 关闭",
                12.5,
                false,
                MUTED,
            );
        }
        let confirm = button(
            ui,
            area(r.left(), r.bottom() - 44., r.width(), 44.),
            "pairNow",
            "确认并发送",
            if ready { Kind::Primary } else { Kind::Disabled },
            Some(Icon::Plane),
        );
        if ready && (confirm || enter) {
            self.send(t);
        }
    }
    fn offer(&mut self, ui: &mut Ui, r: Rect, t: &landrop_core::TransferView) {
        tile(
            ui.painter(),
            r.left_top() + vec2(20., 20.),
            Icon::Download,
            BLUE,
            TINT,
        );
        label(
            ui,
            strip(r, 54., 20., r.width() - 110.),
            "收到传输请求",
            21.,
            true,
            INK,
        );
        label(
            ui,
            strip(r, 0., 64., r.width()),
            &format!("来自 {}", t.peer),
            15.,
            true,
            INK,
        );
        label(
            ui,
            strip(r, 0., 88., r.width()),
            &desk::summary(t),
            14.,
            false,
            MUTED,
        );
        let list = area(r.left(), r.top() + 108., r.width(), 123.);
        ui.painter().rect_filled(list, 12., TINT);
        for (i, path) in t.preview.iter().enumerate() {
            let y = 17. + i as f32 * 22.;
            icon(
                ui.painter(),
                if i < t.files {
                    Icon::File
                } else {
                    Icon::Folder
                },
                list.left_top() + vec2(20., y),
                14.,
                BLUE,
            );
            label(
                ui,
                strip(list, 35., y, list.width() - 50.),
                path,
                13.,
                false,
                INK,
            );
        }
        let more = t.files + t.directories - t.preview.len();
        let hint = if more > 0 {
            format!("另有 {more} 项。只接收来自可信设备的文件。")
        } else {
            "接受后会保存到电脑的接收目录。".into()
        };
        label(ui, strip(r, 0., 249., r.width()), &hint, 13., false, MUTED);
        let id = t.transfer_id;
        if button(
            ui,
            area(r.left(), r.bottom() - 41., 103., 41.),
            ("reject", id),
            "拒绝",
            Kind::Warn,
            None,
        ) {
            self.decide(id, false);
        }
        if button(
            ui,
            area(r.left() + 116., r.bottom() - 41., r.width() - 116., 41.),
            ("accept", id),
            "在电脑接收",
            Kind::Primary,
            Some(Icon::Download),
        ) {
            self.decide(id, true);
        }
    }
    fn connection(&mut self, ui: &mut Ui, r: Rect, s: &Snapshot) {
        if let (Some(editor), Some(web)) = (&mut self.settings.capacity, &mut self.web) {
            match editor.show(ui, r, web) {
                capacity::Action::Stay => {}
                action => {
                    self.settings.capacity = None;
                    self.settings.issue(web);
                    if action == capacity::Action::Saved {
                        self.notify("已保存上限，新批次立即生效");
                    }
                }
            }
            return;
        }
        label(ui, strip(r, 0., 14., 110.), "连接设置", 22., true, INK);
        if let Some(web) = &self.web {
            if button(
                ui,
                area(r.left() + 116., r.top(), 112., 30.),
                "capacity",
                "传输上限",
                Kind::Secondary,
                Some(Icon::Sliders),
            ) {
                web.revoke_link();
                self.settings.clear_private();
                self.settings.capacity = Some(capacity::Editor::new(web.capacity()));
            }
        }
        label(
            ui,
            strip(r, 0., 48., r.width()),
            "LanDrop 扫码可直接配对，系统相机扫码打开网页。收到文件时仍需手动确认。",
            13.5,
            false,
            MUTED,
        );
        let pin = area(r.left(), r.bottom() - 86., r.width(), 54.);
        ui.painter().rect_filled(pin, 12., BG);
        label(ui, strip(pin, 16., 26., 118.), "本机配对码", 14., true, INK);
        label(
            ui,
            strip(pin, 129., 25., 99.),
            &s.pairing_code,
            20.,
            true,
            BLUE,
        );
        if icon_button(
            ui,
            centered(pin.left_center() + vec2(229., 0.), 30., 30.),
            "copyPin",
            "复制本机配对码",
            Icon::Copy,
        ) {
            ui.ctx().copy_text(s.pairing_code.clone());
            self.notify("配对码已复制");
        }
        if let Some(port) = s.port {
            let text = format!("TCP 端口  {port}");
            label_align(
                ui,
                strip(pin, 267., 26., pin.width() - 319.),
                &text,
                13.,
                false,
                MUTED,
                Align::Max,
            );
            if icon_button(
                ui,
                centered(pin.right_center() - vec2(25., 0.), 31., 31.),
                "copyPort",
                "复制 TCP 端口",
                Icon::Copy,
            ) {
                ui.ctx().copy_text(port.to_string());
                self.notify("端口已复制");
            }
        }
        label(
            ui,
            strip(r, 0., r.height() - 6., r.width()),
            "仅在可信局域网开启。连接未加密，获授权的浏览器可以控制局域网传输。",
            12.5,
            false,
            MUTED,
        );

        let Some(web) = self.web.as_ref() else {
            let title = if self.web_error.is_some() {
                "Web 未能启动"
            } else {
                "Web 已停止"
            };
            let qr = area(r.left(), r.top() + 73., 212., 265.);
            self.settings.paint_qr(ui, qr, None, &self.core);
            let note = area(r.left() + 234., r.top(), r.width() - 234., 330.);
            center_text(
                ui,
                strip(note, 0., 130., note.width()),
                title,
                18.,
                true,
                INK,
            );
            center_text(
                ui,
                strip(note, 0., 200., note.width()),
                "左侧二维码仅供 LanDrop APP 使用",
                13.,
                true,
                BLUE,
            );
            let reason = self
                .web_error
                .as_deref()
                .unwrap_or("电脑仍可发现其他 LanDrop 设备并直接收发文件。");
            center_text(
                ui,
                strip(note, 0., 165., note.width()),
                reason,
                13.,
                false,
                MUTED,
            );
            if button(
                ui,
                centered(note.center_top() + vec2(0., 246.), 180., 42.),
                "startWeb",
                "启动 Web 服务",
                Kind::Primary,
                Some(Icon::Wifi),
            ) {
                self.start_web();
                if let Some(w) = &self.web {
                    self.settings.issue(w);
                }
            }
            return;
        };
        let online = web.browsers().len();
        pill(
            ui,
            area(r.right() - 238., r.top(), 184., 28.),
            &format!("Web 已开启 · {online} 个浏览器在线"),
            GREEN,
            MINT,
        );
        let settings = &mut self.settings;
        let qr = area(r.left(), r.top() + 73., 212., 265.);
        settings.paint_qr(ui, qr, Some(web), &self.core);
        let controls = area(qr.right() + 21., qr.top(), r.width() - 233., qr.height());
        let w = controls.width();
        let x = controls.left();
        let y = controls.top();
        let mut notice = None;
        let url = web.urls()[settings.endpoint].clone();
        label(
            ui,
            strip(controls, 0., 15., 178.),
            "Web 地址",
            14.,
            true,
            INK,
        );
        if web.urls().len() > 1 {
            let swap = format!("切换地址  {}/{}", settings.endpoint + 1, web.urls().len());
            if button(
                ui,
                area(controls.right() - 127., y, 127., 29.),
                "switchNic",
                &swap,
                Kind::Subtle,
                Some(Icon::Refresh),
            ) {
                settings.endpoint = (settings.endpoint + 1) % web.urls().len();
                settings.issue(web);
            }
        }
        label(ui, strip(controls, 0., 51., w - 36.), &url, 15., true, BLUE);
        if icon_button(
            ui,
            centered(pos2(controls.right() - 15., y + 51.), 30., 30.),
            "copyAddress",
            "复制地址",
            Icon::Copy,
        ) {
            ui.ctx().copy_text(url.clone());
            notice = Some("Web 地址已复制");
        }
        label(
            ui,
            strip(controls, 0., 79., w),
            if url.contains("127.0.0.1:") {
                "此地址仅本机可用，手机需选择局域网地址。"
            } else {
                "如果手机无法访问，请核对 Wi-Fi 或切换地址。"
            },
            12.5,
            false,
            if url.contains("127.0.0.1:") {
                AMBER
            } else {
                MUTED
            },
        );
        label(
            ui,
            strip(controls, 0., 117., 145.),
            "Web 访问令牌",
            14.,
            true,
            INK,
        );
        if button(
            ui,
            area(controls.right() - 141., y + 103., 60., 29.),
            "revealToken",
            if settings.reveal { "隐藏" } else { "显示" },
            Kind::Subtle,
            None,
        ) {
            settings.reveal = !settings.reveal;
        }
        if button(
            ui,
            area(controls.right() - 74., y + 103., 74., 29.),
            "copyToken",
            "复制",
            Kind::Secondary,
            Some(Icon::Copy),
        ) {
            ui.ctx().copy_text(web.token().to_string());
            notice = Some("访问令牌已复制，请勿向陌生人分享");
        }
        let token = area(x, y + 140., w, 49.);
        ui.painter().rect_filled(token, 9., BG);
        if settings.reveal {
            for (i, part) in web.token().as_bytes().chunks(32).enumerate() {
                label(
                    ui,
                    strip(token, 10., 14. + i as f32 * 20., w - 17.),
                    std::str::from_utf8(part).unwrap_or_default(),
                    13.,
                    false,
                    INK,
                );
            }
        } else {
            label(
                ui,
                strip(token, 12., 24., w - 24.),
                "••••   ••••   ••••   ••••",
                16.,
                true,
                MUTED,
            );
        }
        let confirm = settings.confirm;
        let hint = if confirm.is_some() {
            "将断开所有浏览器并撤销待下载文件，确认操作？"
        } else {
            "重置或停止后，所有浏览器需重新连接。"
        };
        label(
            ui,
            strip(controls, 0., 208., w),
            hint,
            12.5,
            false,
            if confirm.is_some() { RED } else { MUTED },
        );
        let left = area(x, y + 229., (w - 12.) / 2., 36.);
        let right = left.translate(vec2(left.width() + 12., 0.));
        if let Some(action) = confirm {
            if button(ui, left, "cancelChange", "取消", Kind::Secondary, None) {
                settings.confirm = None;
            }
            if button(
                ui,
                right,
                "applyChange",
                if action == Action::Rotate {
                    "确认重置"
                } else {
                    "确认停止"
                },
                Kind::Warn,
                None,
            ) {
                settings.clear_private();
                if action == Action::Stop {
                    self.web = None;
                    settings.issue_offline(&self.core);
                    notice = Some("Web 已停止，局域网传输仍可用");
                } else if let Some(web) = &mut self.web {
                    web.rotate_token();
                    settings.issue(web);
                    notice = Some("已重置令牌并断开旧连接");
                }
            }
        } else {
            if button(
                ui,
                left,
                "rotate",
                "重新生成令牌",
                Kind::Secondary,
                Some(Icon::Refresh),
            ) {
                settings.confirm = Some(Action::Rotate);
            }
            if button(ui, right, "stopWeb", "停止 Web 服务", Kind::Warn, None) {
                settings.confirm = Some(Action::Stop);
            }
        }
        if let Some(text) = notice {
            self.notify(text);
        }
    }
}
