// SPDX-License-Identifier: GPL-3.0-only
//! DPS150 Studio: desktop control for the FNIRSI DPS-150 bench power supply.
//! An independent project, not made or endorsed by FNIRSI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

rust_i18n::i18n!("locales", fallback = "en");

mod app;
mod device;
mod export;
mod licenses;
mod serial;
mod theme;
mod update;
mod widgets;

#[cfg(test)]
mod tests;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Window class / Wayland app id; the .desktop file and icon carry this name.
pub const APP_ID: &str = "dps150-studio";

/// The name shown to people.
pub const NAME: &str = "DPS150 Studio";

pub const AUTHOR: &str = "firepinn";
pub const COPYRIGHT_YEAR: &str = "2026";
pub const SOURCE_URL: &str = "https://github.com/firepinn/dps150-studio";
pub const SOURCE_LABEL: &str = "github.com/firepinn/dps150-studio";

/// The languages the app speaks, by locale code, with their own names.
pub const LANGUAGES: [(&str, &str); 7] = [
    ("en", "English"),
    ("zh-CN", "中文"),
    ("de", "Deutsch"),
    ("ru", "Русский"),
    ("pt", "Português"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

/// The system's language if the app speaks it, else English.
pub fn system_language() -> &'static str {
    language_for(&sys_locale::get_locale().unwrap_or_default())
}

/// "de-BE", "pt_BR.UTF-8", "zh-Hans-CN" → the app's locale code.
pub fn language_for(tag: &str) -> &'static str {
    let tag = tag.to_ascii_lowercase();
    match tag.split(['-', '_', '.', '@']).next().unwrap_or("") {
        "zh" => "zh-CN",
        "de" => "de",
        "ru" => "ru",
        "pt" => "pt",
        "ja" => "ja",
        "ko" => "ko",
        _ => "en",
    }
}

fn icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/icon/icon-256.png"))
        .expect("embedded icon")
        .to_rgba8();
    egui::IconData {
        width: img.width(),
        height: img.height(),
        rgba: img.into_raw(),
    }
}

fn main() -> eframe::Result {
    let viewport = egui::ViewportBuilder::default()
        .with_title(NAME)
        .with_app_id(APP_ID)
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([1000.0, 720.0])
        .with_icon(icon());
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        APP_ID,
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(app::App::new(cc)))
        }),
    )
}
