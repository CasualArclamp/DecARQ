//! The window: link, FEC and sounding figures with the constellation at the
//! top, meters and burst lamps in the middle, the waterfall and the terminal
//! below, and a status bar.

use crate::engine::{BINS, Cmd, Handle, View};
use crate::settings::Settings;
use decarq_core::Profile;
use decarq_link::station::State;
use decarq_link::{Level, Wave, levels};
use decarq_phy::fast::Guard;
use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2,
};

/// The one background of the window: the neutral dark grey of the egui dark
/// theme. No panel has a blue tint.
const PANEL: Color32 = Color32::from_gray(27);
const EDGE: Color32 = Color32::from_gray(60);
const DIM: Color32 = Color32::from_gray(140);
const TEXT: Color32 = Color32::from_gray(220);
// The status colours of DecSAT.
const GOOD: Color32 = Color32::from_rgb(110, 220, 110);
const WARN: Color32 = Color32::from_rgb(240, 200, 80);
const BAD: Color32 = Color32::from_rgb(230, 110, 110);
const BLUE: Color32 = Color32::from_rgb(140, 185, 255);
/// The empty part of a bar.
const TRACK: Color32 = Color32::from_gray(44);

const CHANNELS: [&str; 8] = ["awgn", "mq", "mm", "md", "nvis", "hm", "hd", "flutter"];

pub struct App {
    handle: Handle,
    view: View,
    texture: Option<TextureHandle>,
    /// The symbol diagram as a picture, and what it shows.
    dots: Option<TextureHandle>,
    dots_key: u64,
    drawn_size: [usize; 2],
    drawn_rows: u64,
    /// Rows from the engine that are not on the screen yet. The engine gives
    /// them in groups; the pacer lets them out evenly, 60 a second.
    pending: std::collections::VecDeque<[u8; BINS]>,
    /// Rows on the screen, the newest last.
    shown: std::collections::VecDeque<[u8; BINS]>,
    shown_total: u64,
    credit: f64,
    last_frame: std::time::Instant,
    entry: String,
    snr: f32,
    speed: f32,
    auto: bool,
    /// The operator's limits for the level out and the level in (0 is level 1).
    max_out: usize,
    max_in: usize,
    auto_step: u8,
    settings: Settings,
    /// The settings in the Setup window, not yet in use.
    draft: Settings,
    setup_open: bool,
    devices: (Vec<String>, Vec<String>),
    /// The channel model and SNR of the simulated link.
    sim: (String, f32),
    monitor: std::sync::Arc<crate::monitor::Shared>,
    /// The open speakers, or why they did not open.
    speakers: Option<Result<(cpal::Stream, String), String>>,
    /// The test window: Setup can select the simulated link.
    test: bool,
    /// The frequency box of the radio, and the serial ports for Setup.
    freq_entry: String,
    ports: Vec<String>,
}

/// Dial frequency as the radio shows it: "14.105.000" (MHz.kHz.Hz).
fn show_hz(hz: u64) -> String {
    format!("{}.{:03}.{:03}", hz / 1_000_000, hz / 1000 % 1000, hz % 1000)
}

/// A typed frequency: "14.105.000" or "14105000" is Hz, "14.105" is MHz,
/// "14105" is kHz, "14" is MHz.
fn parse_hz(text: &str) -> Option<u64> {
    let t: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    match t.matches('.').count() {
        0 => {
            let v: u64 = t.parse().ok()?;
            Some(if v < 100 { v * 1_000_000 } else if v < 100_000 { v * 1000 } else { v })
        }
        1 => Some((t.parse::<f64>().ok()? * 1e6).round() as u64),
        2 => t.replace('.', "").parse().ok(),
        _ => None,
    }
}

fn level_name(width: Profile, i: usize) -> String {
    if levels(width).get(i).is_none() {
        return "-".to_string();
    }
    format!("{}, {}", i + 1, wave_name(width, i))
}

/// The waveform of level `i`, as "MFSK 16x2".
fn wave_name(width: Profile, i: usize) -> String {
    let Some(l) = levels(width).get(i) else { return "-".to_string() };
    match l.wave {
        Wave::Dsss { sf, qpsk } => format!("DSSS {} SF{sf}", if qpsk { "QPSK" } else { "BPSK" }),
        Wave::Ofdm { qam, .. } => format!("OFDM {}", qam.name()),
        Wave::Mfsk { tones, groups, .. } => if groups > 1 { format!("MFSK {tones}x{groups}") } else { format!("MFSK {tones}") },
        Wave::Sofdm { .. } => "OFDM-S QPSK".to_string(),
        Wave::Dofdm { .. } => "D-OFDM DQPSK".to_string(),
    }
}

/// The code rate as a fraction where it is a common one.
fn rate_name(r: f32) -> String {
    [(1, 4), (1, 3), (1, 2), (2, 3), (3, 4), (4, 5), (5, 6)]
        .iter()
        .find(|&&(a, b)| (r - a as f32 / b as f32).abs() < 0.01)
        .map_or(format!("{r:.2}"), |(a, b)| format!("{a}/{b}"))
}

/// A tag of the mode block: its text and colour.
type Tag = (String, Color32);

/// The received mode in a few words: the large name, the code rate, then
/// tags of (text, colour) for the level, the interval, the guard, the frames
/// and the rate.
/// The net rate of a level of a width. Worked out one time: a net rate finds the
/// burst length, about 1.4 ms on a Ryzen 7 9800X3D (measured). In each frame,
/// a sort of the rate lists took the window from about 220 to 26 frames a
/// second (v0.1.5), and the mode box and the rate bar took 2 ms.
fn level_rate(width: Profile, level: usize) -> f64 {
    static RATES: [std::sync::OnceLock<Vec<f64>>; 2] = [const { std::sync::OnceLock::new() }; 2];
    RATES[usize::from(width == Profile::P500)].get_or_init(|| levels(width).iter().map(|l| l.net_rate(width)).collect())[level]
}

fn mode_tags(width: Profile, level: usize, guard: Option<Guard>) -> Option<(String, String, Vec<Tag>)> {
    let l = levels(width).get(level)?;
    let rate = l.frame.k() as f32 / l.bits as f32;
    let mut tags = vec![(format!("L{}", level + 1), GOOD)];
    if width == Profile::P500 {
        tags.push(("500 Hz".to_string(), WARN));
    }
    let name = match l.wave {
        Wave::Dsss { sf, qpsk } => {
            tags.push((format!("SF {sf}"), BLUE));
            tags.push((format!("{:.0} chip/s", width.chip_rate()), BLUE));
            format!("DSSS {}", if qpsk { "QPSK" } else { "BPSK" })
        }
        Wave::Ofdm { qam, .. } => {
            let guard = guard.unwrap_or(Guard::Medium);
            tags.push((format!("{:.0} Hz", decarq_core::FS / guard.n() as f64), BLUE));
            tags.push((format!("guard {:.0} ms", guard.guard_ms()), BLUE));
            format!("OFDM {}", qam.name())
        }
        Wave::Mfsk { tones, groups, .. } => {
            let m = l.mfsk_guard(guard.unwrap_or(Guard::Medium))?;
            tags.push((format!("{:.0} Hz", m.spacing_hz()), BLUE));
            tags.push((format!("guard {:.0} ms", m.guard as f64 / decarq_core::FS * 1e3), BLUE));
            if groups > 1 { format!("MFSK {tones}x{groups}") } else { format!("MFSK {tones}") }
        }
        Wave::Sofdm { .. } => {
            let m = l.sofdm()?;
            tags.push((format!("{:.0} Hz", m.interval_hz()), BLUE));
            tags.push((format!("guard {:.1} ms", m.guard_ms()), BLUE));
            "OFDM-S QPSK".to_string()
        }
        Wave::Dofdm { .. } => {
            let m = l.dofdm_guard(guard.unwrap_or(Guard::Medium))?;
            tags.push((format!("{:.0} Hz", m.interval_hz()), BLUE));
            tags.push((format!("guard {:.0} ms", m.guard_ms()), BLUE));
            "D-OFDM DQPSK".to_string()
        }
    };
    tags.push((format!("{} frame{}", l.frames, if l.frames == 1 { "" } else { "s" }), DIM));
    tags.push((format!("{:.0} bit/s", level_rate(width, level)), DIM));
    Some((name, rate_name(rate), tags))
}

