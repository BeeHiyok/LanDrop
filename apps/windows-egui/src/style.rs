//! Native visual primitives. All coordinates are in logical points; text is
//! laid out with the active system fonts, not rasterized into the artwork.
use eframe::egui::{self, epaint::Shadow, text::LayoutJob, *};

pub type C = Color32;
pub const WHITE: C = C::WHITE;
pub const INK: C = C::from_rgb(19, 39, 72);
pub const MUTED: C = C::from_rgb(86, 109, 145);
pub const BLUE: C = C::from_rgb(36, 102, 243);
pub const TINT: C = C::from_rgb(236, 243, 255);
pub const BG: C = C::from_rgb(244, 247, 252);
pub const BORDER: C = C::from_rgb(218, 228, 244);
pub const GREEN: C = C::from_rgb(3, 130, 88);
pub const MINT: C = C::from_rgb(228, 248, 239);
pub const RED: C = C::from_rgb(186, 48, 69);
pub const ROSE: C = C::from_rgb(255, 237, 240);
pub const AMBER: C = C::from_rgb(150, 91, 10);
pub const WHEAT: C = C::from_rgb(255, 244, 220);

pub fn configure(ctx: &Context) {
    let mut v = Visuals::light();
    v.selection.bg_fill = C::from_rgb(189, 213, 255);
    v.selection.stroke = Stroke::new(1_f32, INK);
    v.override_text_color = Some(INK);
    v.widgets.inactive.bg_stroke = Stroke::new(1_f32, BORDER);
    v.widgets.hovered.bg_stroke = Stroke::new(1_f32, BLUE);
    v.widgets.active.bg_stroke = Stroke::new(1_f32, BLUE);
    v.extreme_bg_color = WHITE;
    v.window_fill = WHITE;
    ctx.set_visuals(v);
    let mut fonts = FontDefinitions::default();
    let path = std::path::PathBuf::from(
        std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()),
    )
    .join("Fonts");
    for (key, list) in [
        (
            "cjk",
            &[
                "msyh.ttc",
                "Deng.ttf",
                "simhei.ttf",
                "NotoSansSC-VF.ttf",
                "simsun.ttc",
            ][..],
        ),
        ("heading", &["msyhbd.ttc", "Dengb.ttf", "simhei.ttf"][..]),
        ("sans", &["segoeui.ttf"][..]),
        ("bold", &["segoeuib.ttf"][..]),
    ] {
        if let Some(bytes) = list
            .iter()
            .find_map(|file| std::fs::read(path.join(file)).ok())
        {
            fonts
                .font_data
                .insert(key.into(), FontData::from_owned(bytes));
        }
    }
    let body = FontFamily::Proportional;
    let regular = fonts.families[&body].clone();
    for (family, preferred) in [
        (body, &["sans", "cjk"][..]),
        (
            FontFamily::Name("em".into()),
            &["bold", "heading", "sans", "cjk"][..],
        ),
    ] {
        let names = preferred
            .iter()
            .filter(|&&name| fonts.font_data.contains_key(name))
            .map(|name| (*name).to_owned())
            .chain(regular.clone())
            .collect();
        fonts.families.insert(family, names);
    }
    if fonts.font_data.contains_key("cjk") {
        fonts
            .families
            .get_mut(&FontFamily::Monospace)
            .unwrap()
            .push("cjk".into());
    }
    ctx.set_fonts(fonts);
}

pub fn font(size: f32, bold: bool) -> FontId {
    FontId::new(
        size,
        if bold {
            FontFamily::Name("em".into())
        } else {
            FontFamily::Proportional
        },
    )
}

pub fn area(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}
pub fn strip(r: Rect, left: f32, dy: f32, width: f32) -> Rect {
    area(r.left() + left, r.top() + dy - 12., width.max(1.), 24.)
}
pub fn centered(center: Pos2, w: f32, h: f32) -> Rect {
    Rect::from_center_size(center, vec2(w, h))
}
pub fn shadow(p: &Painter, r: Rect, round: f32, opacity: u8) {
    p.add(
        Shadow {
            offset: vec2(0., 5.),
            blur: 20.,
            spread: 0.,
            color: C::from_rgba_unmultiplied(29, 65, 125, opacity),
        }
        .as_shape(r, round),
    );
}
pub fn panel(p: &Painter, r: Rect) {
    shadow(p, r, 19., 13);
    p.rect(r, 19., WHITE, Stroke::new(1_f32, BORDER));
}

fn line(p: &Painter, r: Rect, text: &str, size: f32, strong: bool, color: C, align: Align) -> bool {
    let mut job = LayoutJob::simple_singleline(text.into(), font(size, strong), color);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.max_width = r.width().max(1.);
    let galley = p.layout_job(job);
    let cut = galley.elided;
    let top = Align2([align, Align::Center])
        .align_size_within_rect(galley.size(), r)
        .min;
    p.galley(top, galley, color);
    cut
}

