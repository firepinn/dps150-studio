// SPDX-License-Identifier: GPL-3.0-only
//! The instrument's own widgets: the lit readout, the setpoint fields, the
//! output switch and the tab strip.

use egui::{
    Align2, Color32, CornerRadius, Frame, Id, Margin, Response, Sense, Stroke, Ui, Vec2, pos2, vec2,
};

use crate::theme::{self, AMBER, FAINT, FIELD, GHOST, INK, MUTED, PANEL, RULE};

/// A raised surface. Everything on the main screen sits on one of these.
pub fn card() -> Frame {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, RULE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(20))
}

/// How a measured quantity is shown.
pub struct Quantity {
    pub decimals: usize,
    /// Width in characters, e.g. 5 for "30.00".
    pub width: usize,
    pub unit: &'static str,
}

pub const VOLTS: Quantity = Quantity {
    decimals: 2,
    width: 5,
    unit: "V",
};
pub const AMPS: Quantity = Quantity {
    decimals: 3,
    width: 5,
    unit: "A",
};
pub const WATTS: Quantity = Quantity {
    decimals: 2,
    width: 6,
    unit: "W",
};

impl Quantity {
    pub fn text(&self, v: f32) -> String {
        format!("{:>w$.d$}", v, w = self.width, d = self.decimals)
    }

    /// Every position filled, leading positions as zeros: " 9.81" → "09.81".
    fn padded(&self, v: f32) -> String {
        format!("{:0w$.d$}", v.max(0.0), w = self.width, d = self.decimals)
    }
}

/// Readout state of one row.
#[derive(Clone, Copy, PartialEq)]
pub enum Lit {
    /// Offline: only the unlit segments.
    Dark,
    /// Measuring, output off.
    Idle,
    /// Output on.
    Live,
}

/// One row of the readout.
pub struct Reading<'a> {
    pub label: &'a str,
    pub q: &'a Quantity,
    pub value: f32,
    /// Marks the quantity the supply is regulating.
    pub badge: Option<&'a str>,
}

/// A big measured value: label on the left, digits over their unlit
/// segments on the right, unit after.
pub fn readout(ui: &mut Ui, height: f32, size: f32, lit: Lit, row: Reading<'_>) {
    let Reading {
        label,
        q,
        value,
        badge,
    } = row;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter_at(rect.expand(2.0));
    let font = theme::readout(size);
    let unit_font = theme::label(size * 0.30);
    let unit_w = p
        .layout_no_wrap(q.unit.into(), unit_font.clone(), MUTED)
        .size()
        .x;
    let digits_right = rect.right() - unit_w - size * 0.12;
    // The unused leading positions stay dimly lit, as on a bench meter; the
    // significant digits go over them glyph for glyph (monospace).
    let shown = if lit == Lit::Dark { 0.0 } else { value };
    let ghost = p.layout_no_wrap(q.padded(shown), font.clone(), GHOST);
    let top = rect.center().y - ghost.size().y / 2.0;
    p.galley(
        pos2(digits_right - ghost.size().x, top),
        ghost.clone(),
        GHOST,
    );
    if lit != Lit::Dark {
        let color = if lit == Lit::Live { AMBER } else { INK };
        let g = p.layout_no_wrap(q.text(value).trim_start().to_owned(), font, color);
        p.galley(pos2(digits_right - g.size().x, top), g, color);
    }
    // Unit on the digits' baseline.
    let baseline = top + ghost.size().y * 0.80;
    p.text(
        pos2(rect.right(), baseline),
        Align2::RIGHT_BOTTOM,
        q.unit,
        unit_font,
        MUTED,
    );
    // Label and regulation mark on the left.
    let label_pos = pos2(rect.left(), top + ghost.size().y * 0.24);
    p.text(
        label_pos,
        Align2::LEFT_TOP,
        label,
        theme::label(15.0),
        MUTED,
    );
    if let Some(b) = badge {
        let y = label_pos.y + 30.0;
        p.circle_filled(
            pos2(rect.left() + 4.0, y + 8.0),
            3.5,
            if lit == Lit::Live { AMBER } else { FAINT },
        );
        p.text(
            pos2(rect.left() + 14.0, y),
            Align2::LEFT_TOP,
            b,
            theme::label(13.5),
            if lit == Lit::Live { AMBER } else { MUTED },
        );
    }
}