fn code_name(l: &Level) -> String {
    let family = if l.frame.k() <= 256 { "polar" } else { "LDPC" };
    format!("{family} {}, rate {:.2}", l.frame.k(), l.frame.k() as f32 / l.bits as f32)
}

/// The colour map of the waterfall: dark violet through orange to pale yellow.
/// The stops are those of DecSAT (`apps/decsat-gui/src/waterfall.rs`, same
/// author, GPL-3.0-or-later), so the apps look the same.
fn heat(v: u8) -> Color32 {
    // A table: the waterfall needs one colour for each pixel of each row.
    static TABLE: std::sync::OnceLock<[Color32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|i| heat_of(i as u8)))[usize::from(v)]
}

fn heat_of(v: u8) -> Color32 {
    const STOPS: [(f32, [u8; 3]); 6] =
        [(0.0, [0, 0, 4]), (0.2, [40, 11, 84]), (0.4, [101, 21, 110]), (0.6, [159, 42, 99]), (0.8, [237, 105, 37]), (1.0, [252, 255, 164])];
    let t = f32::from(v) / 255.0;
    let k = STOPS.windows(2).position(|w| t <= w[1].0).unwrap_or(STOPS.len() - 2);
    let ((t0, c0), (t1, c1)) = (STOPS[k], STOPS[k + 1]);
    let f = (t - t0) / (t1 - t0);
    let mix = |a: u8, b: u8| (f32::from(a) + f * (f32::from(b) - f32::from(a))).round() as u8;
    Color32::from_rgb(mix(c0[0], c1[0]), mix(c0[1], c1[1]), mix(c0[2], c1[2]))
}

/// The colours of one waterfall row, `w` pixels wide: the strongest of the
/// bins in each pixel; with fewer bins than pixels, between two bins.
fn pixel_row(row: &[u8; BINS], w: usize) -> Vec<Color32> {
    (0..w)
        .map(|x| {
            let a = x * BINS / w;
            let b = ((x + 1) * BINS / w).max(a + 1).min(BINS);
            let v = if BINS >= w {
                row[a..b].iter().copied().max().unwrap_or(0)
            } else {
                let f = (x as f32 + 0.5) * BINS as f32 / w as f32 - 0.5;
                let i = (f.max(0.0) as usize).min(BINS - 2);
                let u = (f - i as f32).clamp(0.0, 1.0);
                (f32::from(row[i]) * (1.0 - u) + f32::from(row[i + 1]) * u) as u8
            };
            heat(v)
        })
        .collect()
}

impl App {
    pub fn new(handle: Handle, speed: f32, auto: bool, monitor: std::sync::Arc<crate::monitor::Shared>, settings: Settings, sim: (String, f32), test: bool) -> App {
        let view = handle.view.lock().unwrap().clone();
        let snr = view.snr_db;
        App {
            handle,
            view,
            texture: None,
            dots: None,
            dots_key: 0,
            drawn_size: [0, 0],
            drawn_rows: 0,
            pending: Default::default(),
            shown: Default::default(),
            shown_total: 0,
            credit: 0.0,
            last_frame: std::time::Instant::now(),
            entry: String::new(),
            snr,
            speed,
            auto,
            max_out: decarq_link::NO_LIMIT,
            max_in: decarq_link::NO_LIMIT,
            auto_step: 0,
            draft: settings.clone(),
            settings,
            setup_open: false,
            devices: (Vec::new(), Vec::new()),
            sim,
            monitor,
            speakers: None,
            test,
            freq_entry: String::new(),
            ports: Vec::new(),
        }
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.handle.cmd.send(cmd);
    }

    /// The test operator of `--auto`.
    fn script(&mut self) {
        if !self.auto {
            return;
        }
        let connected = matches!(self.view.state, State::Sending | State::Offering | State::Receiving);
        match self.auto_step {
            0 => {
                self.send(Cmd::Connect(self.view.far.clone()));
                self.auto_step = 1;
            }
            1 if connected => {
                self.send(Cmd::Send("Good morning. This is a test of the DecARQ link.".to_string()));
                self.send(Cmd::Send("x".repeat(3000)));
                if !self.view.real {
                    self.send(Cmd::FarSend(6000));
                }
                self.auto_step = 2;
            }
            _ => {}
        }
    }

    /// Two buttons for the width of the next call (Arclamp picked this mockup:
    /// "two buttons next to Connect"). With a link up, they show the width of
    /// the link, and they do not work.
    fn widths(&mut self, ui: &mut Ui) {
        let idle = self.view.state == State::Idle;
        let old = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = 0.0;
        for width in [Profile::P500, Profile::P2400] {
            let on = self.view.width == width;
            let (text, fill, edge) = match (on, idle) {
                (true, true) => (GOOD, Color32::from_rgb(20, 70, 25), GOOD),
                (true, false) => (TEXT, Color32::from_gray(45), DIM),
                _ => (DIM, PANEL, EDGE),
            };
            let button = egui::Button::new(RichText::new(format!("{} Hz", width.name())).color(text)).fill(fill).stroke(Stroke::new(1.0, edge)).corner_radius(0.0);
            let hint = if idle { "The width of a call from this station. A call from another station comes in at its width." } else { "The width of this link" };
            let r = ui.add(button.sense(if idle { Sense::click() } else { Sense::hover() })).on_hover_text(hint);
            if r.clicked() && idle && !on {
                self.settings.width = width;
                let _ = self.settings.save();
                self.send(Cmd::Width(width));
            }
        }
        ui.spacing_mut().item_spacing.x = old;
    }

    fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("DecARQ").strong().color(TEXT));
            ui.label(RichText::new(&self.view.local).color(GOOD));
            ui.separator();
            let connected = self.view.state != State::Idle;
            if connected {
                if ui.button("Disconnect").clicked() {
                    self.send(Cmd::Disconnect);
                }
            } else if self.view.real {
                ui.add(egui::TextEdit::singleline(&mut self.settings.to).hint_text("Callsign").desired_width(90.0));
                self.settings.to = self.settings.to.to_uppercase();
                if ui.button("Connect").clicked() && !self.settings.to.is_empty() {
                    self.send(Cmd::Connect(self.settings.to.clone()));
                }
            } else if ui.button(format!("Connect to {}", self.view.far)).clicked() {
                self.send(Cmd::Connect(self.view.far.clone()));
            }
            self.widths(ui);
            ui.separator();
            if ui.button("Setup").clicked() {
                self.draft = self.settings.clone();
                self.devices = crate::audio::devices();
                self.ports = serialport::available_ports().map(|p| p.into_iter().map(|p| p.port_name).collect()).unwrap_or_default();
                self.setup_open = true;
            }
            if let Some(r) = self.view.radio.clone() {
                // Layout 1 (Arclamp's choice): radio name, frequency box, Set
                // and the mode in the top bar.
                ui.separator();
                ui.label(RichText::new(r.name).color(TEXT));
                let edit = ui.add(egui::TextEdit::singleline(&mut self.freq_entry).font(egui::TextStyle::Monospace).desired_width(92.0).hint_text("MHz"));
                if !edit.has_focus() && !edit.lost_focus() {
                    self.freq_entry = r.hz.map(show_hz).unwrap_or_default();
                }
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Set").on_hover_text("Tune the radio; it changes while the station does not send").clicked() || enter)
                    && let Some(hz) = parse_hz(&self.freq_entry)
                {
                    self.send(Cmd::Tune(hz));
                }
                if !r.mode.is_empty() {
                    egui::Frame::new().stroke(Stroke::new(1.0, BLUE)).inner_margin(egui::Margin::symmetric(4, 0)).show(ui, |ui| {
                        ui.label(RichText::new(r.mode).color(BLUE));
                    });
                }
                if let Some(why) = &r.error {
                    ui.label(RichText::new(why).color(BAD));
                }
            }
            if self.view.real {
                ui.label(RichText::new(&self.view.channel).color(DIM));
                if let Some(why) = &self.view.error {
                    ui.label(RichText::new(why).color(BAD));
                }
                return;
            }
            ui.separator();
            ui.label(RichText::new("Channel model").color(DIM));
            let mut key = self.view.channel.clone();
            egui::ComboBox::from_id_salt("channel").selected_text(&key).show_ui(ui, |ui| {
                for c in CHANNELS {
                    ui.selectable_value(&mut key, c.to_string(), c);
                }
            });
            if key != self.view.channel {
                self.send(Cmd::Channel(key));
            }
            if ui.add(egui::Slider::new(&mut self.snr, -16.0..=40.0).suffix(" dB").text("SNR")).changed() {
                self.send(Cmd::Snr(self.snr));
            }
            if ui.add(egui::Slider::new(&mut self.speed, 0.5..=20.0).logarithmic(true).suffix("x").text("clock")).changed() {
                self.send(Cmd::Speed(self.speed));
            }
        });
        ui.horizontal(|ui| {
            use std::sync::atomic::Ordering;
            let mut on = self.monitor.on.load(Ordering::Relaxed);
            if ui.checkbox(&mut on, "Monitor").on_hover_text("Play what this station hears on the default speakers").changed() {
                self.monitor.on.store(on, Ordering::Relaxed);
            }
            // The speakers open at the first use.
            if on && self.speakers.is_none() {
                self.speakers = Some(crate::monitor::open(self.monitor.clone(), None));
            }
            // The top of the slider is a quarter of full scale (Arclamp: the
            // monitor was too loud).
            let mut volume = self.monitor.volume() / crate::monitor::MONITOR_TOP;
            if ui.add_enabled(on, egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false).text("volume")).changed() {
                self.monitor.set_volume(volume * crate::monitor::MONITOR_TOP);
            }
            match &self.speakers {
                Some(Ok((_, name))) if on => {
                    ui.label(RichText::new(name).color(DIM));
                    if (self.speed - 1.0).abs() > 0.05 {
                        ui.label(RichText::new("the sound has gaps when the clock is not 1x").color(WARN));
                    }
                }
                Some(Err(why)) => {
                    ui.label(RichText::new(why).color(BAD));
                }
                _ => {}
            }
        });
    }

    fn info(&self, ui: &mut Ui, rect: Rect) {
        let v = &self.view;
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 2.0, PANEL);
        p.rect_stroke(rect, 2.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);
        let mono = FontId::monospace(12.0);
        let head = FontId::proportional(12.0);
        let gap = 14.0;
        let col_w = (rect.width() - 24.0 - 2.0 * gap) / 3.0;
        let x_of = |c: usize| rect.left() + 12.0 + c as f32 * (col_w + gap);
        let y0 = rect.top() + 10.0;
        const ROW_H: f32 = 28.0;
        let title = |c: usize, text: &str| {
            p.text(pos2(x_of(c), y0), Align2::LEFT_TOP, text, head.clone(), BLUE);
        };
        // One figure: name at the left, value at the right, and below them a
        // bar. `fill` is the part from `from` to `to`, each 0 to 1.
        let line = |c: usize, row: usize, name: &str, value: String, colour: Color32| -> Rect {
            let y = y0 + 20.0 + row as f32 * ROW_H;
            p.text(pos2(x_of(c), y), Align2::LEFT_TOP, name, mono.clone(), DIM);
            p.text(pos2(x_of(c) + col_w, y), Align2::RIGHT_TOP, value, mono.clone(), colour);
            Rect::from_min_size(pos2(x_of(c), y + 16.0), vec2(col_w, 6.0))
        };
        let bar = |track: Rect, from: f32, to: f32, colour: Color32| {
            p.rect_filled(track, 1.0, TRACK);
            let (a, b) = (from.clamp(0.0, 1.0), to.clamp(0.0, 1.0));
            if b > a {
                let part = Rect::from_min_max(pos2(track.left() + a * track.width(), track.top()), pos2(track.left() + b * track.width(), track.bottom()));
                p.rect_filled(part, 1.0, colour);
            }
        };
        let none = |track: Rect| {
            p.rect_filled(track, 1.0, TRACK);
        };
        // Squares, for counts.
        let cells = |track: Rect, colours: &[Color32]| {
            let n = colours.len().max(1) as f32;
            let w = ((track.width() - (n - 1.0) * 2.0) / n).min(12.0);
            for (i, &colour) in colours.iter().enumerate() {
                p.rect_filled(Rect::from_min_size(pos2(track.left() + i as f32 * (w + 2.0), track.top() - 1.0), vec2(w, 8.0)), 0.0, colour);
            }
        };

        let (out, inn, snr) = v.levels;
        let live = v.state != State::Idle && v.state != State::Calling;
        // No incoming data burst yet: no level in and no margin.
        let got = live && v.report.is_some();
        let margin = levels(v.width).get(inn).map(|l| snr - l.snr_db).filter(|m| got && m.is_finite());
        let top = levels(v.width).len() as f32;
        let dash = || "-".to_string();

        // ---- Link
        title(0, "Link");
        let t = line(0, 0, "Level out", if live { level_name(v.width, out) } else { dash() }, TEXT);
        if live {
            bar(t, 0.0, (out + 1) as f32 / top, WARN);
        } else {
            none(t);
        }
        let t = line(0, 1, "Level in", if got { level_name(v.width, inn) } else { dash() }, TEXT);
        if got {
            bar(t, 0.0, (inn + 1) as f32 / top, GOOD);
        } else {
            none(t);
        }
        // Margin: -5 to +10 dB, with the zero at one third.
        let colour = margin.map_or(DIM, |m| if m >= 1.0 { GOOD } else if m >= -1.0 { WARN } else { BAD });
        let t = line(0, 2, "Margin", margin.map_or(dash(), |m| format!("{m:+.1} dB")), colour);
        match margin {
            Some(m) => {
                let z: f32 = 1.0 / 3.0;
                let f = (m + 5.0) / 15.0;
                bar(t, z.min(f), z.max(f), colour);
                p.line_segment([pos2(t.left() + z * t.width(), t.top() - 2.0), pos2(t.left() + z * t.width(), t.bottom() + 2.0)], Stroke::new(1.0, DIM));
            }
            None => none(t),
        }
        // Rate against the rate of the fastest level (15). Before, this was
        // the last level, which is level 24 (1677 bit/s) since the flutter
        // levels came: the bar was full at 1677 bit/s.
        let full = level_rate(v.width, decarq_link::NO_LIMIT) as f32;
        let t = line(0, 3, "Rate", format!("{:.0} bit/s", v.rate), TEXT);
        bar(t, 0.0, v.rate / full, GOOD);
        // Queue on a log scale: 10 B to 100 kB.
        let t = line(0, 4, "Queue", format!("{} B", v.queue), TEXT);
        bar(t, 0.0, if v.queue > 0 { ((v.queue as f32).log10() - 1.0) / 4.0 } else { 0.0 }, BLUE);
        let t = line(0, 5, "Repeats out", if v.bursts.0 > 0 { format!("{:.0} %", 100.0 * v.bursts.1 as f32 / v.bursts.0 as f32) } else { dash() }, TEXT);
        if v.bursts.0 > 0 {
            bar(t, 0.0, v.bursts.1 as f32 / v.bursts.0 as f32, WARN);
        } else {
            none(t);
        }
        let (turn, colours) = match v.state {
            State::Sending => ("this station", [WARN, TRACK]),
            State::Offering => ("offered", [WARN, GOOD]),
            State::Receiving => ("other station", [TRACK, GOOD]),
            _ => ("-", [TRACK, TRACK]),
        };
        let t = line(0, 6, "Turn", turn.to_string(), TEXT);
        p.rect_filled(Rect::from_min_max(t.min, pos2(t.center().x - 1.0, t.bottom())), 1.0, colours[0]);
        p.rect_filled(Rect::from_min_max(pos2(t.center().x + 1.0, t.top()), t.max), 1.0, colours[1]);

        // ---- FEC
        title(1, "FEC, last data burst in");
        match v.report.as_ref().and_then(|r| levels(r.profile).get(r.level).map(|l| (r, l))) {
            Some((r, l)) => {
                // The code rate as the bar: information bits of the code bits.
                let t = line(1, 0, "Code", code_name(l), TEXT);
                bar(t, 0.0, l.frame.k() as f32 / l.bits as f32, BLUE);
                let all = r.frames_ok == r.frames;
                let t = line(1, 1, "Frames right", format!("{} of {}", r.frames_ok, r.frames), if all { GOOD } else { WARN });
                let squares: Vec<Color32> = (0..r.frames).map(|i| if i < r.frames_ok { GOOD } else { BAD }).collect();
                cells(t, &squares);
                // Wrong code bits before the decoder, on a 0 to 20 % scale.
                let share = if r.bits > 0 { r.bit_errors as f32 / r.bits as f32 } else { 0.0 };
                let t = line(1, 2, "Bits corrected", if r.bits > 0 { format!("{:.2} %", 100.0 * share) } else { dash() }, TEXT);
                bar(t, 0.0, share / 0.2, if share < 0.05 { GOOD } else if share < 0.1 { WARN } else { BAD });
                let t = line(1, 3, "Bursts added", format!("{}", r.bursts_added), if r.bursts_added > 1 { WARN } else { TEXT });
                let squares: Vec<Color32> = (0..4).map(|i| if i < r.bursts_added { if i == 0 { GOOD } else { WARN } } else { TRACK }).collect();
                cells(t, &squares);
                // -5 to 40 dB.
                let t = line(1, 4, "Pilot SNR", r.pilot_snr_db.map_or(dash(), |s| format!("{s:.1} dB")), TEXT);
                match r.pilot_snr_db {
                    Some(s) => bar(t, 0.0, (s + 5.0) / 45.0, GOOD),
                    None => none(t),
                }
                // An OFDM burst: its guard option, as a bar of 2, 4 or 8 ms.
                match r.guard {
                    Some(g) => {
                        let t = line(1, 5, "Guard", format!("{}, {:.0} ms", g.name(), g.guard_ms()), TEXT);
                        bar(t, 0.0, g.guard_ms() / 8.0, BLUE);
                    }
                    None => {
                        let t = line(1, 5, "Symbols shown", format!("{}", r.points.len()), TEXT);
                        bar(t, 0.0, r.points.len() as f32 / 6000.0, BLUE);
                    }
                }
            }
            None => {
                for (i, name) in ["Code", "Frames right", "Bits corrected", "Bursts added", "Pilot SNR"].iter().enumerate() {
                    none(line(1, i, name, dash(), DIM));
                }
            }
        }

        // ---- Sounding
        title(2, "Sounding, last burst heard");
        let h = v.heard.as_ref();
        let _ = line(2, 0, "Burst", h.map_or(dash(), |h| format!("{}, {:.0} s ago", h.what, (v.time - h.time).max(0.0))), TEXT);
        // -20 to 40 dB.
        let t = line(2, 1, "SNR", h.map_or(dash(), |h| format!("{:.1} dB", h.snr_db)), TEXT);
        match h {
            Some(h) => bar(t, 0.0, (h.snr_db + 20.0) / 60.0, GOOD),
            None => none(t),
        }
        // The guard of the last OFDM burst in; 4 ms before the first one.
        let guard_ms = self.view.report.as_ref().and_then(|r| r.guard).map_or(4.0, |g| g.guard_ms());
        let t = line(2, 2, "Delay span", h.map_or(dash(), |h| format!("{:.2} of {:.0} ms", h.span_ms, guard_ms)), TEXT);
        match h {
            Some(h) => bar(t, 0.0, h.span_ms / guard_ms, if h.span_ms < 0.75 * guard_ms { GOOD } else if h.span_ms < guard_ms { WARN } else { BAD }),
            None => none(t),
        }
        // 0 to 5 Hz.
        let t = line(2, 3, "Doppler", h.map_or(dash(), |h| format!("{:.2} Hz", h.doppler_hz.abs())), TEXT);
        match h {
            Some(h) => bar(t, 0.0, h.doppler_hz.abs() / 5.0, if h.doppler_hz.abs() < 2.0 { GOOD } else { WARN }),
            None => none(t),
        }
        // -100 to +100 Hz, zero at the centre.
        let t = line(2, 4, "Offset", h.map_or(dash(), |h| format!("{:+.1} Hz", h.offset_hz)), TEXT);
        match h {
            Some(h) => {
                let f = (h.offset_hz + 100.0) / 200.0;
                bar(t, f.min(0.5) - 0.01, f.max(0.5) + 0.01, BLUE);
            }
            None => none(t),
        }
        // The path profile.
        let y = y0 + 20.0 + 5.0 * ROW_H;
        p.text(pos2(x_of(2), y), Align2::LEFT_TOP, "Paths", mono.clone(), DIM);
        let plot = Rect::from_min_max(pos2(x_of(2), y + 16.0), pos2(x_of(2) + col_w, rect.bottom() - 26.0));
        p.line_segment([plot.left_bottom(), plot.right_bottom()], Stroke::new(1.0, EDGE));
        if let Some(h) = h {
            let top = h.taps.iter().map(|t| t.1).fold(1e-9, f32::max);
            let lo = h.taps.iter().map(|t| t.0).fold(0.0, f32::min).min(-0.5) - 0.5;
            let hi = h.taps.iter().map(|t| t.0).fold(0.0, f32::max).max(4.0) + 0.5;
            // 30 dB of range, as a line: power against delay.
            let height = |power: f32| ((10.0 * (power.max(1e-12) / top).log10() + 30.0) / 30.0).clamp(0.0, 1.0) * plot.height();
            let x_of_ms = |ms: f32| plot.left() + (ms - lo) / (hi - lo) * plot.width();
            let step = 1e3 / decarq_core::FS as f32;
            let line: Vec<egui::Pos2> = h
                .profile
                .1
                .iter()
                .enumerate()
                .map(|(i, &power)| (h.profile.0 + i as f32 * step, power))
                .filter(|(ms, _)| (lo..=hi).contains(ms))
                .map(|(ms, power)| pos2(x_of_ms(ms), plot.bottom() - height(power)))
                .collect();
            p.add(egui::Shape::line(line, Stroke::new(1.5, BLUE)));
            // A mark on each path that the receiver uses.
            for &(ms, power) in &h.taps {
                p.circle_filled(pos2(x_of_ms(ms), plot.bottom() - height(power)), 2.5, GOOD);
            }
            p.text(plot.left_bottom() + vec2(0.0, 3.0), Align2::LEFT_TOP, format!("{lo:.1} ms"), FontId::monospace(11.0), DIM);
            p.text(plot.right_bottom() + vec2(0.0, 3.0), Align2::RIGHT_TOP, format!("{hi:.1} ms, 30 dB"), FontId::monospace(11.0), DIM);
        }
    }

    fn constellation(&mut self, ui: &mut Ui, rect: Rect) {
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 2.0, PANEL);
        p.rect_stroke(rect, 2.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);
        // The newest burst: a data burst has its symbols in the report; each
        // other burst has the chips of its preamble and its control symbols.
        // A data burst that is still coming in comes first: its symbols
        // build up while the burst comes in.
        let live = self.view.live.as_ref();
        let other = self.view.heard.as_ref().filter(|h| h.what != "DATA" && !h.points.is_empty() && live.is_none());
        let r = self.view.report.as_ref().filter(|_| other.is_none() && live.is_none());
        let title = match (live, other, r) {
            (Some(l), _, _) => format!("{} symbols in, {:.0} %, level {}", l.points.len(), 100.0 * l.bits.0 as f32 / l.bits.1.max(1) as f32, level_name(l.profile, l.level)),
            (_, Some(h), _) => format!("{} symbols, {}", h.points.len(), h.what),
            (_, None, Some(r)) if r.block_chips > 0 => format!("{} blocks of {} chips, data removed, level {}", r.points.len(), r.block_chips, level_name(r.profile, r.level)),
            (_, None, Some(r)) => format!("{} symbols, level {}", r.points.len(), level_name(r.profile, r.level)),
            _ => "Symbols".to_string(),
        };
        p.text(rect.left_top() + vec2(10.0, 8.0), Align2::LEFT_TOP, title, FontId::proportional(12.0), BLUE);
        // The received mode takes the lower part (Arclamp picked mockup 2: a
        // large modcod and tags).
        let mode_h = 74.0;
        let side = (rect.width() - 24.0).min(rect.height() - 40.0 - mode_h);
        let sq = Rect::from_center_size(pos2(rect.center().x, rect.top() + 28.0 + side / 2.0), vec2(side, side));
        self.mode(&p, Rect::from_min_max(pos2(rect.left() + 10.0, rect.bottom() - mode_h), pos2(rect.right() - 10.0, rect.bottom() - 6.0)));
        p.line_segment([sq.center_top(), sq.center_bottom()], Stroke::new(1.0, EDGE));
        p.line_segment([sq.left_center(), sq.right_center()], Stroke::new(1.0, EDGE));
        // Scale: the corner point of 256QAM is at 1.15 for unit mean power.
        let scale = side / 2.0 / 1.45;
        let (points, mut colour, level) = match (live, other, r) {
            // Not decoded yet: the colour of the text.
            (Some(l), _, _) => (&l.points, TEXT, levels(l.profile).get(l.level)),
            (_, Some(h), _) => (&h.points, GOOD, None),
            (_, None, Some(r)) => (&r.points, if r.frames_ok == r.frames { GOOD } else { WARN }, levels(r.profile).get(r.level)),
            _ => return,
        };
        // An MFSK burst shows two bands of bit decisions, at +0.8 and -0.8.
        // The colour is from the mean distance of the points to their band.
        let mfsk = level.is_some_and(|l| matches!(l.wave, Wave::Mfsk { .. }));
        let scale = if mfsk { side / 2.0 / 1.0 } else { scale };
        if mfsk && !points.is_empty() && live.is_none() {
            let far = points.iter().map(|z| (0.8 - z.im.abs()).abs() / 0.8).sum::<f32>() / points.len() as f32;
            colour = if far < 0.2 { GOOD } else if far < 0.45 { WARN } else { BAD };
        }
        // The points go into a picture with the physical pixels of the
        // square, made again only when the points change. Before, each frame
        // drew each point as a shape: thousands of shapes.
        let ppp = ui.ctx().pixels_per_point();
        let n = ((side * ppp).round() as usize).max(8);
        let key = {
            use std::hash::{Hash, Hasher};
            let mut k = std::collections::hash_map::DefaultHasher::new();
            (n, points.len(), colour.to_array()).hash(&mut k);
            for z in points.iter().step_by((points.len() / 64).max(1)).chain(points.last()) {
                (z.re.to_bits(), z.im.to_bits()).hash(&mut k);
            }
            k.finish()
        };
        if key != self.dots_key || self.dots.is_none() {
            self.dots_key = key;
            let mut pixels = vec![Color32::TRANSPARENT; n * n];
            let dot = colour.gamma_multiply(0.75);
            // One physical pixel for each point; two at a scale of 1.5 or more.
            let big = usize::from(ppp >= 1.5) + 1;
            let k = n as f32 / side;
            for z in points {
                let x = (n as f32 / 2.0 + z.re * scale * k).floor();
                let y = (n as f32 / 2.0 - z.im * scale * k).floor();
                if x < 0.0 || y < 0.0 {
                    continue;
                }
                let (x, y) = (x as usize, y as usize);
                for dy in 0..big {
                    for dx in 0..big {
                        if x + dx < n && y + dy < n {
                            pixels[(y + dy) * n + x + dx] = dot;
                        }
                    }
                }
            }
            let image = ColorImage::new([n, n], pixels);
            match &mut self.dots {
                Some(t) => t.set(image, TextureOptions::NEAREST),
                None => self.dots = Some(ui.ctx().load_texture("symbols", image, TextureOptions::NEAREST)),
            }
        }
        if let Some(t) = &self.dots {
            let at = pos2((sq.left() * ppp).round() / ppp, (sq.top() * ppp).round() / ppp);
            p.image(t.id(), Rect::from_min_size(at, vec2(n as f32 / ppp, n as f32 / ppp)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }

    /// The mode of the data burst that comes in (from its header), else of
    /// the last one: the large name and code rate, then two rows of tags.
    fn mode(&self, p: &egui::Painter, rect: Rect) {
        let found = match &self.view.live {
            Some(l) => mode_tags(l.profile, l.level, Some(l.guard)),
            None => self.view.report.as_ref().and_then(|r| mode_tags(r.profile, r.level, r.guard)),
        };
        let Some((name, rate, tags)) = found else {
            p.text(rect.left_top(), Align2::LEFT_TOP, "No data burst yet", FontId::proportional(12.0), DIM);
            return;
        };
        let big = p.layout_no_wrap(name, FontId::proportional(20.0), GOOD);
        let w = big.size().x;
        p.galley(rect.left_top(), big, GOOD);
        p.text(pos2(rect.left() + w + 8.0, rect.top() + 20.0), Align2::LEFT_BOTTOM, rate, FontId::monospace(15.0), WARN);
        let mut x = rect.left();
        let mut y = rect.top() + 28.0;
        for (text, colour) in tags {
            let g = p.layout_no_wrap(text, FontId::monospace(11.0), colour);
            let box_w = g.size().x + 8.0;
            // Row 1: level, interval, guard. Row 2: frames and rate.
            if (colour == DIM && x > rect.left() && y < rect.top() + 40.0) || x + box_w > rect.right() {
                x = rect.left();
                y += 20.0;
            }
            let r = Rect::from_min_size(pos2(x, y), vec2(box_w, 16.0));
            p.rect_stroke(r, 1.0, Stroke::new(1.0, colour), StrokeKind::Inside);
            p.galley(pos2(x + 4.0, y + 8.0 - g.size().y / 2.0), g, colour);
            x += box_w + 4.0;
        }
    }

    /// A half-circle meter. `frac` is the needle from 0 (left) to 1 (right);
    /// `zones` are the coloured parts of the arc.
    fn meter(ui: &mut Ui, rect: Rect, name: &str, value: String, frac: Option<f32>, zones: &[(f32, f32, Color32)]) {
        let p = ui.painter_at(rect);
        let radius = (rect.width() / 2.0 - 8.0).min(rect.height() - 34.0);
        let c = pos2(rect.center().x, rect.top() + radius + 6.0);
        let at = |f: f32, r: f32| -> Pos2 {
            let a = std::f32::consts::PI * (1.0 - f);
            pos2(c.x + r * a.cos(), c.y - r * a.sin())
        };
        for &(a, b, colour) in zones {
            let pts: Vec<Pos2> = (0..=24).map(|i| at(a + (b - a) * i as f32 / 24.0, radius)).collect();
            p.add(egui::Shape::line(pts, Stroke::new(3.0, colour)));
        }
        for i in 0..=10 {
            p.line_segment([at(i as f32 / 10.0, radius - 6.0), at(i as f32 / 10.0, radius - 11.0)], Stroke::new(1.0, DIM));
        }
        p.text(pos2(c.x, c.y - radius * 0.42), Align2::CENTER_CENTER, name, FontId::proportional(14.0), TEXT);
        if let Some(f) = frac {
            p.line_segment([c, at(f.clamp(0.0, 1.0), radius - 8.0)], Stroke::new(2.0, TEXT));
        }
        p.circle_filled(c, 4.0, BLUE);
        p.text(pos2(c.x, c.y + 8.0), Align2::CENTER_TOP, value, FontId::monospace(12.0), if frac.is_some() { TEXT } else { DIM });
    }

    fn lamps(&self, ui: &mut Ui, rect: Rect) {
        let p = ui.painter_at(rect);
        let label = self.view.on_air.as_ref().map(|(l, _)| l.as_str()).unwrap_or("");
        let own = self.view.on_air.as_ref().is_some_and(|(_, own)| *own);
        let names = ["CONNECT", "DATA", "ACK", "REPEAT", "TURN", "IDLE", "DISC"];
        let lit = |n: &str| match n {
            "CONNECT" => label.starts_with("CONNECT") || label.starts_with("ACCEPT"),
            "DATA" => label.starts_with("DATA") && !label.contains("repeat"),
            "REPEAT" => label.contains("repeat"),
            "ACK" => label.starts_with("ACK"),
            "TURN" => label.starts_with("TURN"),
            "DISC" => label.starts_with("DISCONNECT"),
            _ => label.is_empty(),
        };
        let w = rect.width() / 2.0 - 2.0;
        let h = (rect.height() - 9.0) / 4.0;
        for (i, n) in names.iter().enumerate() {
            let cell = if i == 0 {
                Rect::from_min_size(rect.left_top(), vec2(rect.width(), h))
            } else {
                let k = i - 1;
                Rect::from_min_size(rect.left_top() + vec2((k % 2) as f32 * (w + 4.0), (1 + k / 2) as f32 * (h + 3.0)), vec2(w, h))
            };
            let on = lit(n);
            let (fill, edge, text) = match (on, own) {
                (false, _) => (PANEL, EDGE, DIM),
                (true, true) if *n != "IDLE" => (Color32::from_rgb(0x5a, 0x45, 0x08), WARN, WARN),
                (true, _) => (Color32::from_rgb(0x14, 0x4a, 0x14), GOOD, GOOD),
            };
            p.rect_filled(cell, 1.0, fill);
            p.rect_stroke(cell, 1.0, Stroke::new(1.0, edge), StrokeKind::Inside);
            p.text(cell.center(), Align2::CENTER_CENTER, *n, FontId::proportional(11.0), text);
        }
    }

    fn waterfall(&mut self, ui: &mut Ui, height: f32) {
        let _t = Timer(std::time::Instant::now(), 2);
        let (response, p) = ui.allocate_painter(vec2(ui.available_width(), height), Sense::hover());
        // The picture has exactly the physical pixels of the widget: no scale
        // on the GPU, so no row or bin drops out.
        let ppp = ui.ctx().pixels_per_point();
        let rect = Rect::from_min_max(
            pos2((response.rect.left() * ppp).round() / ppp, (response.rect.top() * ppp).round() / ppp),
            pos2((response.rect.right() * ppp).round() / ppp, (response.rect.bottom() * ppp).round() / ppp),
        );
        let size = [((rect.width() * ppp).round() as usize).max(8), ((rect.height() * ppp).round() as usize).max(8)];
        // The texture is a ring: row n of the data is at texture row
        // (-n) mod h. A new row writes one texture row (Arclamp, on an 8th
        // gen Core: the window got choppy; before, each new row drew the
        // whole picture again).
        let [w, h] = size;
        let row_of = |shown: &std::collections::VecDeque<[u8; BINS]>, total: u64, n: u64| -> Option<Vec<Color32>> {
            let back = total.checked_sub(n + 1)?;
            let row = shown.get(shown.len().checked_sub(1 + usize::try_from(back).ok()?)?)?;
            Some(pixel_row(row, w))
        };
        let ring = |n: u64| ((h as u64 - n % h as u64) % h as u64) as usize;
        let new = self.shown_total.wrapping_sub(self.drawn_rows);
        if size != self.drawn_size || self.texture.is_none() || self.drawn_rows > self.shown_total || new >= h as u64 {
            let mut pixels = vec![heat(0); w * h];
            for back in 0..h as u64 {
                let Some(n) = self.shown_total.checked_sub(back + 1) else { break };
                let Some(row) = row_of(&self.shown, self.shown_total, n) else { break };
                let y = ring(n);
                pixels[y * w..(y + 1) * w].copy_from_slice(&row);
            }
            let image = ColorImage::new(size, pixels);
            match &mut self.texture {
                Some(t) => t.set(image, TextureOptions::NEAREST),
                None => self.texture = Some(ui.ctx().load_texture("waterfall", image, TextureOptions::NEAREST)),
            }
        } else if let Some(t) = &mut self.texture {
            for n in self.drawn_rows..self.shown_total {
                if let Some(row) = row_of(&self.shown, self.shown_total, n) {
                    t.set_partial([0, ring(n)], ColorImage::new([w, 1], row), TextureOptions::NEAREST);
                }
            }
        }
        self.drawn_rows = self.shown_total;
        self.drawn_size = size;
        let Some(texture) = &self.texture else { return };
        // The newest row is at the top: texture rows from `top` to the end,
        // then from 0 to `top`.
        let top = self.shown_total.checked_sub(1).map_or(0, ring);
        let split = rect.top() + (h - top) as f32 / ppp;
        let v = top as f32 / h as f32;
        p.image(texture.id(), Rect::from_min_max(rect.min, pos2(rect.right(), split)), Rect::from_min_max(pos2(0.0, v), pos2(1.0, 1.0)), Color32::WHITE);
        if top > 0 {
            p.image(texture.id(), Rect::from_min_max(pos2(rect.left(), split), rect.max), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, v)), Color32::WHITE);
        }
        // The limits of the profile: 1500 Hz centre, on a 0 to 3000 Hz axis.
        let half = self.view.width.width_hz() as f32 / 2.0;
        for hz in [1500.0 - half, 1500.0 + half] {
            let x = rect.left() + hz / 3000.0 * rect.width();
            p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, Color32::WHITE));
        }
        for hz in [500, 1000, 1500, 2000, 2500] {
            let x = rect.left() + hz as f32 / 3000.0 * rect.width();
            let text = p.layout_no_wrap(format!("{hz}"), FontId::monospace(11.0), TEXT);
            let at = pos2(x - text.size().x / 2.0, rect.top() + 2.0);
            p.rect_filled(Rect::from_min_size(at, text.size()).expand(2.0), 0.0, Color32::from_black_alpha(190));
            p.galley(at, text, TEXT);
        }
        p.rect_stroke(rect, 0.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);
    }

    fn terminal(&mut self, ui: &mut Ui, height: f32) {
        ui.horizontal(|ui| {
            let w = ui.available_width();
            ui.allocate_ui(vec2(w * 0.5 - 4.0, height), |ui| {
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical().id_salt("term").max_height(height - 30.0).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                        for (own, text) in &self.view.terminal {
                            let shown: String = if text.chars().count() > 56 { format!("{} ... ({} bytes)", text.chars().take(40).collect::<String>(), text.len()) } else { text.clone() };
                            ui.label(RichText::new(format!("{} {shown}", if *own { ">" } else { "<" })).monospace().color(if *own { WARN } else { GOOD }));
                        }
                    });
                    ui.horizontal(|ui| {
                        let edit = ui.add(egui::TextEdit::singleline(&mut self.entry).hint_text("Message to the other station").desired_width(ui.available_width() - 170.0));
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (ui.button("Send").clicked() || enter) && !self.entry.is_empty() {
                            let text = std::mem::take(&mut self.entry);
                            self.send(Cmd::Send(text));
                        }
                        if !self.view.real && ui.button("Far sends 2 kB").clicked() {
                            self.send(Cmd::FarSend(2000));
                        }
                    });
                });
            });
            ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical().id_salt("log").max_height(height).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                        for line in &self.view.log {
                            ui.label(RichText::new(line).monospace().size(11.0).color(DIM));
                        }
                    });
                });
            });
        });
    }

    pub fn set_limits(&mut self, out: usize, inn: usize) {
        (self.max_out, self.max_in) = (decarq_link::limit_level(out), decarq_link::limit_level(inn));
        self.send(Cmd::Limit(self.max_out, self.max_in));
    }

    /// Two lists for the highest level that the operator permits, out and in.
    fn limits(&mut self, ui: &mut Ui) {
        // All levels, the fastest first. A level stands for its rate: the
        // coherent levels and the flutter levels (MFSK, OFDM-S, D-OFDM) each go up to
        // their highest level at or below it.
        // Level order (Arclamp: the list sorted by rate was "all messed up";
        // "sort them in level order"): 1 to 15, then the flutter levels.
        // The 500 Hz width has 15 coherent levels and 7 flutter levels.
        let width = self.view.width;
        let order = 0..levels(width).len();
        let top = decarq_link::NO_LIMIT;
        let name = |i: usize| {
            let i = if order.contains(&i) { i } else { top };
            let text = format!("Level {}: {}, {:.0} bit/s", i + 1, wave_name(width, i), level_rate(width, i));
            if i == top { format!("No limit ({text})") } else { text }
        };
        let mut changed = false;
        ui.horizontal(|ui| {
            for (label, id, value) in [("Max rate out", "max_out", &mut self.max_out), ("Max rate in", "max_in", &mut self.max_in)] {
                ui.label(RichText::new(label).color(DIM));
                egui::ComboBox::from_id_salt(id).selected_text(name(*value)).width(250.0).show_ui(ui, |ui| {
                    ui.label(RichText::new("OFDM and DSSS").color(DIM));
                    for i in order.clone() {
                        if i == decarq_link::FIRST_MFSK {
                            ui.separator();
                            ui.label(RichText::new("MFSK, OFDM-S and D-OFDM only (flutter)").color(DIM));
                        }
                        changed |= ui.selectable_value(value, i, name(i)).changed();
                    }
                });
                ui.add_space(12.0);
            }
        });
        if changed {
            self.send(Cmd::Limit(self.max_out, self.max_in));
        }
    }

    fn status(&self, ui: &mut Ui) {
        let v = &self.view;
        let lamp = |ui: &mut Ui, name: &str, colour: Color32| {
            let (r, p) = ui.allocate_painter(vec2(12.0, 12.0), Sense::hover());
            p.circle_filled(r.rect.center(), 5.0, colour);
            ui.label(RichText::new(name).color(DIM));
        };
        ui.horizontal(|ui| {
            match &v.on_air {
                Some((_, true)) => lamp(ui, "TX", BAD),
                Some((_, false)) => lamp(ui, "RX", GOOD),
                None => lamp(ui, "RX", EDGE),
            }
            let state = match v.state {
                State::Idle => "Idle".to_string(),
                State::Calling => format!("{} calls {}", v.local, v.far),
                State::Closing => "Disconnect".to_string(),
                _ => format!("{} <-> {}", v.local, v.far),
            };
            ui.label(RichText::new(state).color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if v.real {
                    lamp(ui, "Sound card", GOOD);
                    ui.label(RichText::new(format!("RX load {:.0} %", 100.0 * v.load)).color(DIM));
                } else {
                    lamp(ui, "Simulated link", WARN);
                }
                ui.label(RichText::new(format!("{} Hz", v.width.name())).color(DIM));
                ui.label(RichText::new(format!("in {} B", v.received_bytes)).color(DIM));
                ui.label(RichText::new(format!("out {} B", v.sent_bytes)).color(DIM));
                ui.label(RichText::new(format!("({}) {:.0} bit/s", v.levels.0 + 1, v.rate)).color(TEXT));
                ui.label(RichText::new(format!("{:.0} s", v.time)).color(DIM));
            });
        });
    }
}