pub fn label(ui: &mut Ui, r: Rect, text: &str, size: f32, bold: bool, color: C) {
    label_align(ui, r, text, size, bold, color, Align::Min)
}
pub fn label_align(
    ui: &mut Ui,
    r: Rect,
    text: &str,
    size: f32,
    bold: bool,
    color: C,
    align: Align,
) {
    if !ui.is_rect_visible(r) {
        return;
    }
    let cut = line(ui.painter(), r, text, size, bold, color, align);
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let response = ui.interact(r, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), text));
    if cut {
        response.on_hover_text(text);
    }
}
pub fn center_text(ui: &mut Ui, r: Rect, text: &str, size: f32, bold: bool, color: C) {
    label_align(ui, r, text, size, bold, color, Align::Center);
}

#[derive(Clone, Copy)]
pub enum Icon {
    Plane,
    Plus,
    Folder,
    File,
    Wifi,
    Screen,
    Phone,
    Check,
    Close,
    Inbox,
    Upload,
    Download,
    Copy,
    Sliders,
    Qr,
    Refresh,
    Arrow,
}

pub fn icon(p: &Painter, kind: Icon, c: Pos2, s: f32, color: C) {
    let point = |x: f32, y: f32| c + vec2(x - 12., y - 12.) * (s / 24.);
    let sw = Stroke::new((s / 12.8).max(1.3), color);
    let path = |pairs: &[(f32, f32)]| {
        p.add(Shape::line(
            pairs.iter().map(|&(x, y)| point(x, y)).collect(),
            sw,
        ));
    };
    let box_around = |x, y, w: f32, h: f32, r| {
        p.rect_stroke(Rect::from_min_max(point(x, y), point(x + w, y + h)), r, sw);
    };
    match kind {
        Icon::Plane => {
            path(&[(2., 10.), (21., 3.), (14., 22.), (10., 14.), (2., 10.)]);
            path(&[(10., 14.), (21., 3.)]);
        }
        Icon::Plus => {
            path(&[(4., 12.), (20., 12.)]);
            path(&[(12., 4.), (12., 20.)]);
        }
        Icon::Folder => {
            path(&[
                (4., 20.),
                (2., 18.),
                (2., 5.),
                (4., 4.),
                (9., 4.),
                (12., 7.),
                (20., 7.),
                (22., 9.),
                (22., 18.),
                (20., 20.),
                (4., 20.),
            ]);
            path(&[(2., 10.), (22., 10.)]);
        }
        Icon::File => {
            path(&[
                (5., 2.),
                (14., 2.),
                (19., 7.),
                (19., 22.),
                (5., 22.),
                (5., 2.),
            ]);
            path(&[(14., 2.), (14., 7.), (19., 7.)]);
            for y in [12., 16.] {
                path(&[(8., y), (16., y)]);
            }
        }
        Icon::Wifi => {
            for radius in [6., 11., 16.] {
                let points = (0..=24)
                    .map(|i| {
                        let a = (i as f32 / 24. - 0.5) * 1.48;
                        point(12. + a.sin() * radius, 20. - a.cos() * radius)
                    })
                    .collect();
                p.add(Shape::line(points, sw));
            }
            p.circle_filled(point(12., 19.8), s * 0.07, color);
        }
        Icon::Screen => {
            box_around(2., 3., 20., 14., 2.);
            path(&[(12., 17.), (12., 21.)]);
            path(&[(7., 21.), (17., 21.)]);
        }
        Icon::Phone => {
            box_around(5.5, 1.5, 13., 21., 3.);
            path(&[(10., 19.), (14., 19.)]);
        }
        Icon::Check => path(&[(3.5, 12.), (9., 17.5), (20., 6.)]),
        Icon::Close => {
            path(&[(5., 5.), (19., 19.)]);
            path(&[(5., 19.), (19., 5.)]);
        }
        Icon::Inbox => {
            path(&[
                (2., 12.),
                (6., 4.),
                (18., 4.),
                (22., 12.),
                (22., 19.),
                (2., 19.),
                (2., 12.),
                (8., 12.),
                (10., 15.),
                (14., 15.),
                (16., 12.),
                (22., 12.),
            ]);
        }
        Icon::Download | Icon::Upload => {
            let (a, b, d) = if matches!(kind, Icon::Download) {
                (2., 16., 10.)
            } else {
                (16., 2., 8.)
            };
            path(&[(12., a), (12., b)]);
            path(&[(6., d), (12., b), (18., d)]);
            path(&[(3., 15.), (3., 21.), (21., 21.), (21., 15.)]);
        }
        Icon::Copy => {
            box_around(8., 8., 13., 14., 2.);
            path(&[(5., 16.), (3., 16.), (3., 2.), (15., 2.), (15., 5.)]);
        }
        Icon::Sliders => {
            for (x, y) in [(8., 7.), (16., 17.)] {
                path(&[(2., y), (x - 3., y)]);
                path(&[(x + 3., y), (22., y)]);
                p.circle_stroke(point(x, y), s / 8., sw);
            }
        }
        Icon::Qr => {
            for (x, y) in [(2., 2.), (15., 2.), (2., 15.)] {
                box_around(x, y, 7., 7., 1.);
            }
            path(&[(14., 15.), (18., 15.), (18., 21.), (22., 21.)]);
            path(&[(14., 19.), (14., 22.)]);
            path(&[(22., 13.), (22., 17.)]);
        }
        Icon::Refresh => {
            let points = (0..=36)
                .map(|i| {
                    let a = i as f32 * 0.145 + 0.48;
                    point(12. + a.cos() * 8.5, 12. + a.sin() * 8.5)
                })
                .collect();
            p.add(Shape::line(points, sw));
            path(&[(14., 8.), (20., 8.), (20., 2.)]);
        }
        Icon::Arrow => path(&[(9., 5.), (16., 12.), (9., 19.)]),
    }
}

