//! The desktop controls browser intake. Save the entire set atomically,
//! rather than changing limits while a number is being edited.
use super::*;
use landrop_web::Capacity;

#[derive(PartialEq)]
pub(super) enum Action {
    Stay,
    Back,
    Saved,
}

pub(super) struct Editor {
    pub fields: [String; 3],
    error: String,
}
impl Editor {
    pub fn new(c: Capacity) -> Self {
        Self {
            fields: [
                c.file_gib.to_string(),
                c.batch_gib.to_string(),
                c.files.to_string(),
            ],
            error: String::new(),
        }
    }
    fn read(&self) -> anyhow::Result<Capacity> {
        let [a, b, c] = &self.fields;
        anyhow::ensure!(
            self.fields
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())),
            "请填写三个正整数"
        );
        let values = Capacity {
            file_gib: a.parse()?,
            batch_gib: b.parse()?,
            files: c.parse()?,
        };
        values.validate()?;
        Ok(values)
    }
    pub fn show(&mut self, ui: &mut Ui, r: Rect, web: &mut WebService) -> Action {
        let locked = Capacity::from_environment();
        label(
            ui,
            strip(r, 0., 16., r.width() - 60.),
            "浏览器传输上限",
            22.,
            true,
            INK,
        );
        label(
            ui,
            strip(r, 0., 53., r.width()),
            "适用于浏览器发送和接收。保存后对新批次生效，不影响正在传输的文件。",
            13.5,
            false,
            MUTED,
        );
        let box_rect = area(r.left(), r.top() + 78., r.width(), 218.);
        ui.painter().rect_filled(box_rect, 14., BG);
        for (i, (title, detail, unit)) in [
            ("单文件大小", "一份文件允许的最大容量", "GiB"),
            ("每批总容量", "所有文件大小之和，1,024 GiB = 1 TiB", "GiB"),
            ("每批文件数", "不含文件夹，最多 16,384 个文件", "个"),
        ]
        .into_iter()
        .enumerate()
        {
            let y = box_rect.top() + 37. + 72. * i as f32;
            if i > 0 {
                ui.painter().hline(
                    box_rect.shrink(17.).x_range(),
                    y - 36.,
                    Stroke::new(1_f32, BORDER),
                );
            }
            label(
                ui,
                area(box_rect.left() + 18., y - 23., 305., 22.),
                title,
                15.,
                true,
                INK,
            );
            label(
                ui,
                area(box_rect.left() + 18., y + 1., 324., 22.),
                detail,
                13.,
                false,
                MUTED,
            );
            let field = area(box_rect.right() - 222., y - 20., 145., 40.);
            let editor = TextEdit::singleline(&mut self.fields[i])
                .id_salt(("capacity", i))
                .font(font(17., true))
                .margin(vec2(10., 8.))
                .char_limit(9)
                .interactive(!locked);
            if ui.put(field, editor).changed() {
                self.error.clear();
            }
            label(
                ui,
                area(box_rect.right() - 60., y - 12., 52., 24.),
                unit,
                14.,
                true,
                INK,
            );
        }
        let hint = if locked {
            "本次由 LANDROP_MAX_* 环境变量指定。如需编辑，请清除变量并重启。"
        } else if self.error.is_empty() {
            "容量可填 1 至 1,048,576 GiB。实际可传容量还取决于接收盘剩余空间。"
        } else {
            &self.error
        };
        label(
            ui,
            strip(r, 0., 322., r.width()),
            hint,
            13.,
            false,
            if !self.error.is_empty() {
                RED
            } else if locked {
                AMBER
            } else {
                MUTED
            },
        );
        label(
            ui,
            strip(r, 0., 348., r.width()),
            "仅限可信局域网。请勿设置超出接收设备承受能力的上限。",
            13.,
            false,
            MUTED,
        );
        let y = r.bottom() - 43.;
        if button(
            ui,
            area(r.left(), y, 130., 43.),
            "resetLimit",
            "恢复默认",
            if locked { Kind::Disabled } else { Kind::Subtle },
            Some(Icon::Refresh),
        ) {
            *self = Self::new(Capacity::default());
        }
        if button(
            ui,
            area(r.right() - 261., y, 95., 43.),
            "exitLimit",
            "返回",
            Kind::Secondary,
            None,
        ) {
            return Action::Back;
        }
        if button(
            ui,
            area(r.right() - 154., y, 154., 43.),
            "saveLimit",
            "保存上限",
            if locked {
                Kind::Disabled
            } else {
                Kind::Primary
            },
            Some(Icon::Check),
        ) {
            match self.read().and_then(|c| web.set_capacity(c)) {
                Ok(()) => return Action::Saved,
                Err(e) => self.error = e.to_string(),
            }
        }
        Action::Stay
    }
}
