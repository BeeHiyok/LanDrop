use super::*;
use landrop_core::{Direction, TransferView};

pub(super) fn bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut val = n as f64;
    let mut unit = "B";
    for u in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if val < 1024. {
            break;
        }
        val /= 1024.;
        unit = u;
    }
    format!("{val:.1} {unit}")
}
fn eta(seconds: Option<u64>) -> String {
    match seconds {
        None => "估算中".into(),
        Some(0) => "正在完成".into(),
        Some(s) if s < 60 => format!("剩余 {s} 秒"),
        Some(s) if s < 3600 => format!("剩余 {} 分 {} 秒", s / 60, s % 60),
        Some(s) => format!("剩余 {} 时 {} 分", s / 3600, s / 60 % 60),
    }
}
pub(super) fn summary(t: &TransferView) -> String {
    let mut items = format!("{} 个文件", t.files);
    if t.directories > 0 {
        items.push_str(&format!("、{} 个文件夹", t.directories));
    }
    format!("{} · {}", items, bytes(t.total))
}

fn rows(
    ui: &mut Ui,
    key: &str,
    r: Rect,
    h: f32,
    count: usize,
    mut draw: impl FnMut(&mut Ui, usize, Rect),
) {
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(key)
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
    );
    child.shrink_clip_rect(r);
    child.spacing_mut().item_spacing = Vec2::ZERO;
    ScrollArea::vertical()
        .id_salt(key)
        .max_height(r.height())
        .auto_shrink([false, false])
        .show_rows(&mut child, h, count, |ui, range| {
            for i in range {
                let (_, row) = ui.allocate_space(vec2((ui.available_width() - 3.).max(1.), h));
                draw(ui, i, row);
            }
        });
}