thread_local! {
    /// Frame time parts for `DECARQ_PACE`, ms: view copy, symbols, waterfall, whole frame.
    static PROF: std::cell::RefCell<[f64; 4]> = const { std::cell::RefCell::new([0.0; 4]) };
}
struct Timer(std::time::Instant, usize);
impl Drop for Timer {
    fn drop(&mut self) {
        PROF.with(|p| p.borrow_mut()[self.1] = self.0.elapsed().as_secs_f64());
    }
}

impl App {
    /// Lets the waterfall rows out evenly. The nominal speed is 60 rows a
    /// second; it follows the number of rows that wait, so the picture does
    /// not fall behind when the clock of the simulated link is fast.
    fn pace(&mut self) {
        let now = std::time::Instant::now();
        let dt = (now - self.last_frame).as_secs_f64().min(0.1);
        self.last_frame = now;
        if self.pending.len() > 90 {
            // Far behind (a fast clock, or the window was hidden): catch up.
            let skip = self.pending.len() - 4;
            self.shown_total += skip as u64;
            self.shown.extend(self.pending.drain(..skip));
            self.credit = 0.0;
        }
        // Four rows in the queue is the rest state: 67 ms of delay.
        let speed = (1.0 + 0.08 * (self.pending.len() as f64 - 4.0)).clamp(0.7, 4.0);
        self.credit = (self.credit + dt * 60.0 * speed).min(8.0);
        while self.credit >= 1.0 {
            self.credit -= 1.0;
            let Some(row) = self.pending.pop_front() else { break };
            self.shown.push_back(row);
            self.shown_total += 1;
        }
        while self.shown.len() > 2400 {
            self.shown.pop_front();
        }
        if let Some(path) = std::env::var_os("DECARQ_PACE") {
            // For a check with nobody at the keyboard: frame time, rows shown, rows that wait.
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let q = PROF.with(|p| *p.borrow());
                let _ = writeln!(f, "{:.2} {} {} {:.2} {:.2} {:.2} {:.2}", dt * 1e3, self.shown_total, self.pending.len(), q[0] * 1e3, q[1] * 1e3, q[2] * 1e3, q[3] * 1e3);
            }
        }
    }

    /// Stops the engine and starts one for the settings in use.
    fn restart(&mut self) {
        self.send(Cmd::Stop);
        self.handle = if self.settings.real {
            crate::real::start(self.settings.clone(), self.monitor.clone())
        } else {
            let h = crate::engine::start(&self.sim.0, self.sim.1, self.monitor.clone());
            let _ = h.cmd.send(Cmd::Speed(self.speed));
            let _ = h.cmd.send(Cmd::Width(self.settings.width));
            h
        };
        self.send(Cmd::Limit(self.max_out, self.max_in));
        self.drawn_rows = u64::MAX;
        self.pending.clear();
    }

    fn setup(&mut self, ui: &mut Ui) {
        let mut open = self.setup_open;
        let mut apply = false;
        egui::Window::new("Setup").open(&mut open).collapsible(false).resizable(false).show(ui.ctx(), |ui| {
            let d = &mut self.draft;
            egui::Grid::new("setup").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                if self.test {
                    ui.label("Mode");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut d.real, false, "Simulated link");
                        ui.radio_value(&mut d.real, true, "Sound card");
                    });
                    ui.end_row();
                }
                ui.label("My callsign");
                ui.add(egui::TextEdit::singleline(&mut d.call).desired_width(110.0));
                d.call = d.call.to_uppercase();
                ui.end_row();
                let pick = |ui: &mut Ui, id: &str, value: &mut String, names: &[String]| {
                    egui::ComboBox::from_id_salt(id).width(330.0).selected_text(if value.is_empty() { "Default device" } else { value.as_str() }).show_ui(ui, |ui| {
                        ui.selectable_value(value, String::new(), "Default device");
                        for n in names {
                            ui.selectable_value(value, n.clone(), n);
                        }
                    });
                };
                ui.label("Audio from the radio");
                pick(ui, "in", &mut d.input, &self.devices.0);
                ui.end_row();
                ui.label("Audio to the radio");
                pick(ui, "out", &mut d.output, &self.devices.1);
                ui.end_row();
                ui.label("Drive");
                ui.add(egui::Slider::new(&mut d.drive, 0.0..=1.0));
                ui.end_row();
                ui.label("Radio control");
                const KINDS: [(&str, &str); 6] = [
                    ("none", "None (VOX)"),
                    ("rigctld", "Hamlib rigctld"),
                    ("rts", "Serial RTS"),
                    ("dtr", "Serial DTR"),
                    ("ft710", "Yaesu FT-710 (CAT)"),
                    ("ic7300", "Icom IC-7300 (CI-V, address 94h)"),
                ];
                let shown = KINDS.iter().find(|k| k.0 == d.ptt).map_or("None (VOX)", |k| k.1);
                egui::ComboBox::from_id_salt("ptt").width(240.0).selected_text(shown).show_ui(ui, |ui| {
                    for (key, name) in KINDS {
                        ui.selectable_value(&mut d.ptt, key.to_string(), name);
                    }
                });
                ui.end_row();
                if d.ptt != "none" {
                    ui.label(if d.ptt == "rigctld" { "rigctld address" } else { "Serial port" });
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut d.ptt_target).hint_text(if d.ptt == "rigctld" { "127.0.0.1:4532" } else { "COM3" }).desired_width(120.0));
                        if d.ptt != "rigctld" {
                            for p in &self.ports {
                                if ui.small_button(p).clicked() {
                                    d.ptt_target.clone_from(p);
                                }
                            }
                        }
                    });
                    ui.end_row();
                }
                let rig = match d.ptt.as_str() {
                    "ft710" => Some(crate::cat::Rig::Ft710),
                    "ic7300" => Some(crate::cat::Rig::Ic7300),
                    _ => None,
                };
                if let Some(rig) = rig {
                    ui.label("Baud");
                    let name = |b: u32| if b == 0 { format!("Radio default ({})", rig.baud()) } else { b.to_string() };
                    egui::ComboBox::from_id_salt("baud").selected_text(name(d.cat_baud)).show_ui(ui, |ui| {
                        for b in [0, 4800, 9600, 19200, 38400, 57600, 115200] {
                            ui.selectable_value(&mut d.cat_baud, b, name(b));
                        }
                    });
                    ui.end_row();
                    ui.label("At start");
                    ui.checkbox(&mut d.data_mode, format!("Set data mode ({})", rig.data_mode()));
                    ui.end_row();
                }
                ui.label("TX delay");
                ui.add(egui::Slider::new(&mut d.tx_delay_ms, 0..=500).suffix(" ms"));
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Sound card mode keys the transmitter when the station sends.").color(WARN));
            ui.add_space(6.0);
            if ui.button("Apply").clicked() {
                apply = true;
            }
        });
        self.setup_open = open && !apply;
        if apply {
            self.settings = self.draft.clone();
            if let Err(why) = self.settings.save() {
                eprintln!("settings: {why}");
            }
            self.restart();
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let t_start = std::time::Instant::now();
        {
            // The rows go out of the shared view: the window keeps them.
            let mut shared = self.handle.view.lock().unwrap();
            self.pending.extend(std::mem::take(&mut shared.rows));
            self.view = shared.clone();
        }
        PROF.with(|p| p.borrow_mut()[0] = t_start.elapsed().as_secs_f64());
        self.pace();
        self.script();
        // A frame for each refresh of the display (60 Hz or more).
        ui.ctx().request_repaint();

        egui::Panel::top("controls").show(ui, |ui| {
            ui.add_space(4.0);
            self.controls(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(3.0);
            self.limits(ui);
            ui.add_space(3.0);
            self.status(ui);
            ui.add_space(3.0);
        });
        if self.setup_open {
            self.setup(ui);
        }
        egui::CentralPanel::default().show(ui, |ui| {
            let w = ui.available_width();
            // Top: figures and constellation.
            let (top_h, con_w) = (342.0, 268.0);
            let (top, _) = ui.allocate_exact_size(vec2(w, top_h), Sense::hover());
            let split = top.left() + w - con_w - 8.0;
            self.info(ui, Rect::from_min_max(top.min, pos2(split, top.bottom())));
            let t = std::time::Instant::now();
            self.constellation(ui, Rect::from_min_max(pos2(split + 8.0, top.top()), top.max));
            PROF.with(|p| p.borrow_mut()[1] = t.elapsed().as_secs_f64());
            ui.add_space(6.0);

            // Middle: meters and lamps.
            let (mid, _) = ui.allocate_exact_size(vec2(w, 112.0), Sense::hover());
            let lamps_w = 150.0;
            let mw = (w - lamps_w - 16.0) / 4.0;
            let cell = |i: usize| {
                let x = mid.left() + if i < 2 { i as f32 * mw } else { 2.0 * mw + lamps_w + 16.0 + (i - 2) as f32 * mw };
                Rect::from_min_size(pos2(x, mid.top()), vec2(mw, mid.height()))
            };
            let v = &self.view;
            let (_, inn, snr) = v.levels;
            let live = v.state != State::Idle && v.state != State::Calling && snr.is_finite();
            let margin = levels(v.width).get(inn).map(|l| snr - l.snr_db).filter(|_| live && v.report.is_some());
            let heard = v.heard.as_ref().filter(|_| live);
            Self::meter(
                ui,
                cell(0),
                "VU",
                format!("Audio in {:.0} dBFS", v.audio_db),
                Some((v.audio_db + 60.0) / 60.0),
                &[(0.0, 0.2, WARN), (0.2, 0.85, GOOD), (0.85, 1.0, BAD)],
            );
            Self::meter(
                ui,
                cell(1),
                "Margin",
                margin.map_or("Margin -".into(), |m| format!("Margin {m:+.1} dB")),
                margin.map(|m| (m + 5.0) / 15.0),
                &[(0.0, 0.27, BAD), (0.27, 0.4, WARN), (0.4, 1.0, GOOD)],
            );
            self.lamps(ui, Rect::from_min_size(pos2(mid.left() + 2.0 * mw + 8.0, mid.top() + 4.0), vec2(lamps_w, mid.height() - 8.0)));
            Self::meter(
                ui,
                cell(2),
                "AFC",
                heard.map_or("AFC -".into(), |h| format!("AFC {:+.1} Hz", h.offset_hz)),
                heard.map(|h| (h.offset_hz + 100.0) / 200.0),
                &[(0.0, 0.15, WARN), (0.15, 0.85, GOOD), (0.85, 1.0, WARN)],
            );
            Self::meter(
                ui,
                cell(3),
                "S/N",
                if live { format!("S/N (2400 Hz) {snr:.1} dB") } else { "S/N -".into() },
                live.then_some((snr + 20.0) / 60.0),
                &[(0.0, 0.12, BAD), (0.12, 0.3, WARN), (0.3, 1.0, GOOD)],
            );
            ui.add_space(6.0);

            // Bottom: the waterfall, then the terminal and the burst log.
            let rest = ui.available_height();
            let term_h = (rest * 0.45).clamp(110.0, 140.0);
            self.waterfall(ui, (rest - term_h - 8.0).max(60.0));
            ui.add_space(6.0);
            self.terminal(ui, term_h - 4.0);
        });
        PROF.with(|p| p.borrow_mut()[3] = t_start.elapsed().as_secs_f64());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_frequencies() {
        assert_eq!(parse_hz("14.105.000"), Some(14_105_000));
        assert_eq!(parse_hz("14.105"), Some(14_105_000));
        assert_eq!(parse_hz("7.0475"), Some(7_047_500));
        assert_eq!(parse_hz("14105"), Some(14_105_000));
        assert_eq!(parse_hz("14"), Some(14_000_000));
        assert_eq!(parse_hz("3585000"), Some(3_585_000));
        assert_eq!(parse_hz("abc"), None);
        assert_eq!(show_hz(14_105_000), "14.105.000");
        assert_eq!(show_hz(3_585_500), "3.585.500");
    }
}