/// Text size that fits `chars` monospace digits plus a unit into `width`.
pub fn fit_size(width: f32, chars: usize, label_room: f32) -> f32 {
    // Plex Mono advances 0.6 em; the unit takes about 0.4 em more.
    (width - label_room) / (chars as f32 * 0.6 + 0.45)
}

/// A setpoint: typed (Enter or leaving the field applies), or stepped with the
/// mouse wheel while the field has focus. Shows dashes while disabled (the
/// device's value is not known). Returns the new value when the user changed it.
pub fn setpoint(
    ui: &mut Ui,
    id: Id,
    value: f32,
    q: &Quantity,
    max: f32,
    step: f32,
    enabled: bool,
) -> Option<f32> {
    let mut out = None;
    let editing_id = id.with("buf");
    let font = theme::mono_medium(34.0);
    let shown = if enabled {
        format!("{:.d$}", value, d = q.decimals)
    } else {
        "—".to_owned()
    };
    let mut buf: String = ui
        .data(|d| d.get_temp(editing_id))
        .unwrap_or_else(|| shown.clone());
    let frame = Frame::new()
        .fill(FIELD)
        .stroke(Stroke::new(1.0, RULE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 6));
    let inner = frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            let unit_w = 22.0;
            let te = egui::TextEdit::singleline(&mut buf)
                .id(id)
                .font(font.clone())
                .frame(Frame::NONE)
                .text_color(if enabled { INK } else { MUTED })
                .desired_width(ui.available_width() - unit_w)
                .align(Align2::RIGHT_CENTER);
            let r = ui.add_enabled(enabled, te);
            ui.label(
                egui::RichText::new(q.unit)
                    .font(theme::label(16.0))
                    .color(MUTED),
            );
            r
        })
        .inner
    });
    let r = inner.inner;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(editing_id, buf.clone()));
    } else if r.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(editing_id));
        let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
        // Only an edit counts: leaving the field untouched sends nothing.
        if !cancelled
            && buf != shown
            && let Some(v) = parse_number(&buf)
        {
            out = Some(v.clamp(0.0, max));
        }
    } else {
        ui.data_mut(|d| d.remove::<String>(editing_id));
    }
    if enabled && r.has_focus() {
        let dy: f32 = ui.input(|i| {
            i.raw
                .events
                .iter()
                .map(|e| {
                    if let egui::Event::MouseWheel { delta, .. } = e {
                        delta.y
                    } else {
                        0.0
                    }
                })
                .sum()
        });
        if dy != 0.0 {
            let fine = ui.input(|i| i.modifiers.shift);
            let s = if fine { step / 10.0 } else { step };
            let base = parse_number(&buf).unwrap_or(value);
            let v = (base + dy.signum() * s).clamp(0.0, max);
            let text = format!("{:.d$}", v, d = q.decimals);
            ui.data_mut(|d| d.insert_temp(editing_id, text));
            out = Some(v);
        }
    }
    if r.has_focus() {
        ui.painter().rect_stroke(
            inner.response.rect,
            CornerRadius::same(8),
            Stroke::new(1.0, AMBER),
            egui::StrokeKind::Inside,
        );
    }
    out
}