impl App {
    pub(super) fn desktop(&mut self, ui: &mut Ui, s: &Snapshot, targets: &[Target]) {
        let bounds = ui.max_rect();
        let compact = bounds.width() < 860. || bounds.height() < 660.;
        let margin = if compact { 18. } else { 32. };
        let width = (bounds.width() - 2. * margin).min(1080.);
        let left = bounds.center().x - width / 2.;
        let head = if compact { 55. } else { 63. };
        let top = area(left, bounds.top(), width, head);
        self.header(ui, top, s);
        ui.allocate_space(vec2(1., head));
        let banner = if compact { 84. } else { 102. };
        let height =
            (bounds.height() - head - banner - 218.).clamp(if compact { 290. } else { 328. }, 401.);
        let gap = if compact { 14. } else { 20. };
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt("main")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let y = ui.cursor().top();
                let top = area(left, y, width, banner);
                self.intro(ui, top, targets, compact);
                let mut y = top.bottom();
                let warning = s.warning.as_ref().or(self.web_error.as_ref());
                if let Some(text) = warning {
                    let alert = area(left, y, width, 35.);
                    ui.painter().rect_filled(alert, 9., WHEAT);
                    label(
                        ui,
                        strip(alert, 13., 17., alert.width() - 130.),
                        text,
                        13.,
                        true,
                        AMBER,
                    );
                    if button(
                        ui,
                        centered(alert.right_center() - vec2(57., 0.), 96., 28.),
                        "reason",
                        "查看原因",
                        Kind::Secondary,
                        None,
                    ) {
                        self.open_network(Dialog::Diagnostic);
                    }
                    y += 47.;
                }
                let w = (width - gap) * 0.52;
                let send = area(left, y, w, height);
                let devices = area(left + w + gap, y, width - w - gap, height);
                self.files(ui, send);
                self.devices(ui, devices, targets);
                y = send.bottom() + gap;
                let h = self.activity(ui, s, area(left, y, width, 0.));
                let footer = area(left, y + h, width, 48.);
                center_text(
                    ui,
                    footer,
                    "仅在可信局域网内使用   ·   明文传输，不经过云端",
                    12.,
                    false,
                    MUTED,
                );
                ui.allocate_space(vec2(1., footer.bottom() - top.top()));
            });
    }
    fn header(&mut self, ui: &mut Ui, r: Rect, s: &Snapshot) {
        let bar = area(0., r.top(), ui.max_rect().right(), r.height());
        let p = ui.painter();
        p.rect_filled(bar, 0., WHITE);
        p.hline(bar.x_range(), bar.bottom(), Stroke::new(1_f32, BORDER));
        let c = r.left_center() + vec2(18., 0.);
        let logo = centered(c, 36., 36.);
        shadow(p, logo, 11., 24);
        p.rect_filled(logo, 11., BLUE);
        icon(p, Icon::Plane, c, 23., WHITE);
        label(
            ui,
            strip(r, 47., r.height() / 2., 180.),
            "LanDrop",
            22.,
            true,
            INK,
        );
        let (status, fg, bg) = if s.port.is_none() || s.warning.is_some() {
            ("连接受限", AMBER, WHEAT)
        } else if s.transfers.iter().any(|j| j.phase == Phase::Transferring) {
            ("正在传输", BLUE, TINT)
        } else {
            ("局域网就绪", GREEN, MINT)
        };
        if button(
            ui,
            centered(r.right_center() - vec2(316., 0.), 122., 35.),
            "net",
            "网络与端口",
            Kind::Subtle,
            Some(Icon::Wifi),
        ) {
            self.open_network(Dialog::Network);
        }
        if button(
            ui,
            centered(r.right_center() - vec2(440., 0.), 105., 35.),
            "diag",
            "网络诊断",
            Kind::Subtle,
            None,
        ) {
            self.open_network(Dialog::Diagnostic);
        }
        let tag = centered(r.right_center() - vec2(182., 0.), 112., 32.);
        ui.painter().rect_filled(tag, 18., bg);
        ui.painter()
            .circle_filled(tag.left_center() + vec2(16., 0.), 4., fg);
        center_text(
            ui,
            Rect {
                min: tag.min + vec2(14., 0.),
                ..tag
            },
            status,
            13.,
            true,
            fg,
        );
        if button(
            ui,
            centered(r.right_center() - vec2(54., 0.), 108., 36.),
            "settings",
            "连接设置",
            Kind::Subtle,
            Some(Icon::Sliders),
        ) {
            self.show_settings();
        }
    }
    fn intro(&mut self, ui: &mut Ui, r: Rect, targets: &[Target], compact: bool) {
        let mid = r.height() / 2.;
        let w = if compact { 286. } else { 317. };
        label(
            ui,
            strip(r, 0., mid - 13., r.width() - w - 8.),
            "把文件送到身边的设备",
            if compact { 24. } else { 28. },
            true,
            INK,
        );
        label(
            ui,
            strip(r, 0., mid + 19., r.width() - w - 8.),
            "选择文件和接收设备，或用手机扫码连接。",
            13.5,
            false,
            MUTED,
        );
        let card = centered(r.right_center() - vec2(w / 2., 0.), w, 60.);
        let online = targets.iter().filter(|t| t.browser).count();
        let (state, address) = match &self.web {
            Some(web) => (
                if online == 0 {
                    "Web 已开启  ·  扫码连接".into()
                } else {
                    format!("Web 已开启  ·  {online} 个浏览器在线")
                },
                web.urls()[self.settings.endpoint].clone(),
            ),
            None => (
                "Web 已停止  ·  APP 直连".into(),
                "点击出示本机二维码".into(),
            ),
        };
        let button_rect = area(card.left(), card.top(), w - 40., card.height());
        let open = hit(ui, button_rect, "qrPanel", "扫码连接", true);
        ui.painter().rect(
            card,
            15.,
            WHITE,
            Stroke::new(1_f32, if open.hovered() { BLUE } else { BORDER }),
        );
        tile(
            ui.painter(),
            card.left_center() + vec2(30., 0.),
            Icon::Qr,
            BLUE,
            TINT,
        );
        label(
            ui,
            strip(card, 61., 19., w - 105.),
            &state,
            12.5,
            false,
            MUTED,
        );
        label(
            ui,
            strip(card, 61., 40., w - 100.),
            &address,
            13.,
            true,
            INK,
        );
        if self.web.is_some() {
            if icon_button(
                ui,
                centered(card.right_center() - vec2(22., 0.), 31., 33.),
                "copyURL",
                "复制 Web 地址",
                Icon::Copy,
            ) {
                ui.ctx().copy_text(address);
                self.notify("Web 地址已复制");
            }
        } else {
            icon(
                ui.painter(),
                Icon::Arrow,
                card.right_center() - vec2(20., 0.),
                16.,
                MUTED,
            );
        }
        if open.clicked() {
            self.show_settings();
        }
    }

    fn files(&mut self, ui: &mut Ui, r: Rect) {
        panel(ui.painter(), r);
        let content = r.shrink(19.);
        label(
            ui,
            strip(content, 0., 13., 180.),
            "发送内容",
            18.,
            true,
            INK,
        );
        let count = self.basket.items.len();
        let loading = self.basket.picking.is_some();
        let sub = if loading {
            "正在读取选择…".to_owned()
        } else if count == 0 {
            "还没有选择文件".into()
        } else {
            let sizes: Option<u64> = self.basket.items.iter().map(|it| it.size).sum();
            match sizes {
                Some(n) => format!("{count} 个文件 · {}", bytes(n)),
                None => format!("已选 {count} 项，发送时统计文件夹大小"),
            }
        };
        label(
            ui,
            strip(content, 0., 39., content.width()),
            &sub,
            13.5,
            false,
            MUTED,
        );
        if count > 0
            && icon_button(
                ui,
                centered(content.right_top() + vec2(-17., 15.), 34., 30.),
                "clear",
                "清空选择",
                Icon::Close,
            )
        {
            self.basket.items.clear();
            self.basket.edit();
            return;
        }
        let zone = Rect::from_min_max(content.min + vec2(0., 59.), content.max);
        let hovering = ui.input(|i| !i.raw.hovered_files.is_empty()) && ui.is_enabled();
        let p = ui.painter();
        p.rect_filled(
            zone,
            14.,
            if hovering {
                C::from_rgb(223, 237, 255)
            } else {
                C::from_rgb(246, 249, 255)
            },
        );
        let edge = if hovering {
            BLUE
        } else {
            C::from_rgb(171, 200, 255)
        };
        let mut dots = Vec::new();
        for (i, v) in [
            zone.left_top() + vec2(14., 14.),
            zone.right_top() + vec2(-14., 14.),
            zone.right_bottom() - vec2(14., 14.),
            zone.left_bottom() + vec2(14., -14.),
        ]
        .iter()
        .enumerate()
        {
            for j in 0..=12 {
                let a = std::f32::consts::FRAC_PI_2 * (2. + i as f32 + j as f32 / 12.);
                dots.push(*v + Vec2::angled(a) * 14.);
            }
        }
        dots.push(dots[0]);
        p.extend(Shape::dashed_line(
            &dots,
            Stroke::new(if hovering { 2. } else { 1_f32 }, edge),
            5.,
            4.,
        ));
        let center = zone.center();
        let by = zone.bottom() - 38.;
        if count == 0 || hovering {
            let space = zone.height() - 62.;
            let cy = zone.top() + space * 0.42;
            folder_art(
                ui.painter(),
                pos2(center.x, cy),
                (space / 164.).clamp(0.65, 1.15),
            );
            center_text(
                ui,
                centered(
                    pos2(center.x, zone.top() + space * 0.81),
                    zone.width() - 10.,
                    24.,
                ),
                if hovering {
                    "松开鼠标以添加"
                } else {
                    "将文件或文件夹拖放到这里"
                },
                15.,
                true,
                INK,
            );
        } else {
            let list = area(
                zone.left() + 10.,
                zone.top() + 10.,
                zone.width() - 20.,
                zone.height() - 78.,
            );
            let mut remove = None;
            rows(ui, "files", list, 39., count, |ui, i, row| {
                let item = &self.basket.items[i];
                let file = item
                    .path
                    .file_name()
                    .unwrap_or(item.path.as_os_str())
                    .to_string_lossy();
                let kind = if item.size.is_some() {
                    Icon::File
                } else {
                    Icon::Folder
                };
                icon(
                    ui.painter(),
                    kind,
                    row.left_center() + vec2(13., 0.),
                    18.,
                    BLUE,
                );
                label(
                    ui,
                    strip(row, 30., 19., row.width() - 139.),
                    &file,
                    13.5,
                    true,
                    INK,
                );
                let size = item.size.map(bytes).unwrap_or_else(|| "文件夹".into());
                label_align(
                    ui,
                    strip(row, row.width() - 106., 19., 72.),
                    &size,
                    12.,
                    false,
                    MUTED,
                    Align::Max,
                );
                if icon_button(
                    ui,
                    centered(row.right_center() - vec2(15., 0.), 29., 29.),
                    ("remove", &item.path),
                    "移除",
                    Icon::Close,
                ) {
                    remove = Some(i);
                }
            });
            if let Some(i) = remove {
                self.basket.items.remove(i);
                self.basket.edit();
            }
        }
        if button(
            ui,
            centered(pos2(center.x - 56., by), 114., 39.),
            "pickFile",
            "选择文件",
            if loading {
                Kind::Disabled
            } else {
                Kind::Primary
            },
            Some(Icon::Plus),
        ) {
            self.basket.choose(ui.ctx(), || {
                rfd::FileDialog::new().pick_files().unwrap_or_default()
            });
        }
        if button(
            ui,
            centered(pos2(center.x + 62., by), 102., 39.),
            "pickFolder",
            "文件夹",
            if loading {
                Kind::Disabled
            } else {
                Kind::Secondary
            },
            Some(Icon::Folder),
        ) {
            self.basket.choose(ui.ctx(), || {
                rfd::FileDialog::new().pick_folder().into_iter().collect()
            });
        }
    }

    fn devices(&mut self, ui: &mut Ui, r: Rect, targets: &[Target]) {
        panel(ui.painter(), r);
        let content = r.shrink(19.);
        label(
            ui,
            strip(content, 0., 13., 180.),
            "附近设备",
            18.,
            true,
            INK,
        );
        if button(
            ui,
            area(content.right() - 178., content.top(), 100., 30.),
            "manual",
            "手动连接",
            Kind::Secondary,
            Some(Icon::Plus),
        ) {
            self.open_network(Dialog::Manual);
        }
        if button(
            ui,
            area(content.right() - 72., content.top(), 72., 30.),
            "refreshLan",
            "刷新",
            Kind::Subtle,
            Some(Icon::Refresh),
        ) {
            self.rescan();
        }
        let status = if targets.is_empty() {
            self.discovery_hint().to_owned()
        } else {
            format!("{} 台可用设备", targets.len())
        };
        label(
            ui,
            strip(content, 0., 39., content.width()),
            &status,
            13.5,
            false,
            MUTED,
        );
        let list = area(
            content.left(),
            content.top() + 56.,
            content.width(),
            content.height() - 131.,
        );
        if targets.is_empty() {
            let short = list.height() < 144.;
            radar(
                ui.painter(),
                list.center() - vec2(0., if short { 8. } else { 23. }),
            );
            if !short {
                center_text(
                    ui,
                    strip(list, 0., list.height() / 2. + 43., list.width()),
                    if self.net.scanning() {
                        "正在寻找附近设备"
                    } else {
                        "没有发现附近设备"
                    },
                    15.,
                    true,
                    INK,
                );
            }
            center_text(
                ui,
                strip(
                    list,
                    0.,
                    if short {
                        list.height() - 4.
                    } else {
                        list.height() / 2. + 67.
                    },
                    list.width(),
                ),
                "请确认处于同一局域网，或扫码、手动连接",
                13.,
                false,
                MUTED,
            );
        } else {
            rows(ui, "targets", list, 67., targets.len(), |ui, i, row| {
                let d = &targets[i];
                let cell = row.shrink2(vec2(1., 4.));
                let res = hit(ui, cell, ("target", d.id), &d.name, true);
                if res.clicked() {
                    self.selected = Some(d.id);
                }
                let picked = self.selected == Some(d.id);
                let (bg, edge) = if picked {
                    (TINT, BLUE)
                } else if res.hovered() || res.has_focus() {
                    (BG, BLUE)
                } else {
                    (WHITE, BORDER)
                };
                ui.painter().rect(
                    cell,
                    13.,
                    bg,
                    Stroke::new(if picked { 1.6 } else { 1_f32 }, edge),
                );
                let mobile = [
                    "Android", "手机", "iPhone", "iPad", "平板", "HUAWEI", "NOH-", "HONOR",
                    "Xiaomi",
                ]
                .iter()
                .any(|key| d.name.contains(key));
                let (symbol, fg, base) = if mobile {
                    (Icon::Phone, GREEN, MINT)
                } else {
                    (Icon::Screen, BLUE, TINT)
                };
                tile(
                    ui.painter(),
                    cell.left_center() + vec2(30., 0.),
                    symbol,
                    fg,
                    if picked { WHITE } else { base },
                );
                label(
                    ui,
                    strip(cell, 62., 19., cell.width() - 106.),
                    &d.name,
                    if d.name.chars().count() > 16 {
                        12.5
                    } else {
                        14.
                    },
                    true,
                    INK,
                );
                label(
                    ui,
                    strip(cell, 62., 40., cell.width() - 106.),
                    &d.hint,
                    12.5,
                    false,
                    MUTED,
                );
                let tick = cell.right_center() - vec2(23., 0.);
                ui.painter().circle(
                    tick,
                    10.,
                    if picked { BLUE } else { WHITE },
                    Stroke::new(
                        1_f32,
                        if picked {
                            BLUE
                        } else {
                            C::from_rgb(185, 204, 233)
                        },
                    ),
                );
                if picked {
                    icon(ui.painter(), Icon::Check, tick, 15., WHITE);
                }
            });
        }
        let target = targets.iter().find(|d| Some(d.id) == self.selected);
        let busy = self.basket.busy();
        let (text, can_send) = match target {
            _ if busy => ("正在处理所选文件".to_string(), false),
            None => ("选择设备后发送".into(), false),
            Some(_) if self.basket.items.is_empty() => ("请选择文件".into(), false),
            Some(t) => (format!("发送到 {}", t.name), true),
        };
        if let Some(t) = target {
            let hint = if t.browser {
                "发送后，请在浏览器中确认接收"
            } else if t.paired {
                "已配对，发送后由对方确认"
            } else {
                "首次连接需输入对方的六位配对码"
            };
            center_text(
                ui,
                strip(content, 0., content.height() - 59., content.width()),
                hint,
                12.5,
                false,
                MUTED,
            );
        }
        if button(
            ui,
            area(content.left(), content.bottom() - 43., content.width(), 43.),
            ("send", self.selected),
            &text,
            if can_send {
                Kind::Primary
            } else {
                Kind::Disabled
            },
            Some(Icon::Plane),
        ) {
            if let Some(t) = target {
                self.send(t);
            }
        }
    }

    fn activity(&mut self, ui: &mut Ui, s: &Snapshot, base: Rect) -> f32 {
        let mut tasks: Vec<_> = s.transfers.iter().collect();
        tasks.sort_by_key(|t| match t.phase {
            Phase::Pending => 0,
            p if !p.finished() => 1,
            _ => 2,
        });
        let height = |t: &TransferView| match t.phase {
            Phase::Transferring => 101.,
            _ if !t.message.is_empty() => 88.,
            _ => 67.,
        };
        let h = if tasks.is_empty() {
            139.
        } else {
            67. + tasks.iter().map(|t| height(t)).sum::<f32>()
        };
        let r = area(base.left(), base.top(), base.width(), h);
        panel(ui.painter(), r);
        let content = r.shrink2(vec2(20., 0.));
        let active = tasks.iter().filter(|t| !t.phase.finished()).count();
        let title = if active == 0 {
            "传输动态".to_string()
        } else {
            format!("传输动态   ·   {active} 项进行中")
        };
        let title_width = if active == 0 { 100. } else { 235. };
        label(
            ui,
            strip(content, 0., 31., title_width),
            &title,
            18.,
            true,
            INK,
        );
        self.directory_actions(ui, content, title_width);
        if tasks.is_empty() {
            let cy = r.top() + 84.;
            tile(
                ui.painter(),
                pos2(r.center().x - 58., cy),
                Icon::Inbox,
                MUTED,
                BG,
            );
            label(
                ui,
                area(r.center().x - 29., cy - 13., 180., 26.),
                "暂无传输记录",
                14.,
                false,
                MUTED,
            );
        }
        let mut y = r.top() + 57.;
        if self.reveal_activity {
            ui.scroll_to_rect(area(r.left(), r.top(), r.width(), 157.), None);
            self.reveal_activity = false;
        }
        for t in tasks {
            let row = area(content.left(), y, content.width(), height(t));
            if ui.is_rect_visible(row) {
                self.transfer(ui, t, row);
            }
            y += height(t);
        }
        h
    }

    fn transfer(&mut self, ui: &mut Ui, t: &TransferView, r: Rect) {
        use Phase::*;
        let id = t.transfer_id;
        let rx = t.direction == Direction::Receive;
        let ongoing = !t.phase.finished();
        let download = t.download.is_some();
        let prepare = !download && ((t.local && !rx) || (rx && t.browser_receive));
        let zip = t.download == Some(landrop_core::DownloadKind::Zip);
        let (status, fg, bg, symbol) = match t.phase {
            Completed if download => ("已输出", GREEN, MINT, Icon::Check),
            Completed if prepare => ("已备好", BLUE, TINT, Icon::Check),
            Completed => ("已完成", GREEN, MINT, Icon::Check),
            Failed => ("失败", RED, ROSE, Icon::Close),
            Rejected => ("已拒绝", MUTED, BG, Icon::Close),
            Cancelled => ("已取消", MUTED, BG, Icon::Close),
            Pending => ("待接收", AMBER, WHEAT, Icon::Download),
            Waiting => ("等待对方确认", AMBER, WHEAT, Icon::Plane),
            Preparing => ("正在准备", BLUE, TINT, Icon::Plane),
            Transferring => (
                "传输中",
                BLUE,
                TINT,
                if rx { Icon::Download } else { Icon::Upload },
            ),
        };
        let p = ui.painter();
        p.hline(r.x_range(), r.top(), Stroke::new(1_f32, BG));
        tile(p, r.left_top() + vec2(20., 32.), symbol, fg, bg);
        let action = if ongoing { 111. } else { 0. };
        let w = r.width() - 54. - action;
        let prefix = if download {
            "浏览器下载 ·"
        } else if prepare && t.local {
            "准备下载 ·"
        } else if rx {
            "来自"
        } else {
            "发送到"
        };
        let title = format!("{prefix} {}", t.peer);
        let tag_w = if t.phase == Waiting { 112. } else { 82. };
        let tag = area(r.left() + 54. + w - tag_w, r.top() + 9., tag_w, 26.);
        label(
            ui,
            strip(r, 54., 21., w - tag_w - 12.),
            &title,
            14.5,
            true,
            INK,
        );
        if t.phase == Transferring {
            let progress = if t.total == 0 {
                0.
            } else {
                (t.completed as f64 / t.total as f64).clamp(0., 1.) as f32
            };
            let percent = if zip {
                format!("约 {}%", ((progress * 100.) as u32).min(99))
            } else {
                format!("{}%", (progress * 100.) as u32)
            };
            pill(ui, tag, &percent, fg, bg);
            label(
                ui,
                strip(r, 54., 43., w),
                &t.current_file,
                13.,
                false,
                MUTED,
            );
            let track = area(r.left() + 54., r.top() + 59., w, 6.);
            ui.painter().rect_filled(track, 3., TINT);
            if progress > 0. {
                ui.painter().rect_filled(
                    Rect::from_min_size(track.min, vec2((w * progress).max(5.), 6.)),
                    3.,
                    BLUE,
                );
            }
            let rate = if t.bytes_per_second > 0 {
                format!("{}/s", bytes(t.bytes_per_second))
            } else {
                "—".into()
            };
            label(
                ui,
                strip(r, 54., 81., w * 0.43),
                &format!(
                    "{} / {}{}",
                    bytes(t.completed),
                    if zip { "约 " } else { "" },
                    bytes(t.total)
                ),
                13.,
                false,
                MUTED,
            );
            center_text(
                ui,
                strip(r, 54. + w * 0.43, 81., w * 0.25),
                &rate,
                13.,
                true,
                BLUE,
            );
            label_align(
                ui,
                strip(r, 54. + w * 0.68, 81., w * 0.32),
                &eta(t.eta_seconds),
                13.,
                false,
                MUTED,
                Align::Max,
            );
        } else {
            pill(ui, tag, status, fg, bg);
            let mut meta = if t.files + t.directories > 0 {
                summary(t)
            } else if t.phase == Preparing {
                "正在读取文件清单".to_owned()
            } else {
                "未开始传输".to_owned()
            };
            if t.phase == Completed {
                if download {
                    meta += " · 已输出响应，保存结果以浏览器为准";
                } else if prepare {
                    meta += " · 已生成浏览器下载链接";
                } else if rx {
                    meta += " · 已保存至电脑";
                }
            }
            if !t.current_file.is_empty() {
                meta += &format!(" · {}", t.current_file);
            }
            label(ui, strip(r, 54., 44., w), &meta, 13., false, MUTED);
            if !t.message.is_empty() {
                label(ui, strip(r, 54., 66., w), &t.message, 13., false, fg);
            }
        }
        let btn = centered(r.right_top() + vec2(-47., 32.), 94., 34.);
        if t.phase == Pending {
            if button(ui, btn, ("review", id), "查看请求", Kind::Primary, None) {
                self.dialog = Some(Dialog::Incoming(id));
            }
        } else if ongoing
            && button(ui, btn, ("cancel", id), "取消", Kind::Secondary, None)
            && !self.core.cancel_transfer(id)
        {
            self.notify("传输已结束");
        }
    }
}
