// SPDX-License-Identifier: GPL-3.0-only
//! The window: connection bar, readouts and setpoints, the trace, sweep and
//! sequence tabs, the status line and the settings sheet.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dps150_device::control::Request;
use dps150_device::endpoint::{self, Endpoint, Event};
use dps150_device::{Device, Limit, Link, Notice, SeqState, Step, SweepPlan, Trip, Waker};
use dps150_protocol::BAUD_RATES;
use egui::{
    Align, Align2, Color32, CornerRadius, DragValue, Frame, Id, Key, Layout, Margin, RichText,
    Stroke, Ui, vec2,
};
use egui_extras::{Column, TableBuilder};
use egui_plot::{HLine, HoverPosition, Line, LineStyle, Plot, PlotPoints};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use crate::theme::{self, AMBER, CANVAS, COOL, FAINT, FAULT, FIELD, INK, MUTED, RULE};
use crate::update::{self, Updater};
use crate::widgets::{self, AMPS, Lit, Reading, VOLTS, WATTS};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tab {
    Trace,
    Sweep,
    Sequence,
}

/// What the app remembers between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub port: String,
    pub baud: u32,
    /// None follows the system.
    pub language: Option<String>,
    pub vsweep: SweepPlan,
    pub asweep: SweepPlan,
    pub steps: Vec<Step>,
    pub loops: u32,
    pub from: usize,
    pub to: usize,
    pub tab: Tab,
    /// Ask GitHub for a newer release once a day.
    pub check_updates: bool,
    /// When that was last done, in seconds since 1970.
    pub last_update_check: u64,
    /// Let programs on this computer, such as AI agents through `dps150-studio mcp`,
    /// drive the device while the window has it open.
    pub agent_control: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            port: String::new(),
            baud: 115_200,
            language: None,
            vsweep: SweepPlan {
                hold: 1.0,
                start: 1.0,
                stop: 12.0,
                step: 0.5,
                dwell: 1.0,
            },
            asweep: SweepPlan {
                hold: 5.0,
                start: 0.1,
                stop: 1.0,
                step: 0.1,
                dwell: 1.0,
            },
            // A starting table: step n at n volts, 1 A, 1 s.
            steps: (1..=10)
                .map(|i| Step {
                    v: i as f32,
                    a: 1.0,
                    secs: 1.0,
                })
                .collect(),
            loops: 1,
            from: 1,
            to: 10,
            tab: Tab::Trace,
            check_updates: true,
            last_update_check: 0,
            agent_control: true,
        }
    }
}

struct Toast {
    text: String,
    fault: bool,
    at: Instant,
}

pub struct App {
    pub dev: Device,
    pub s: Settings,
    pub ports: Vec<String>,
    pub settings_open: bool,
    /// Asking before restarting the device into its update mode.
    pub confirm_update: bool,
    /// The license list shown in the settings sheet in place of the settings.
    pub licenses_open: bool,
    pub updater: Updater,
    /// Open the settings sheet at its About section.
    pub show_about: bool,
    /// Start the installed update once the window has closed.
    restart: bool,
    toasts: Vec<Toast>,
    follow: bool,
    agents: Agents,
}

/// The control endpoint other programs drive the device through.
#[derive(Default)]
struct Agents {
    /// Where to announce it; none in tests, which then run without it.
    file: Option<PathBuf>,
    wake: Option<Waker>,
    endpoint: Option<Endpoint>,
    /// Why it could not start; cleared when the setting is switched off.
    error: Option<String>,
    /// The programs connected, by the name they gave.
    attached: Vec<String>,
}

fn trip_name(t: Trip) -> Cow<'static, str> {
    match t {
        Trip::None => t!("trip.none"),
        Trip::Ovp => t!("trip.ovp"),
        Trip::Ocp => t!("trip.ocp"),
        Trip::Opp => t!("trip.opp"),
        Trip::Otp => t!("trip.otp"),
        Trip::Lvp => t!("trip.lvp"),
        Trip::Rep => t!("trip.rep"),
    }
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text.into()).color(MUTED)
}

fn heading(text: impl Into<String>) -> RichText {
    RichText::new(text.into())
        .font(theme::label_strong(15.5))
        .color(INK)
}