/// The output switch: a wide key that is lit while the output is on.
pub fn output_key(ui: &mut Ui, on: bool, label: &str, state: &str, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        vec2(ui.available_width(), 64.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter();
    let hovered = resp.hovered() && enabled;
    let (fill, stroke, text) = if on {
        (
            if hovered {
                Color32::from_rgb(0xFF, 0xC0, 0x5E)
            } else {
                AMBER
            },
            AMBER,
            Color32::from_rgb(0x1A, 0x12, 0x04),
        )
    } else {
        (
            if hovered {
                Color32::from_rgb(0x2C, 0x32, 0x39)
            } else {
                Color32::from_rgb(0x24, 0x29, 0x2F)
            },
            if hovered {
                Color32::from_rgb(0x4A, 0x52, 0x5C)
            } else {
                RULE
            },
            if enabled { INK } else { FAINT },
        )
    };
    p.rect(
        rect,
        CornerRadius::same(10),
        fill,
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    p.text(
        pos2(rect.left() + 22.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::label_strong(19.0),
        text,
    );
    // The lamp: a ring when off, a filled disc when on.
    let lamp = pos2(rect.right() - 30.0, rect.center().y);
    if on {
        p.circle_filled(lamp, 8.0, text);
    } else {
        p.circle_stroke(
            lamp,
            7.0,
            Stroke::new(1.5, if enabled { MUTED } else { FAINT }),
        );
    }
    p.text(
        pos2(lamp.x - 22.0, rect.center().y),
        Align2::RIGHT_CENTER,
        state,
        theme::label(16.0),
        if on { text } else { MUTED },
    );
    if resp.has_focus() {
        p.rect_stroke(
            rect.expand(3.0),
            CornerRadius::same(12),
            Stroke::new(1.0, AMBER),
            egui::StrokeKind::Outside,
        );
    }
    resp
}

/// One memory slot: name and stored values; lit when it matches the setpoints.
pub fn memory_key(
    ui: &mut Ui,
    size: Vec2,
    n: usize,
    v: f32,
    a: f32,
    active: bool,
    enabled: bool,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter();
    let hovered = resp.hovered() && enabled;
    let fill = if hovered {
        Color32::from_rgb(0x2A, 0x30, 0x37)
    } else {
        Color32::from_rgb(0x22, 0x27, 0x2D)
    };
    let stroke = if active { AMBER } else { RULE };
    p.rect(
        rect,
        CornerRadius::same(8),
        fill,
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    let left = rect.left() + 12.0;
    let mid = rect.center().y;
    p.text(
        pos2(left, mid),
        Align2::LEFT_CENTER,
        format!("M{n}"),
        theme::label_strong(14.0),
        if active { AMBER } else { MUTED },
    );
    let ink = if enabled { INK } else { FAINT };
    let right = rect.right() - 12.0;
    p.text(
        pos2(right, mid + 1.0),
        Align2::RIGHT_BOTTOM,
        format!("{v:.2} V"),
        theme::mono(13.5),
        ink,
    );
    p.text(
        pos2(right, mid + 1.0),
        Align2::RIGHT_TOP,
        format!("{a:.3} A"),
        theme::mono(13.5),
        if enabled { MUTED } else { FAINT },
    );
    resp
}

/// A tab strip: the selected tab in ink over an amber rule.
pub fn tabs<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, items: &[(T, String)]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 26.0;
        for (value, text) in items {
            let selected = *current == *value;
            let galley = ui
                .painter()
                .layout_no_wrap(text.clone(), theme::label_strong(16.0), INK);
            let (rect, resp) =
                ui.allocate_exact_size(galley.size() + vec2(0.0, 14.0), Sense::click());
            let color = if selected || resp.hovered() {
                INK
            } else {
                MUTED
            };
            ui.painter().galley(rect.left_top(), galley, color);
            if selected {
                let y = rect.bottom() - 2.0;
                ui.painter().line_segment(
                    [pos2(rect.left(), y), pos2(rect.right(), y)],
                    Stroke::new(2.0, AMBER),
                );
            }
            if resp.clicked() {
                *current = *value;
            }
        }
    });
}

/// A small status lamp.
pub fn lamp(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

/// Label in muted ink followed by a monospace value.
pub fn stat(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    ui.label(
        egui::RichText::new(label)
            .font(theme::label(13.5))
            .color(MUTED),
    );
    ui.label(
        egui::RichText::new(value)
            .font(theme::mono(13.5))
            .color(color),
    );
}

/// A hairline between groups.
pub fn rule(ui: &mut Ui, vertical: bool) {
    let r = ui.available_rect_before_wrap();
    if vertical {
        let (rect, _) = ui.allocate_exact_size(vec2(1.0, 18.0), Sense::hover());
        ui.painter()
            .vline(rect.center().x, rect.y_range(), Stroke::new(1.0, RULE));
    } else {
        let (rect, _) = ui.allocate_exact_size(vec2(r.width(), 1.0), Sense::hover());
        ui.painter()
            .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, RULE));
    }
}

/// A typed number: a decimal comma is accepted, and anything that is not a
/// finite number ("nan", "inf") is refused.
pub fn parse_number(text: &str) -> Option<f32> {
    text.trim()
        .replace(',', ".")
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}
