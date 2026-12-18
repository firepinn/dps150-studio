// SPDX-License-Identifier: GPL-3.0-only
//! The look: graphite surfaces, one lit colour (VFD amber) for what is live or
//! energised, IBM Plex Mono for numbers and IBM Plex Sans Condensed for words.

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Visuals,
};

/// The window behind everything.
pub const CANVAS: Color32 = Color32::from_rgb(0x15, 0x18, 0x1C);
/// Panels and fields sit one step up.
pub const PANEL: Color32 = Color32::from_rgb(0x1C, 0x20, 0x25);
pub const FIELD: Color32 = Color32::from_rgb(0x11, 0x13, 0x16);
pub const RULE: Color32 = Color32::from_rgb(0x2A, 0x30, 0x37);
pub const INK: Color32 = Color32::from_rgb(0xE4, 0xE7, 0xEB);
pub const MUTED: Color32 = Color32::from_rgb(0x8C, 0x96, 0xA0);
pub const FAINT: Color32 = Color32::from_rgb(0x5A, 0x63, 0x6C);
/// The lit colour: live readouts, the energised output.
pub const AMBER: Color32 = Color32::from_rgb(0xFF, 0xB1, 0x3B);
/// The unused leading digit positions of a readout.
pub const GHOST: Color32 = Color32::from_rgba_premultiplied(0x1F, 0x16, 0x07, 0x1F);
/// Only for a tripped protection.
pub const FAULT: Color32 = Color32::from_rgb(0xFF, 0x5F, 0x57);
/// The current curve of the trace: a second hue the eye can tell from amber.
pub const COOL: Color32 = Color32::from_rgb(0x7F, 0xC8, 0xD8);

pub const READOUT: &str = "readout";
pub const MONO_MEDIUM: &str = "mono-medium";
pub const LABEL_STRONG: &str = "label-strong";

const CJK: &str = "cjk";

pub fn readout(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(READOUT.into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn mono_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MONO_MEDIUM.into()))
}

pub fn label(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn label_strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(LABEL_STRONG.into()))
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(
        &mut fonts,
        "plex-mono-light",
        include_bytes!("../assets/fonts/IBMPlexMono-Light.ttf"),
    );
    add(
        &mut fonts,
        "plex-mono",
        include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    );
    add(
        &mut fonts,
        "plex-mono-medium",
        include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"),
    );
    add(
        &mut fonts,
        "plex-cond",
        include_bytes!("../assets/fonts/IBMPlexSansCondensed-Regular.ttf"),
    );
    add(
        &mut fonts,
        "plex-cond-semibold",
        include_bytes!("../assets/fonts/IBMPlexSansCondensed-SemiBold.ttf"),
    );
    add(
        &mut fonts,
        CJK,
        include_bytes!("../assets/fonts/NotoSansCJKsc-Regular.otf"),
    );
    let fam = |fonts: &mut FontDefinitions, family: FontFamily, first: &str| {
        fonts
            .families
            .insert(family, vec![first.into(), CJK.into()]);
    };
    fam(&mut fonts, FontFamily::Proportional, "plex-cond");
    fam(&mut fonts, FontFamily::Monospace, "plex-mono");
    fam(
        &mut fonts,
        FontFamily::Name(READOUT.into()),
        "plex-mono-light",
    );
    fam(
        &mut fonts,
        FontFamily::Name(MONO_MEDIUM.into()),
        "plex-mono-medium",
    );
    fam(
        &mut fonts,
        FontFamily::Name(LABEL_STRONG.into()),
        "plex-cond-semibold",
    );
    ctx.set_fonts(fonts);

    ctx.global_style_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, label(12.0)),
            (TextStyle::Body, label(14.5)),
            (TextStyle::Button, label(14.5)),
            (TextStyle::Heading, label_strong(17.0)),
            (TextStyle::Monospace, mono(14.0)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(14.0, 6.0);
        style.spacing.interact_size = egui::vec2(40.0, 30.0);
        style.spacing.combo_width = 120.0;
        style.visuals = visuals();
    });
}

fn visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.panel_fill = CANVAS;
    v.window_fill = PANEL;
    v.extreme_bg_color = FIELD;
    v.faint_bg_color = PANEL;
    v.override_text_color = Some(INK);
    v.hyperlink_color = AMBER;
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0xB1, 0x3B, 60);
    v.selection.stroke = Stroke::new(1.0, AMBER);
    v.window_stroke = Stroke::new(1.0, RULE);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = egui::Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(140),
    };
    v.popup_shadow = egui::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    let radius = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, RULE);
    w.noninteractive.fg_stroke = Stroke::new(1.0, MUTED);
    w.noninteractive.corner_radius = radius;
    w.inactive.bg_fill = Color32::from_rgb(0x24, 0x29, 0x2F);
    w.inactive.weak_bg_fill = Color32::from_rgb(0x24, 0x29, 0x2F);
    w.inactive.bg_stroke = Stroke::new(1.0, RULE);
    w.inactive.fg_stroke = Stroke::new(1.0, INK);
    w.inactive.corner_radius = radius;
    w.hovered.bg_fill = Color32::from_rgb(0x2C, 0x32, 0x39);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x2C, 0x32, 0x39);
    w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x3D, 0x45, 0x4E));
    w.hovered.fg_stroke = Stroke::new(1.0, INK);
    w.hovered.corner_radius = radius;
    w.active.bg_fill = Color32::from_rgb(0x33, 0x3A, 0x42);
    w.active.weak_bg_fill = Color32::from_rgb(0x33, 0x3A, 0x42);
    w.active.bg_stroke = Stroke::new(1.0, AMBER);
    w.active.fg_stroke = Stroke::new(1.0, INK);
    w.active.corner_radius = radius;
    w.open = w.active;
    v
}