pub fn tile(p: &Painter, c: Pos2, kind: Icon, fg: C, bg: C) {
    p.rect_filled(centered(c, 39., 39.), 11., bg);
    icon(p, kind, c, 20., fg);
}
pub fn pill(ui: &mut Ui, r: Rect, text: &str, fg: C, bg: C) {
    ui.painter().rect_filled(r, r.height() / 2., bg);
    center_text(ui, r, text, 12.5, true, fg);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Secondary,
    Subtle,
    Warn,
    Disabled,
}

pub fn hit(ui: &Ui, r: Rect, key: impl std::hash::Hash, name: &str, enabled: bool) -> Response {
    let id = ui.make_persistent_id(key);
    let active = enabled && ui.is_enabled();
    #[cfg(test)]
    if active {
        ui.ctx()
            .data_mut(|d| d.insert_temp(Id::new(("test-action", name)), r));
    }
    let res = ui.interact(
        r,
        id,
        if active {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    res.widget_info(|| WidgetInfo::labeled(WidgetType::Button, active, name));
    if active {
        res.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        res
    }
}

pub fn button(
    ui: &Ui,
    r: Rect,
    id: impl std::hash::Hash,
    title: &str,
    kind: Kind,
    symbol: Option<Icon>,
) -> bool {
    let enabled = kind != Kind::Disabled;
    let res = hit(ui, r, id, title, enabled);
    let hover = res.hovered() || res.has_focus();
    let (bg, mut edge, fg) = match kind {
        Kind::Primary => (
            if hover {
                C::from_rgb(23, 82, 218)
            } else {
                BLUE
            },
            C::TRANSPARENT,
            WHITE,
        ),
        Kind::Secondary => (
            if hover { TINT } else { WHITE },
            if hover { BLUE } else { BORDER },
            if hover { BLUE } else { INK },
        ),
        Kind::Subtle => (
            if hover { TINT } else { BG },
            C::TRANSPARENT,
            if hover { BLUE } else { MUTED },
        ),
        Kind::Warn => (
            if hover {
                C::from_rgb(255, 220, 227)
            } else {
                ROSE
            },
            C::TRANSPARENT,
            RED,
        ),
        Kind::Disabled => (
            C::from_rgb(232, 238, 248),
            C::TRANSPARENT,
            C::from_rgb(104, 128, 165),
        ),
    };
    if res.has_focus() {
        edge = INK;
    }
    let p = ui.painter();
    let r = if res.is_pointer_button_down_on() {
        r.shrink(1.)
    } else {
        r
    };
    if kind == Kind::Primary {
        shadow(p, r, 10., 23);
    }
    p.rect(r, 10., bg, Stroke::new(1_f32, edge));
    let size = if r.height() < 33. { 12.5 } else { 14. };
    let mut tr = r.shrink2(vec2(8., 0.));
    if let Some(symbol) = symbol {
        let width = p
            .layout_no_wrap(title.into(), font(size, true), fg)
            .size()
            .x
            .min((tr.width() - 26.).max(0.));
        icon(
            p,
            symbol,
            pos2(r.center().x - width * 0.5 - 4., r.center().y),
            17.,
            fg,
        );
        tr.min.x += 25.;
    }
    line(p, tr, title, size, true, fg, Align::Center);
    enabled && res.clicked()
}

pub fn icon_button(ui: &Ui, r: Rect, key: impl std::hash::Hash, title: &str, symbol: Icon) -> bool {
    let res = hit(ui, r, key, title, true).on_hover_text(title);
    let hover = res.hovered() || res.has_focus();
    let p = ui.painter();
    if hover {
        p.rect_filled(r, 8., TINT);
    }
    icon(p, symbol, r.center(), 17., if hover { BLUE } else { MUTED });
    res.clicked()
}

// Small vector illustrations stay crisp with Windows display scaling.
pub fn folder_art(p: &Painter, c: Pos2, scale: f32) {
    let point = |x, y| c + vec2(x, y) * scale;
    let rect = |x, y, w, h| centered(point(x, y), w * scale, h * scale);
    p.add(egui::epaint::EllipseShape::filled(
        point(0., 30.),
        vec2(43., 4.) * scale,
        C::from_rgb(215, 229, 255),
    ));
    for (x, y) in [(-49., -4.), (48., 10.)] {
        icon(
            p,
            Icon::Plus,
            point(x, y),
            12. * scale,
            C::from_rgb(127, 172, 255),
        );
    }
    for (x, y, r) in [(-42., 16., 2.5), (37., -29., 3.), (44., -8., 1.5)] {
        p.circle_filled(point(x, y), r * scale, C::from_rgb(145, 181, 253));
    }
    p.rect_filled(rect(-20., -12., 36., 21.), 5., C::from_rgb(70, 138, 252));
    p.rect_filled(rect(0., 5., 74., 40.), 6., BLUE);
    p.rect_filled(rect(7., -9., 42., 44.), 6., C::from_rgb(181, 211, 255));
    let doc = |x: f32, y: f32| point(x + y * 0.14, y - x * 0.14);
    p.add(Shape::convex_polygon(
        vec![doc(-22., -40.), doc(17., -40.), doc(17., 0.), doc(-22., 0.)],
        WHITE,
        Stroke::new(1.5 * scale, C::from_rgb(196, 219, 255)),
    ));
    for (y, x) in [(-29., 1.), (-22., 10.), (-15., 7.)] {
        p.line_segment(
            [doc(-15., y), doc(x, y)],
            Stroke::new(3. * scale, C::from_rgb(132, 180, 255)),
        );
    }
    let mut mesh = Mesh::default();
    for (x, y, shade) in [
        (-42., -9., C::from_rgb(109, 181, 255)),
        (42., -9., C::from_rgb(109, 181, 255)),
        (33., 30., C::from_rgb(52, 114, 249)),
        (-33., 30., C::from_rgb(52, 114, 249)),
    ] {
        mesh.colored_vertex(point(x, y), shade);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(mesh);
    let stroke = Stroke::new(3.6 * scale, WHITE);
    p.line_segment([point(0., 20.), point(0., 1.)], stroke);
    p.add(Shape::line(
        vec![point(-8., 9.), point(0., 1.), point(8., 9.)],
        stroke,
    ));
}

pub fn radar(p: &Painter, c: Pos2) {
    for (radius, color) in [
        (43., C::from_rgb(248, 251, 255)),
        (33., TINT),
        (23., C::from_rgb(223, 236, 255)),
    ] {
        p.circle(
            c,
            radius,
            color,
            Stroke::new(1_f32, C::from_rgb(225, 236, 253)),
        );
    }
    p.circle_filled(c + vec2(25., -22.), 4., C::from_rgb(91, 149, 251));
    p.circle_filled(c + vec2(-36., 23.), 3., C::from_rgb(114, 214, 184));
    icon(p, Icon::Wifi, c, 24., BLUE);
}

pub fn app_icon() -> egui::IconData {
    let size = 64;
    let mut rgba = Vec::with_capacity(size * size * 4);
    let a = pos2(13., 29.);
    let b = pos2(50., 13.);
    let c = pos2(36., 51.);
    let d = pos2(28., 35.);
    for y in 0..size {
        for x in 0..size {
            let p = pos2(x as f32 + 0.5, y as f32 + 0.5);
            let outside = ((p - vec2(32., 32.) - Pos2::ZERO).abs() - vec2(15., 15.))
                .max(Vec2::ZERO)
                .length()
                > 16.;
            let on = [(a, b), (b, c), (c, d), (d, a), (b, d)]
                .iter()
                .any(|&(l, r)| {
                    let dir = r - l;
                    p.distance(l + dir * ((p - l).dot(dir) / dir.length_sq()).clamp(0., 1.)) < 1.8
                });
            rgba.extend_from_slice(&if outside {
                [0; 4]
            } else if on {
                [255; 4]
            } else {
                [65 - y as u8 / 2, 136 - y as u8 / 2, 248, 255]
            });
        }
    }
    egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}
