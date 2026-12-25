//! One real TextEdit is responsible for paste, keyboard/numpad, selection,
//! backspace and cursor movement. The six cells only provide its visual skin.
use super::*;
use eframe::egui::text::{CCursor, CCursorRange};

pub(super) fn cells(ui: &mut Ui, r: Rect, key: &str, input: &mut String, focus: &mut bool) -> bool {
    let id = ui.make_persistent_id(("digits", key));
    let initial = *focus;
    if *focus {
        ui.memory_mut(|m| m.request_focus(id));
        let mut st = eframe::egui::text_edit::TextEditState::default();
        st.cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(input.len()))));
        st.store(ui.ctx(), id);
        *focus = false;
    }
    if ui.memory(|m| m.has_focus(id)) {
        ui.input_mut(|i| {
            for event in &mut i.events {
                if let Event::Text(t) | Event::Paste(t) = event {
                    let paste = t.len() >= 6;
                    t.retain(|c| c.is_ascii_digit());
                    if paste && t.len() == 6 {
                        input.clear();
                    }
                }
            }
        });
    }
    let gap = 10.;
    let cell = (r.width() - 5. * gap) / 6.;
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(r)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.shrink_clip_rect(r);
    let out = TextEdit::singleline(input)
        .id(id)
        .font(font(23., true))
        .desired_width(r.width())
        .char_limit(6)
        .margin(Vec2::ZERO)
        .frame(false)
        .show(&mut child);
    if initial {
        out.response.request_focus();
    }
    input.retain(|c| c.is_ascii_digit());
    let mut cursor = out
        .cursor_range
        .map(|range| range.primary.ccursor.index)
        .unwrap_or(input.len())
        .min(input.len());
    if ui.input(|i| i.pointer.primary_clicked()) {
        if let Some(p) = ui
            .input(|i| i.pointer.interact_pos())
            .filter(|pos| r.contains(*pos))
        {
            cursor = (((p.x - r.left()) / (cell + gap)).floor() as usize).min(input.len());
            let mut st = out.state;
            st.cursor
                .set_char_range(Some(CCursorRange::one(CCursor::new(cursor))));
            st.store(ui.ctx(), id);
            out.response.request_focus();
        }
    }
    let enter = ui.input(|i| i.key_pressed(Key::Enter))
        && (out.response.has_focus() || out.response.lost_focus());
    if enter && input.len() != 6 {
        out.response.request_focus();
    }
    let p = ui.painter();
    p.rect_filled(r.expand(2.), 0., WHITE);
    for i in 0..6 {
        let slot = area(
            r.left() + i as f32 * (cell + gap),
            r.top(),
            cell,
            r.height(),
        );
        let digit = input.as_bytes().get(i);
        let active = out.response.has_focus() && i == cursor.min(5);
        let color = if active { BLUE } else { BORDER };
        p.rect(
            slot,
            10.,
            if active || digit.is_some() { WHITE } else { BG },
            Stroke::new(if active { 2_f32 } else { 1_f32 }, color),
        );
        if let Some(digit) = digit {
            p.text(
                slot.center(),
                Align2::CENTER_CENTER,
                (*digit as char).to_string(),
                font(24., true),
                INK,
            );
        }
        if active {
            let x = slot.center().x
                + if digit.is_none() {
                    0.
                } else if cursor == 6 {
                    11.
                } else {
                    -11.
                };
            p.vline(
                x,
                slot.center().y - 12. ..=slot.center().y + 12.,
                Stroke::new(1.6_f32, BLUE),
            );
        }
    }
    enter
}