/// A button drawn as the screen's one primary action.
fn primary(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(text.into())
            .font(theme::label_strong(14.5))
            .color(Color32::from_rgb(0x1A, 0x12, 0x04)),
    )
    .fill(AMBER)
    .stroke(Stroke::NONE)
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> App {
        let s: Settings = cc
            .storage
            .and_then(|st| eframe::get_value(st, eframe::APP_KEY))
            .unwrap_or_default();
        let mut app = App::with(Some(cc.egui_ctx.clone()), s);
        app.agents.file = endpoint::default_discovery_path();
        app.sync_agents();
        app.daily_update_check(&cc.egui_ctx);
        app
    }

    fn daily_update_check(&mut self, ctx: &egui::Context) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let due = now.saturating_sub(self.s.last_update_check) >= update::CHECK_EVERY.as_secs();
        if self.s.check_updates && due {
            self.s.last_update_check = now;
            self.updater.check(ctx);
        }
    }

    pub fn with(ctx: Option<egui::Context>, s: Settings) -> App {
        rust_i18n::set_locale(
            s.language
                .as_deref()
                .unwrap_or_else(|| crate::system_language()),
        );
        let wake: Option<Waker> = ctx.map(|c| -> Waker { Arc::new(move || c.request_repaint()) });
        let mut app = App {
            dev: Device::new(wake.clone()),
            s,
            ports: Vec::new(),
            settings_open: false,
            confirm_update: false,
            licenses_open: false,
            updater: Updater::new(),
            show_about: false,
            restart: false,
            toasts: Vec::new(),
            follow: true,
            agents: Agents {
                wake,
                ..Default::default()
            },
        };
        app.refresh_ports();
        app
    }

    fn refresh_ports(&mut self) {
        self.ports = Device::ports();
        // A remembered port that is gone gives way to the first one found; a
        // path the list does not show (a /dev/serial/by-id link) is kept.
        let exists = !self.s.port.is_empty() && std::path::Path::new(&self.s.port).exists();
        if !self.ports.contains(&self.s.port)
            && !exists
            && let Some(first) = self.ports.first()
        {
            self.s.port = first.clone();
        }
    }

    /// Starts or stops the control endpoint to follow the setting.
    fn sync_agents(&mut self) {
        let a = &mut self.agents;
        if !self.s.agent_control {
            a.endpoint = None;
            a.error = None;
            a.attached.clear();
            return;
        }
        let Some(file) = &a.file else { return };
        if a.endpoint.is_some() || a.error.is_some() {
            return;
        }
        let server = format!("{} {}", crate::NAME, crate::VERSION);
        match Endpoint::start(file, &server, a.wake.clone()) {
            Ok(e) => a.endpoint = Some(e),
            Err(e) => a.error = Some(e.to_string()),
        }
    }

    /// Carries out what connected programs asked for.
    fn serve_agents(&mut self) {
        self.sync_agents();
        let Some(endpoint) = &self.agents.endpoint else {
            return;
        };
        for event in endpoint.serve(&mut self.dev) {
            match event {
                Event::Attached { client } => {
                    self.toast(t!("agents.note_attached", client = client), false);
                    self.agents.attached.push(client);
                }
                Event::Detached { client } => {
                    if let Some(i) = self.agents.attached.iter().position(|c| *c == client) {
                        self.agents.attached.remove(i);
                    }
                    self.toast(t!("agents.note_detached", client = client), false);
                }
                // The connection bar shows the port an agent connected to.
                Event::Handled(Request::Connect { port, baud }) if self.dev.port_name() == port => {
                    self.s.port = port;
                    self.s.baud = baud;
                }
                Event::Handled(_) => {}
            }
        }
    }

    fn toast(&mut self, text: impl Into<String>, fault: bool) {
        self.toasts.push(Toast {
            text: text.into(),
            fault,
            at: Instant::now(),
        });
    }

    fn online_or_say(&mut self) -> bool {
        let on = self.dev.online();
        if !on {
            self.toast(t!("note.offline"), false);
        }
        on
    }

    /// One frame of the whole window.
    pub fn frame(&mut self, ui: &mut Ui) {
        let steps = self.s.steps.clone();
        self.dev.tick(&steps);
        self.serve_agents();
        self.take_notices();
        self.updater.poll();
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.key_pressed(Key::F12))
            && ctx.memory(|m| m.focused().is_none())
            && self.online_or_say()
        {
            let on = self.dev.r.output;
            self.dev.set_output(!on);
        }

        egui::Panel::top("connection")
            .frame(Frame::new().fill(CANVAS).inner_margin(Margin {
                left: 22,
                right: 22,
                top: 12,
                bottom: 12,
            }))
            .show(ui, |ui| self.connection_bar(ui));
        egui::Panel::bottom("status")
            .frame(Frame::new().fill(CANVAS).inner_margin(Margin {
                left: 22,
                right: 22,
                top: 8,
                bottom: 9,
            }))
            .show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(CANVAS).inner_margin(Margin {
                left: 22,
                right: 22,
                top: 18,
                bottom: 16,
            }))
            .show(ui, |ui| self.main_area(ui));

        if self.settings_open {
            self.settings_sheet(&ctx);
        }
        if self.confirm_update {
            self.confirm_update_mode(&ctx);
        }
        self.show_toasts(&ctx);
        ctx.request_repaint_after(self.dev.next_wakeup().min(Duration::from_millis(500)));
    }

    fn take_notices(&mut self) {
        while let Some(n) = self.dev.notices.pop_front() {
            let port = self.dev.port_name().to_owned();
            match n {
                Notice::Connected => self.toast(t!("note.connected", model = "DPS-150"), false),
                Notice::ConnectFailed => self.toast(t!("note.failed", port = port), true),
                Notice::PortLost => self.toast(t!("note.lost", port = port), true),
                Notice::Tripped(trip) => {
                    self.toast(t!("note.tripped", trip = trip_name(trip)), true)
                }
                Notice::TripCleared => self.toast(t!("note.cleared"), false),
                Notice::SweepDone => self.toast(t!("note.sweep_done"), false),
                Notice::SequenceDone => self.toast(t!("note.seq_done"), false),
                Notice::RecordingFull => self.toast(t!("note.recording_full"), true),
            }
        }
    }

    // ------------------------------------------------------------------ bars

    fn connection_bar(&mut self, ui: &mut Ui) {
        let offline = self.dev.link == Link::Offline;
        let (lamp, sub) = match self.dev.link {
            Link::Online => (
                INK,
                self.dev.r.firmware.as_ref().map_or(String::new(), |fw| {
                    t!("conn.firmware", fw = fw).into_owned()
                }),
            ),
            Link::Probing { .. } => (MUTED, t!("conn.connecting").into_owned()),
            Link::Offline => (FAINT, t!("conn.offline").into_owned()),
        };
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t!("settings.open")).clicked() {
                    self.settings_open = true;
                }
                ui.add_space(14.0);
                widgets::rule(ui, true);
                ui.add_space(14.0);
                match self.dev.link {
                    Link::Online => {
                        if ui.button(t!("conn.disconnect")).clicked() {
                            self.dev.disconnect();
                        }
                    }
                    Link::Probing { .. } => {
                        ui.add_enabled(false, egui::Button::new(t!("conn.connecting")));
                    }
                    Link::Offline => {
                        let can = !self.s.port.is_empty();
                        if ui.add_enabled(can, primary(t!("conn.connect"))).clicked() {
                            let (p, b) = (self.s.port.clone(), self.s.baud);
                            self.dev.connect(&p, b);
                        }
                    }
                }
                ui.add_space(6.0);
                ui.add_enabled_ui(offline, |ui| {
                    egui::ComboBox::from_id_salt("baud")
                        .width(92.0)
                        .selected_text(self.s.baud.to_string())
                        .show_ui(ui, |ui| {
                            for b in BAUD_RATES {
                                ui.selectable_value(&mut self.s.baud, b, b.to_string());
                            }
                        });
                });
                ui.label(muted(t!("conn.speed")));
                ui.add_space(6.0);
                let shown = if self.s.port.is_empty() {
                    t!("conn.no_ports").into_owned()
                } else {
                    self.s.port.clone()
                };
                let mut picked = None;
                let combo = ui.add_enabled_ui(offline, |ui| {
                    egui::ComboBox::from_id_salt("port")
                        .width(170.0)
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            if self.ports.is_empty() {
                                ui.label(muted(t!("conn.no_ports")));
                            }
                            for p in &self.ports {
                                if ui.selectable_label(*p == self.s.port, p.as_str()).clicked() {
                                    picked = Some(p.clone());
                                }
                            }
                        })
                });
                // Opening the list looks for ports again.
                if combo.inner.response.clicked() {
                    self.refresh_ports();
                }
                if let Some(p) = picked {
                    self.s.port = p;
                }
                ui.label(muted(t!("conn.port")));
                // The name and state take what is left, and shorten first.
                ui.add_space(16.0);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(
                        RichText::new(crate::NAME)
                            .font(theme::label_strong(21.0))
                            .color(INK),
                    );
                    ui.add_space(6.0);
                    widgets::lamp(ui, lamp);
                    ui.add(egui::Label::new(muted(sub)).truncate());
                });
            });
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let on = self.dev.online();
        let r = &self.dev.r;
        let val = |v: f32, d: usize, unit: &str| {
            if on {
                format!("{v:.d$} {unit}")
            } else {
                "–".to_owned()
            }
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            widgets::stat(ui, &t!("stat.input"), &val(r.input_v, 2, "V"), INK);
            ui.add_space(10.0);
            widgets::rule(ui, true);
            ui.add_space(10.0);
            widgets::stat(ui, &t!("stat.temp"), &val(r.temp_c, 1, "°C"), INK);
            ui.add_space(10.0);
            widgets::rule(ui, true);
            ui.add_space(10.0);
            widgets::stat(ui, &t!("stat.capacity"), &val(r.amp_hours, 3, "Ah"), INK);
            ui.add_space(4.0);
            widgets::stat(ui, &t!("stat.energy"), &val(r.watt_hours, 3, "Wh"), INK);
            if on {
                ui.label(
                    RichText::new(if r.metering {
                        t!("stat.counting")
                    } else {
                        t!("stat.paused")
                    })
                    .font(theme::label(12.5))
                    .color(FAINT),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(client) = self.agents.attached.first() {
                    ui.label(
                        RichText::new(t!("agents.badge"))
                            .font(theme::label_strong(12.5))
                            .color(AMBER),
                    )
                    .on_hover_text(client.as_str());
                    ui.add_space(10.0);
                    widgets::rule(ui, true);
                    ui.add_space(10.0);
                }
                if let update::State::Available { version } = &self.updater.state {
                    let badge = egui::Button::new(
                        RichText::new(t!("upd.badge", version = version))
                            .font(theme::label_strong(12.5))
                            .color(AMBER),
                    )
                    .frame(false);
                    if ui.add(badge).clicked() {
                        self.settings_open = true;
                        self.show_about = true;
                    }
                    ui.add_space(10.0);
                    widgets::rule(ui, true);
                    ui.add_space(10.0);
                }
                let tripped = r.trip != Trip::None;
                let (text, color) = if !on {
                    ("–".to_owned(), MUTED)
                } else if tripped {
                    (trip_name(r.trip).into_owned(), FAULT)
                } else {
                    (t!("trip.none").into_owned(), INK)
                };
                ui.label(
                    RichText::new(text)
                        .font(theme::label_strong(13.5))
                        .color(color),
                );
                if tripped && on {
                    widgets::lamp(ui, FAULT);
                }
                ui.label(
                    RichText::new(t!("stat.protection"))
                        .font(theme::label(13.5))
                        .color(MUTED),
                );
            });
        });
    }

    // ------------------------------------------------------------------ main

    fn main_area(&mut self, ui: &mut Ui) {
        let full = ui.available_size();
        let gap = 16.0;
        let top_h = (full.y * 0.56).clamp(372.0, 540.0);
        let right_w = (full.x * 0.40).clamp(420.0, 560.0);
        let left_w = full.x - right_w - gap;
        // Card chrome: 20 px margin and a 1 px stroke on each side.
        let chrome = 42.0;
        ui.allocate_ui_with_layout(
            vec2(full.x, top_h),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                widgets::card().show(ui, |ui| {
                    ui.set_width(left_w - chrome);
                    ui.set_height(top_h - chrome);
                    ui.vertical(|ui| self.readouts(ui));
                });
                widgets::card().show(ui, |ui| {
                    ui.set_width(right_w - chrome);
                    ui.set_height(top_h - chrome);
                    ui.vertical(|ui| self.controls(ui));
                });
            },
        );
        ui.add_space(gap);
        ui.horizontal(|ui| {
            let items = [
                (Tab::Trace, t!("tab.trace").into_owned()),
                (Tab::Sweep, t!("tab.sweep").into_owned()),
                (Tab::Sequence, t!("tab.sequence").into_owned()),
            ];
            widgets::tabs(ui, &mut self.s.tab, &items);
            if self.s.tab == Tab::Trace {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.trace_tools(ui)
                });
            }
        });
        ui.add_space(8.0);
        let rest = ui.available_size();
        widgets::card()
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(rest.x - 34.0);
                ui.set_height((rest.y - 34.0).max(80.0));
                match self.s.tab {
                    Tab::Trace => self.trace(ui),
                    Tab::Sweep => self.sweep(ui),
                    Tab::Sequence => self.sequence(ui),
                }
            });
    }

    fn readouts(&mut self, ui: &mut Ui) {
        let online = self.dev.online();
        let r = &self.dev.r;
        let lit = if !online {
            Lit::Dark
        } else if r.output {
            Lit::Live
        } else {
            Lit::Idle
        };
        let w = ui.available_width();
        let h = ui.available_height();
        let spacing = ui.spacing().item_spacing.y;
        let big_h = (h - 2.0 * (1.0 + 2.0 * spacing)) * 0.385;
        let small_h = h - 2.0 * big_h - 2.0 * (1.0 + 2.0 * spacing);
        let big = widgets::fit_size(w, 6, 170.0).min(big_h * 0.95);
        let small = (big * 0.5).min(small_h * 0.95);
        let cv = t!("mode.cv");
        let cc = t!("mode.cc");
        let (lv, la, lw) = (t!("read.voltage"), t!("read.current"), t!("read.power"));
        let row = |label, q, value, badge| Reading {
            label,
            q,
            value,
            badge,
        };
        widgets::readout(
            ui,
            big_h,
            big,
            lit,
            row(&lv, &VOLTS, r.out_v, (online && r.cv).then_some(&*cv)),
        );
        widgets::rule(ui, false);
        widgets::readout(
            ui,
            big_h,
            big,
            lit,
            row(&la, &AMPS, r.out_a, (online && !r.cv).then_some(&*cc)),
        );
        widgets::rule(ui, false);
        widgets::readout(ui, small_h, small, lit, row(&lw, &WATTS, r.out_w, None));
    }

    fn controls(&mut self, ui: &mut Ui) {
        let online = self.dev.online();
        let w = ui.available_width();
        let col = (w - 14.0) / 2.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.vertical(|ui| {
                ui.set_width(col);
                ui.label(heading(t!("set.voltage")));
                let r = &self.dev.r;
                if let Some(v) = widgets::setpoint(
                    ui,
                    Id::unique("set-v"),
                    r.set_v,
                    &VOLTS,
                    r.max_v,
                    0.1,
                    online,
                ) {
                    self.dev.set_voltage(v);
                }
                ui.label(
                    RichText::new(t!("set.max", value = format!("{:.2} V", self.dev.r.max_v)))
                        .font(theme::label(12.5))
                        .color(FAINT),
                );
            });
            ui.vertical(|ui| {
                ui.set_width(col);
                ui.label(heading(t!("set.current")));
                let r = &self.dev.r;
                if let Some(a) = widgets::setpoint(
                    ui,
                    Id::unique("set-a"),
                    r.set_a,
                    &AMPS,
                    r.max_a,
                    0.01,
                    online,
                ) {
                    self.dev.set_current(a);
                }
                ui.label(
                    RichText::new(t!("set.max", value = format!("{:.3} A", self.dev.r.max_a)))
                        .font(theme::label(12.5))
                        .color(FAINT),
                );
            });
        })
        .response
        .on_hover_text(t!("set.hint"));
        ui.add_space(12.0);
        let on = online && self.dev.r.output;
        let state = if on {
            t!("output.on")
        } else {
            t!("output.off")
        };
        let key = widgets::output_key(ui, on, &t!("output.label"), &state, true)
            .on_hover_text(t!("output.hint"));
        if key.clicked() && self.online_or_say() {
            self.dev.set_output(!on);
        }
        ui.add_space(14.0);
        ui.label(heading(t!("mem.title")))
            .on_hover_text(t!("mem.hint"));
        let gap = 8.0;
        let key_w = (w - 2.0 * gap) / 3.0;
        let key_h = ((ui.available_height() - gap) / 2.0).clamp(40.0, 56.0);
        for row in 0..2 {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for c in 0..3 {
                    let id = row * 3 + c + 1;
                    let r = &self.dev.r;
                    let (v, a) = r.presets[id - 1];
                    let active =
                        online && (v - r.set_v).abs() < 0.005 && (a - r.set_a).abs() < 0.0005;
                    let resp =
                        widgets::memory_key(ui, vec2(key_w, key_h), id, v, a, active, online)
                            .on_hover_text(t!("mem.hint"));
                    if resp.clicked() {
                        self.dev.recall_preset(id);
                    }
                    resp.context_menu(|ui| {
                        if ui.button(t!("mem.save", n = id)).clicked() {
                            let (v, a) = (self.dev.r.set_v, self.dev.r.set_a);
                            self.dev.store_preset(id, v, a);
                            ui.close();
                        }
                    });
                }
            });
            ui.add_space(gap - ui.spacing().item_spacing.y);
        }
    }

    // ------------------------------------------------------------------ trace

    fn trace_tools(&mut self, ui: &mut Ui) {
        ui.checkbox(&mut self.follow, t!("trace.follow"));
        if ui.button(t!("trace.clear")).clicked() {
            self.dev.clear_trace();
        }
        if ui
            .add_enabled(
                !self.dev.records.is_empty(),
                egui::Button::new(t!("trace.export")),
            )
            .clicked()
        {
            self.export();
        }
        let rec = self.dev.recording;
        let label = if rec {
            t!("trace.stop")
        } else {
            t!("trace.record")
        };
        let b = egui::Button::new(RichText::new(label).color(if rec { AMBER } else { INK }))
            .stroke(Stroke::new(1.0, if rec { AMBER } else { RULE }));
        if ui.add(b).clicked() {
            self.dev.set_recording(!rec);
        }
        if rec || !self.dev.records.is_empty() {
            ui.label(
                RichText::new(t!("trace.rows", n = self.dev.records.len()))
                    .font(theme::label(13.0))
                    .color(MUTED),
            );
        }
    }

    fn trace(&mut self, ui: &mut Ui) {
        if self.dev.trace.is_empty() {
            ui.centered_and_justified(|ui| ui.label(muted(t!("trace.empty"))));
            return;
        }
        let volts: Vec<[f64; 2]> = self
            .dev
            .trace
            .iter()
            .map(|s| [s.t, f64::from(s.v)])
            .collect();
        let amps: Vec<[f64; 2]> = self
            .dev
            .trace
            .iter()
            .map(|s| [s.t, f64::from(s.a)])
            .collect();
        let end = volts.last().map_or(0.0, |p| p[0]);
        let window = 60.0;
        let link = Id::unique("trace-link");
        let h = (ui.available_height() - 8.0) / 2.0;
        let follow = self.follow;
        let mut user_moved = false;
        let plot = |id: &str, unit: &'static str, decimals: usize, bottom: bool, ceiling: f32| {
            let p = Plot::new(id.to_owned())
                .height(if bottom { h + 8.0 } else { h - 8.0 })
                .link_axis(link, [true, false])
                .link_cursor(link, [true, false])
                .show_background(false)
                .grid_color(Color32::from_rgb(0x4A, 0x53, 0x5C))
                .grid_spacing(24.0..=320.0)
                .grid_fade(0.8)
                .allow_scroll(false)
                .allow_zoom([true, false])
                .allow_drag([true, false])
                .allow_boxed_zoom(false)
                .auto_bounds([!follow, true])
                .include_y(0.0)
                .include_y(f64::from(ceiling) * 1.15)
                .y_axis_min_width(64.0)
                .y_axis_formatter(move |m, _| {
                    format!("{:.d$} {unit}", m.value, d = decimals.min(2))
                })
                .label_formatter(move |pos| {
                    let p = match pos {
                        HoverPosition::NearDataPoint { position, .. }
                        | HoverPosition::Elsewhere { position } => position,
                    };
                    Some(format!("{:.1} s\n{:.d$} {unit}", p.x, p.y, d = decimals))
                })
                .cursor_color(MUTED);
            if bottom {
                p.x_axis_formatter(|m, _| format!("{:.0} s", m.value))
            } else {
                p.show_axes([false, true])
            }
        };
        let v_line = Line::new(t!("read.voltage"), PlotPoints::from(volts))
            .color(AMBER)
            .width(1.6);
        let a_line = Line::new(t!("read.current"), PlotPoints::from(amps))
            .color(COOL)
            .width(1.6);
        let (set_v, set_a) = (self.dev.r.set_v, self.dev.r.set_a);
        let limit = |name: Cow<'static, str>, y: f32, color: Color32| {
            HLine::new(name, y)
                .color(color.gamma_multiply(0.45))
                .width(1.0)
                .style(LineStyle::dashed_loose())
        };
        let top = plot("trace-v", "V", 2, false, set_v).show(ui, |pu| {
            if follow {
                pu.set_plot_bounds_x((end - window).max(0.0)..=end.max(window).max(end));
            }
            pu.hline(limit(t!("set.voltage"), set_v, AMBER));
            pu.line(v_line);
        });
        ui.add_space(8.0);
        let bottom = plot("trace-a", "A", 3, true, set_a).show(ui, |pu| {
            if follow {
                pu.set_plot_bounds_x((end - window).max(0.0)..=end.max(window).max(end));
            }
            pu.hline(limit(t!("set.current"), set_a, COOL));
            pu.line(a_line);
        });
        user_moved |= top.response.dragged() || bottom.response.dragged();
        if user_moved {
            self.follow = false;
        }
    }

    fn export(&mut self) {
        let name = format!(
            "{}-{}.xlsx",
            t!("rec.file"),
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Excel", &["xlsx"])
            .set_file_name(&name)
            .save_file()
        else {
            return;
        };
        let header = [
            t!("rec.time"),
            t!("rec.voltage"),
            t!("rec.current"),
            t!("rec.output"),
            t!("rec.mode"),
            t!("rec.protection"),
        ]
        .map(|c| c.into_owned());
        let rows: Vec<crate::export::Row> = self
            .dev
            .records
            .iter()
            .map(|r| crate::export::Row {
                time: r.time.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
                v: (f64::from(r.v) * 100.0).round() / 100.0,
                a: (f64::from(r.a) * 1000.0).round() / 1000.0,
                output: if r.output {
                    t!("output.on")
                } else {
                    t!("output.off")
                }
                .into_owned(),
                mode: if r.cv { t!("mode.cv") } else { t!("mode.cc") }.into_owned(),
                protection: trip_name(r.trip).into_owned(),
            })
            .collect();
        let file = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        match crate::export::write_xlsx(&path, &header, &rows) {
            Ok(()) => self.toast(t!("note.saved", file = file), false),
            Err(e) => self.toast(
                t!("note.save_failed", file = file, error = e.to_string()),
                true,
            ),
        }
    }

    // ------------------------------------------------------------------ sweep

    fn sweep(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        let col = (w - 33.0) / 2.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| {
                ui.set_width(col);
                self.sweep_panel(ui, true);
            });
            let (rect, _) =
                ui.allocate_exact_size(vec2(1.0, ui.available_height()), egui::Sense::hover());
            ui.painter()
                .vline(rect.center().x, rect.y_range(), Stroke::new(1.0, RULE));
            ui.vertical(|ui| {
                ui.set_width(col);
                self.sweep_panel(ui, false);
            });
        });
    }

    fn sweep_panel(&mut self, ui: &mut Ui, volts: bool) {
        let running = self.dev.sweep.as_ref().map(|s| s.volts);
        let busy = running.is_some() || self.dev.seq.state != SeqState::Idle;
        let (max_v, max_a) = (self.dev.r.max_v, self.dev.r.max_a);
        let (unit, other, d, od, max, omax) = if volts {
            ("V", "A", 2, 3, max_v, max_a)
        } else {
            ("A", "V", 3, 2, max_a, max_v)
        };
        ui.horizontal(|ui| {
            ui.label(heading(if volts {
                t!("sweep.voltage")
            } else {
                t!("sweep.current")
            }));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if running == Some(volts) {
                    if ui.button(t!("sweep.stop")).clicked() {
                        self.dev.stop_sweep();
                    }
                } else if ui.add_enabled(!busy, primary(t!("sweep.run"))).clicked()
                    && self.online_or_say()
                {
                    let plan = if volts { self.s.vsweep } else { self.s.asweep };
                    self.dev.start_sweep(volts, plan);
                }
            });
        });
        ui.add_space(6.0);
        let plan = if volts {
            &mut self.s.vsweep
        } else {
            &mut self.s.asweep
        };
        let field = |ui: &mut Ui, v: &mut f32, decimals: usize, min: f32, max: f32, unit: &str| {
            let speed = if decimals == 2 { 0.01 } else { 0.001 };
            ui.add_enabled(
                !busy,
                DragValue::new(v)
                    .range(min..=max)
                    .speed(speed)
                    .fixed_decimals(decimals)
                    .suffix(format!(" {unit}")),
            );
        };
        egui::Grid::new(if volts { "sweep-v" } else { "sweep-a" })
            .num_columns(4)
            .spacing([14.0, 10.0])
            .show(ui, |ui| {
                ui.label(muted(if volts {
                    t!("sweep.hold_a")
                } else {
                    t!("sweep.hold_v")
                }));
                field(ui, &mut plan.hold, od, 0.0, omax, other);
                ui.label(muted(t!("sweep.dwell")));
                ui.add_enabled(
                    !busy,
                    DragValue::new(&mut plan.dwell)
                        .range(1.0..=86_400.0)
                        .speed(0.1)
                        .fixed_decimals(0)
                        .suffix(" s"),
                );
                ui.end_row();
                ui.label(muted(t!("sweep.from")));
                field(ui, &mut plan.start, d, 0.0, max, unit);
                ui.label(muted(t!("sweep.to")));
                field(ui, &mut plan.stop, d, 0.0, max, unit);
                ui.end_row();
                ui.label(muted(t!("sweep.step")));
                field(
                    ui,
                    &mut plan.step,
                    d,
                    if d == 2 { 0.01 } else { 0.001 },
                    max,
                    unit,
                );
                ui.end_row();
            });
        if let Some(s) = self.dev.sweep.as_ref().filter(|s| s.volts == volts) {
            ui.add_space(10.0);
            let frac = if s.stop != s.start {
                ((s.value - s.start) / (s.stop - s.start)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            progress(ui, frac);
            ui.label(muted(t!(
                "sweep.running",
                value = format!("{:.d$} {unit}", s.value)
            )));
        }
    }

    // ------------------------------------------------------------------ sequence

    fn sequence(&mut self, ui: &mut Ui) {
        let state = self.dev.seq.state;
        let busy = state != SeqState::Idle || self.dev.sweep.is_some();
        let (max_v, max_a) = (self.dev.r.max_v, self.dev.r.max_a);
        let controls_w = 300.0;
        let table_w = ui.available_width() - controls_w - 33.0;
        let h = ui.available_height();
        let current = self.dev.seq.row;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.allocate_ui_with_layout(vec2(table_w, h), Layout::top_down(Align::Min), |ui| {
                let steps = &mut self.s.steps;
                let mut scroll_to = None;
                if let (SeqState::Running { .. }, Some(r)) = (state, current) {
                    scroll_to = Some(r - 1);
                }
                let mut table = TableBuilder::new(ui)
                    .id_salt("sequence")
                    .striped(true)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(64.0))
                    .column(Column::remainder())
                    .column(Column::remainder())
                    .column(Column::remainder())
                    .min_scrolled_height(0.0)
                    .max_scroll_height(h - 34.0 - 46.0);
                if let Some(r) = scroll_to {
                    table = table.scroll_to_row(r, None);
                }
                table
                    .header(26.0, |mut hr| {
                        for text in [
                            t!("seq.step"),
                            t!("read.voltage"),
                            t!("read.current"),
                            t!("seq.hold"),
                        ] {
                            hr.col(|ui| {
                                ui.label(RichText::new(text).font(theme::label(13.5)).color(MUTED));
                            });
                        }
                    })
                    .body(|mut body| {
                        for (i, s) in steps.iter_mut().enumerate() {
                            body.row(32.0, |mut row| {
                                let here = current == Some(i + 1) && state != SeqState::Idle;
                                row.set_selected(here);
                                row.col(|ui| {
                                    ui.label(
                                        RichText::new(format!("{}", i + 1))
                                            .font(theme::mono(14.0))
                                            .color(if here { AMBER } else { MUTED }),
                                    );
                                });
                                row.col(|ui| {
                                    ui.add_enabled(
                                        !busy,
                                        DragValue::new(&mut s.v)
                                            .range(0.0..=max_v)
                                            .speed(0.01)
                                            .fixed_decimals(2)
                                            .suffix(" V"),
                                    );
                                });
                                row.col(|ui| {
                                    ui.add_enabled(
                                        !busy,
                                        DragValue::new(&mut s.a)
                                            .range(0.0..=max_a)
                                            .speed(0.001)
                                            .fixed_decimals(3)
                                            .suffix(" A"),
                                    );
                                });
                                row.col(|ui| {
                                    ui.add_enabled(
                                        !busy,
                                        DragValue::new(&mut s.secs)
                                            .range(0.0..=86_400.0)
                                            .speed(0.1)
                                            .max_decimals(1)
                                            .suffix(" s"),
                                    );
                                });
                            });
                        }
                    });
                ui.add_space(8.0);
                self.sequence_edit_buttons(ui);
            });
            let (rect, _) = ui.allocate_exact_size(vec2(1.0, h), egui::Sense::hover());
            ui.painter()
                .vline(rect.center().x, rect.y_range(), Stroke::new(1.0, RULE));
            ui.allocate_ui_with_layout(vec2(controls_w, h), Layout::top_down(Align::Min), |ui| {
                self.sequence_controls(ui)
            });
        });
    }

    fn sequence_controls(&mut self, ui: &mut Ui) {
        let state = self.dev.seq.state;
        let n = self.s.steps.len().max(1);
        let idle = state == SeqState::Idle && self.dev.sweep.is_none();
        egui::Grid::new("seq-range")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .show(ui, |ui| {
                ui.label(muted(t!("seq.loops")));
                ui.add_enabled(
                    idle,
                    DragValue::new(&mut self.s.loops).range(1..=9999).speed(0.1),
                );
                ui.end_row();
                ui.label(muted(t!("seq.from")));
                ui.add_enabled(
                    idle,
                    DragValue::new(&mut self.s.from).range(1..=n).speed(0.1),
                );
                ui.end_row();
                ui.label(muted(t!("seq.to")));
                ui.add_enabled(idle, DragValue::new(&mut self.s.to).range(1..=n).speed(0.1));
                ui.end_row();
            });
        if self.s.to < self.s.from {
            self.s.to = self.s.from;
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| match state {
            SeqState::Idle => {
                if ui.add_enabled(idle, primary(t!("seq.run"))).clicked() && self.online_or_say() {
                    let steps = self.s.steps.clone();
                    self.dev
                        .start_sequence(&steps, self.s.loops, self.s.from, self.s.to);
                }
                if ui
                    .add_enabled(self.dev.sweep.is_none(), egui::Button::new(t!("seq.next")))
                    .clicked()
                    && self.online_or_say()
                {
                    let steps = self.s.steps.clone();
                    self.dev
                        .step_sequence(&steps, self.s.loops, self.s.from, self.s.to);
                }
            }
            SeqState::Running { .. } => {
                if ui.button(t!("seq.pause")).clicked() {
                    self.dev.pause_sequence();
                }
                if ui.button(t!("seq.stop")).clicked() {
                    self.dev.stop_sequence();
                }
            }
            SeqState::Paused { .. } => {
                if ui.add(primary(t!("seq.resume"))).clicked() {
                    self.dev.resume_sequence();
                }
                if ui.button(t!("seq.stop")).clicked() {
                    self.dev.stop_sequence();
                }
            }
        });
        // A manual run keeps its place until reset by Stop.
        if state == SeqState::Idle
            && self.dev.seq.row.is_some()
            && ui.button(t!("seq.stop")).clicked()
        {
            self.dev.stop_sequence();
        }
        ui.add_space(8.0);
        if let Some(row) = self.dev.seq.row {
            let text = t!(
                "seq.status",
                pass = self.dev.seq.pass.max(1),
                loops = self.s.loops,
                row = row
            );
            ui.label(RichText::new(text).font(theme::label(14.0)).color(
                if matches!(state, SeqState::Running { .. }) {
                    AMBER
                } else {
                    INK
                },
            ));
            if matches!(state, SeqState::Paused { .. }) {
                ui.label(muted(t!("seq.paused")));
            }
        }
    }

    /// Add and remove steps; the table can only change while nothing runs.
    fn sequence_edit_buttons(&mut self, ui: &mut Ui) {
        let idle = self.dev.seq.state == SeqState::Idle && self.dev.sweep.is_none();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    idle && self.s.steps.len() < 999,
                    egui::Button::new(t!("seq.add")),
                )
                .clicked()
            {
                let last = self.s.steps.last().copied().unwrap_or(Step {
                    v: 1.0,
                    a: 1.0,
                    secs: 1.0,
                });
                self.s.steps.push(last);
            }
            if ui
                .add_enabled(
                    idle && self.s.steps.len() > 1,
                    egui::Button::new(t!("seq.remove")),
                )
                .clicked()
            {
                self.s.steps.pop();
                let n = self.s.steps.len();
                self.s.from = self.s.from.min(n);
                self.s.to = self.s.to.min(n);
            }
        });
    }

    // ------------------------------------------------------------------ settings

    /// Every license the program is distributed under, one line per row so
    /// only the visible part is laid out.
    /// The license texts, in the settings sheet in place of the settings.
    /// Returns whether Back was pressed.
    fn license_page(&mut self, ui: &mut Ui, ctx: &egui::Context) -> bool {
        let lines = crate::licenses::lines();
        let size = ctx.content_rect().size();
        ui.set_width((size.x - 160.0).clamp(420.0, 860.0));
        let back = ui.button(format!("‹  {}", t!("about.back"))).clicked();
        ui.add_space(10.0);
        ui.label(heading(t!("about.licenses_title")));
        ui.add_space(8.0);
        let font = theme::mono(12.0);
        let row = ui.fonts_mut(|f| f.row_height(&font));
        egui::ScrollArea::both()
            .id_salt("licenses")
            .max_height(size.y - 220.0)
            .auto_shrink([false, false])
            .show_rows(ui, row, lines.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for line in &lines[range] {
                    ui.label(RichText::new(*line).font(font.clone()).color(MUTED));
                }
            });
        back
    }

    /// Where the program stands against its latest release, and what can be
    /// done about it.
    fn updates(&mut self, ui: &mut Ui) {
        use update::State;
        let ctx = ui.ctx().clone();
        let note = |ui: &mut Ui, text: Cow<'_, str>, color: Color32| {
            ui.label(RichText::new(text).font(theme::label(13.5)).color(color));
        };
        match self.updater.state.clone() {
            State::Idle => {}
            State::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    note(ui, t!("upd.checking"), MUTED);
                });
            }
            State::UpToDate => note(ui, t!("upd.latest"), MUTED),
            State::Available { version } => {
                note(ui, t!("upd.available", version = version), AMBER);
                if update::can_install() {
                    if ui.add(primary(t!("upd.install"))).clicked() {
                        self.updater.install(&ctx);
                    }
                } else {
                    ui.hyperlink_to(t!("upd.download"), update::RELEASES_URL);
                }
            }
            State::Installing { version } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    note(ui, t!("upd.installing", version = version), MUTED);
                });
            }
            State::Installed { version } => {
                note(ui, t!("upd.installed", version = version), INK);
                if ui.add(primary(t!("upd.restart"))).clicked() {
                    self.restart = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            State::Unreachable(error) => {
                ui.label(
                    RichText::new(t!("upd.unreachable"))
                        .font(theme::label(13.5))
                        .color(MUTED),
                )
                .on_hover_text(error);
            }
            State::Failed(error) => {
                note(ui, t!("upd.failed"), FAULT);
                ui.label(RichText::new(error).font(theme::label(12.5)).color(FAINT));
                ui.hyperlink_to(t!("upd.download"), update::RELEASES_URL);
            }
        }
        let settled = matches!(
            self.updater.state,
            State::Idle | State::UpToDate | State::Unreachable(_) | State::Failed(_)
        );
        if settled && ui.button(t!("upd.check")).clicked() {
            self.s.last_update_check = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            self.updater.check(&ctx);
        }
        ui.checkbox(&mut self.s.check_updates, t!("upd.auto"));
    }

    /// Whether programs on this computer may drive the device, and how.
    fn agent_settings(&mut self, ui: &mut Ui) {
        ui.label(heading(t!("agents.title")));
        ui.add_space(4.0);
        ui.label(
            RichText::new(t!("agents.text"))
                .font(theme::label(13.5))
                .color(MUTED),
        );
        ui.add_space(4.0);
        ui.checkbox(&mut self.s.agent_control, t!("agents.allow"));
        // The same program serves MCP: `dps150-studio mcp`.
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| crate::APP_ID.to_owned());
        let exe = if exe.contains(' ') {
            format!("\"{exe}\"")
        } else {
            exe
        };
        let command = format!("{exe} mcp");
        ui.add_space(6.0);
        ui.label(muted(t!("agents.command")));
        ui.label(RichText::new(&command).font(theme::mono(13.0)).color(INK));
        ui.horizontal(|ui| {
            if ui.button(t!("agents.copy")).clicked() {
                ui.ctx().copy_text(command.clone());
                self.toast(t!("agents.copied"), false);
            }
            if ui.button(t!("agents.copy_claude")).clicked() {
                ui.ctx()
                    .copy_text(format!("claude mcp add dps150 -- {command}"));
                self.toast(t!("agents.copied"), false);
            }
        });
        let a = &self.agents;
        let (text, color) = if !self.s.agent_control {
            return;
        } else if let Some(e) = &a.error {
            (t!("agents.failed", error = e), FAULT)
        } else if !a.attached.is_empty() {
            (
                t!("agents.attached", clients = a.attached.join(", ")),
                AMBER,
            )
        } else {
            (t!("agents.waiting"), FAINT)
        };
        ui.label(RichText::new(text).font(theme::label(12.5)).color(color));
    }

    /// The last word before the device leaves normal operation.
    fn confirm_update_mode(&mut self, ctx: &egui::Context) {
        let modal = egui::Modal::new(Id::unique("confirm-update")).frame(
            Frame::new()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.0, RULE))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(26)),
        );
        let mut answer = None;
        let resp = modal.show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(heading(t!("fw.confirm_title")));
            ui.add_space(6.0);
            ui.label(
                RichText::new(t!("fw.confirm_text"))
                    .font(theme::label(13.5))
                    .color(MUTED),
            );
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if ui.add(primary(t!("fw.button"))).clicked() {
                    answer = Some(true);
                }
                if ui.button(t!("fw.cancel")).clicked() {
                    answer = Some(false);
                }
            });
        });
        if resp.should_close() {
            answer.get_or_insert(false);
        }
        if let Some(go) = answer {
            self.confirm_update = false;
            if go {
                self.dev.enter_update_mode();
            }
        }
    }

    fn settings_sheet(&mut self, ctx: &egui::Context) {
        let online = self.dev.online();
        let modal = egui::Modal::new(Id::unique("settings")).frame(
            Frame::new()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.0, RULE))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(26)),
        );
        let licenses = self.licenses_open;
        let resp = modal.show(ctx, |ui| {
            if licenses {
                return self.license_page(ui, ctx);
            }
            ui.set_width(560.0);
            let max_h = ctx.content_rect().height() - 180.0;
            egui::ScrollArea::vertical()
                .max_height(max_h)
                .show(ui, |ui| {
                    ui.label(heading(t!("settings.protection")));
                    ui.label(
                        RichText::new(t!("settings.protection_hint"))
                            .font(theme::label(13.5))
                            .color(MUTED),
                    );
                    ui.add_space(6.0);
                    egui::Grid::new("limits")
                        .num_columns(3)
                        .spacing([18.0, 10.0])
                        .show(ui, |ui| {
                            for l in Limit::ALL {
                                let (name, unit, d) = match l {
                                    Limit::Ovp => (t!("lim.ovp"), "V", 2),
                                    Limit::Ocp => (t!("lim.ocp"), "A", 3),
                                    Limit::Opp => (t!("lim.opp"), "W", 2),
                                    Limit::Otp => (t!("lim.otp"), "°C", 0),
                                    Limit::Lvp => (t!("lim.lvp"), "V", 2),
                                };
                                let max = self.dev.r.limit_max.get(l);
                                let mut v = self.dev.r.limits.get(l);
                                ui.label(muted(name));
                                let speed = if d == 3 { 0.001 } else { 0.01 };
                                let mut dv = DragValue::new(&mut v)
                                    .speed(speed)
                                    .fixed_decimals(d)
                                    .suffix(format!(" {unit}"));
                                if max > 0.0 {
                                    dv = dv.range(0.0..=max);
                                }
                                if ui.add_enabled(online, dv).changed() {
                                    self.dev.set_limit(l, v);
                                }
                                if max > 0.0 {
                                    ui.label(
                                        RichText::new(t!(
                                            "set.max",
                                            value = format!("{max:.d$} {unit}")
                                        ))
                                        .font(theme::label(12.5))
                                        .color(FAINT),
                                    );
                                } else {
                                    ui.label("");
                                }
                                ui.end_row();
                            }
                        });
                    section(ui);
                    ui.label(heading(t!("settings.device")));
                    ui.add_space(4.0);
                    egui::Grid::new("device")
                        .num_columns(2)
                        .spacing([18.0, 10.0])
                        .show(ui, |ui| {
                            ui.label(muted(t!("settings.brightness")));
                            let mut b = self.dev.r.brightness;
                            if ui
                                .add_enabled(online, egui::Slider::new(&mut b, 1..=14))
                                .changed()
                            {
                                self.dev.set_brightness(b);
                            }
                            ui.end_row();
                            ui.label(muted(t!("settings.metering")));
                            let mut m = self.dev.r.metering;
                            if ui
                                .add_enabled(online, egui::Checkbox::without_text(&mut m))
                                .changed()
                            {
                                self.dev.set_metering(m);
                            }
                            ui.end_row();
                        });
                    section(ui);
                    self.agent_settings(ui);
                    section(ui);
                    ui.label(heading(t!("settings.language")));
                    ui.add_space(4.0);
                    let current = self.s.language.clone();
                    let shown = match &current {
                        None => t!("lang.system").into_owned(),
                        Some(code) => crate::LANGUAGES
                            .iter()
                            .find(|(c, _)| c == code)
                            .map_or(code.clone(), |(_, n)| (*n).to_owned()),
                    };
                    let mut picked = None;
                    egui::ComboBox::from_id_salt("language")
                        .width(220.0)
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(current.is_none(), t!("lang.system"))
                                .clicked()
                            {
                                picked = Some(None);
                            }
                            for (code, name) in crate::LANGUAGES {
                                if ui
                                    .selectable_label(current.as_deref() == Some(code), name)
                                    .clicked()
                                {
                                    picked = Some(Some(code.to_owned()));
                                }
                            }
                        });
                    if let Some(choice) = picked {
                        rust_i18n::set_locale(
                            choice
                                .as_deref()
                                .unwrap_or_else(|| crate::system_language()),
                        );
                        self.s.language = choice;
                    }
                    section(ui);
                    ui.label(heading(t!("settings.firmware")));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(t!("fw.text"))
                            .font(theme::label(13.5))
                            .color(MUTED),
                    );
                    ui.add_space(4.0);
                    if ui
                        .add_enabled(online, egui::Button::new(t!("fw.button")))
                        .clicked()
                    {
                        self.confirm_update = true;
                    }
                    section(ui);
                    if std::mem::take(&mut self.show_about) {
                        ui.scroll_to_cursor(Some(Align::Min));
                    }
                    ui.label(heading(t!("settings.about")));
                    ui.add_space(4.0);
                    egui::Grid::new("about")
                        .num_columns(2)
                        .spacing([18.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(muted(t!("about.version")));
                            ui.label(
                                RichText::new(crate::VERSION)
                                    .font(theme::mono(14.0))
                                    .color(INK),
                            );
                            ui.end_row();
                            ui.label(muted(t!("about.license")));
                            ui.hyperlink_to(
                                "GNU GPL v3",
                                "https://www.gnu.org/licenses/gpl-3.0.html",
                            );
                            ui.end_row();
                            ui.label(muted(t!("about.source")));
                            ui.hyperlink_to(crate::SOURCE_LABEL, crate::SOURCE_URL);
                            ui.end_row();
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(muted(t!("upd.label")))
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                )
                            });
                            ui.vertical(|ui| self.updates(ui));
                            ui.end_row();
                        });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "© {} {}\n{}\n{}",
                            crate::COPYRIGHT_YEAR,
                            crate::AUTHOR,
                            t!("about.warranty"),
                            t!("about.unofficial"),
                        ))
                        .font(theme::label(12.5))
                        .color(FAINT),
                    );
                    ui.add_space(10.0);
                    ui.label(RichText::new(t!("about.includes")).color(INK));
                    ui.add_space(2.0);
                    for line in [
                        t!("about.fonts"),
                        t!("about.protocol"),
                        t!("about.libraries"),
                    ] {
                        ui.label(RichText::new(line).font(theme::label(12.5)).color(MUTED));
                    }
                    ui.add_space(6.0);
                    if ui.button(t!("about.show_licenses")).clicked() {
                        self.licenses_open = true;
                    }
                });
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.add(primary(t!("settings.close"))).clicked()
            })
            .inner
        });
        // Back, Escape or a click beside the sheet leave the licenses for
        // the settings; on the settings they close the sheet.
        if resp.inner || resp.should_close() {
            if licenses {
                self.licenses_open = false;
            } else {
                self.settings_open = false;
            }
        }
    }

    fn show_toasts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.toasts.retain(|t| {
            now.duration_since(t.at) < Duration::from_secs(if t.fault { 12 } else { 6 })
        });
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(Id::unique("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-22.0, -56.0))
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                for t in &self.toasts {
                    Frame::new()
                        .fill(Color32::from_rgb(0x24, 0x29, 0x2F))
                        .stroke(Stroke::new(1.0, if t.fault { FAULT } else { RULE }))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(16, 11))
                        .shadow(egui::Shadow {
                            offset: [0, 6],
                            blur: 18,
                            spread: 0,
                            color: Color32::from_black_alpha(110),
                        })
                        .show(ui, |ui| {
                            ui.label(RichText::new(&t.text).color(if t.fault {
                                FAULT
                            } else {
                                INK
                            }));
                        });
                    ui.add_space(6.0);
                }
            });
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

fn section(ui: &mut Ui) {
    ui.add_space(16.0);
    widgets::rule(ui, false);
    ui.add_space(14.0);
}

fn progress(ui: &mut Ui, frac: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(2), FIELD);
    let mut lit = rect;
    lit.set_width(rect.width() * frac);
    ui.painter().rect_filled(lit, CornerRadius::same(2), AMBER);
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.s);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.agents.endpoint = None;
        self.dev.disconnect();
        if self.restart {
            // Only returns when the new version could not be started.
            eprintln!("{}", update::restart());
        }
    }
}
