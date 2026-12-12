//! The window: link, FEC and sounding figures with the constellation at the
//! top, meters and burst lamps in the middle, the waterfall and the terminal
//! below, and a status bar.

use crate::engine::{BINS, Cmd, FAR, Handle, LOCAL, View};
use decarq_core::Profile;
use decarq_link::station::State;
use decarq_link::{LEVELS, Level, Wave};
use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2,
};

const PANEL: Color32 = Color32::from_rgb(0x1f, 0x22, 0x28);
const EDGE: Color32 = Color32::from_rgb(0x33, 0x37, 0x3f);
const DIM: Color32 = Color32::from_rgb(0x8b, 0x91, 0x9c);
const TEXT: Color32 = Color32::from_rgb(0xd8, 0xdb, 0xe0);
const GOOD: Color32 = Color32::from_rgb(0x5d, 0xca, 0xa5);
const WARN: Color32 = Color32::from_rgb(0xef, 0x9f, 0x27);
const BAD: Color32 = Color32::from_rgb(0xe2, 0x4b, 0x4a);
const BLUE: Color32 = Color32::from_rgb(0x37, 0x8a, 0xdd);

const CHANNELS: [&str; 8] = ["awgn", "mq", "mm", "md", "nvis", "hm", "hd", "flutter"];

pub struct App {
    handle: Handle,
    view: View,
    texture: Option<TextureHandle>,
    image: ColorImage,
    drawn_size: [usize; 2],
    drawn_rows: u64,
    entry: String,
    snr: f32,
    speed: f32,
    auto: bool,
    auto_step: u8,
    monitor: std::sync::Arc<crate::monitor::Shared>,
    /// The open speakers, or why they did not open.
    speakers: Option<Result<(cpal::Stream, String), String>>,
}

fn level_name(i: usize) -> String {
    let Some(l) = LEVELS.get(i) else { return "-".to_string() };
    let wave = match l.wave {
        Wave::Dsss { sf, qpsk } => format!("DSSS {} SF{sf}", if qpsk { "QPSK" } else { "BPSK" }),
        Wave::Ofdm { qam, .. } => format!("OFDM {}", qam.name()),
    };
    format!("{}, {wave}", i + 1)
}

fn code_name(l: &Level) -> String {
    let family = if l.frame.k() <= 256 { "polar" } else { "LDPC" };
    format!("{family} {}, rate {:.2}", l.frame.k(), l.frame.k() as f32 / l.bits as f32)
}

/// Blue to green to yellow, for the waterfall.
fn heat(v: u8) -> Color32 {
    let t = f32::from(v) / 255.0;
    let mix = |a: [f32; 3], b: [f32; 3], u: f32| Color32::from_rgb((a[0] + (b[0] - a[0]) * u) as u8, (a[1] + (b[1] - a[1]) * u) as u8, (a[2] + (b[2] - a[2]) * u) as u8);
    let stops = [[6.0, 10.0, 22.0], [10.0, 52.0, 110.0], [29.0, 158.0, 117.0], [239.0, 220.0, 90.0]];
    let x = (t * 3.0).min(2.999);
    mix(stops[x as usize], stops[x as usize + 1], x.fract())
}

impl App {
    pub fn new(handle: Handle, speed: f32, auto: bool, monitor: std::sync::Arc<crate::monitor::Shared>) -> App {
        let view = handle.view.lock().unwrap().clone();
        let snr = view.snr_db;
        App {
            handle,
            view,
            texture: None,
            image: ColorImage::filled([8, 8], heat(0)),
            drawn_size: [0, 0],
            drawn_rows: 0,
            entry: String::new(),
            snr,
            speed,
            auto,
            auto_step: 0,
            monitor,
            speakers: None,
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
                self.send(Cmd::Connect);
                self.auto_step = 1;
            }
            1 if connected => {
                self.send(Cmd::Send("Good morning. This is a test of the DecARQ link.".to_string()));
                self.send(Cmd::Send("x".repeat(3000)));
                self.send(Cmd::FarSend(6000));
                self.auto_step = 2;
            }
            _ => {}
        }
    }

    fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("DecARQ").strong().color(TEXT));
            ui.label(RichText::new(LOCAL).color(GOOD));
            ui.separator();
            let connected = self.view.state != State::Idle;
            if connected {
                if ui.button("Disconnect").clicked() {
                    self.send(Cmd::Disconnect);
                }
            } else if ui.button(format!("Connect to {FAR}")).clicked() {
                self.send(Cmd::Connect);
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
                self.speakers = Some(crate::monitor::open(self.monitor.clone()));
            }
            let mut volume = self.monitor.volume();
            if ui.add_enabled(on, egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false).text("volume")).changed() {
                self.monitor.set_volume(volume);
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
        p.rect_filled(rect, 6.0, PANEL);
        p.rect_stroke(rect, 6.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);
        let mono = FontId::monospace(12.0);
        let head = FontId::proportional(12.0);
        let col = rect.width() / 2.0;
        let block = |x: f32, y: f32, title: &str, rows: &[(&str, String, Color32)]| {
            p.text(pos2(x, y), Align2::LEFT_TOP, title, head.clone(), BLUE);
            for (i, (k, val, colour)) in rows.iter().enumerate() {
                let yy = y + 18.0 + 16.0 * i as f32;
                p.text(pos2(x, yy), Align2::LEFT_TOP, *k, mono.clone(), DIM);
                p.text(pos2(x + 104.0, yy), Align2::LEFT_TOP, val, mono.clone(), *colour);
            }
        };
        let (out, inn, snr) = v.levels;
        let live = v.state != State::Idle && v.state != State::Calling;
        let turn = match v.state {
            State::Sending => "this station",
            State::Offering => "offered",
            State::Receiving => "other station",
            _ => "-",
        };
        // Margin: the smoothed SNR against the SNR at which the rate control
        // selects the level of the incoming data.
        // No incoming data burst yet: no level in and no margin.
        let got = live && v.report.is_some();
        let margin = LEVELS.get(inn).map(|l| snr - l.snr_db).filter(|m| got && m.is_finite());
        let next = LEVELS.get(inn + 1).map(|l| l.snr_db - snr).filter(|m| got && m.is_finite());
        let x0 = rect.left() + 12.0;
        let x1 = rect.left() + col + 6.0;
        let y0 = rect.top() + 10.0;
        block(
            x0,
            y0,
            "Link",
            &[
                ("Level out", if live { level_name(out) } else { "-".into() }, TEXT),
                ("Level in", if got { level_name(inn) } else { "-".into() }, TEXT),
                ("Rate", format!("{:.0} bit/s", v.rate), TEXT),
                ("Turn", turn.to_string(), TEXT),
                ("Queue", format!("{} B", v.queue), TEXT),
                (
                    "Margin",
                    margin.map_or("-".into(), |m| format!("{m:+.1} dB")),
                    margin.map_or(DIM, |m| if m >= 1.0 { GOOD } else if m >= -1.0 { WARN } else { BAD }),
                ),
                ("Next level", next.map_or("-".into(), |n| format!("{n:.1} dB more")), DIM),
            ],
        );
        let r = v.report.as_ref();
        let fec: Vec<(&str, String, Color32)> = match r.and_then(|r| LEVELS.get(r.level).map(|l| (r, l))) {
            Some((r, l)) => {
                let all = r.frames_ok == r.frames;
                vec![
                    ("Code", code_name(l), TEXT),
                    ("Frames", format!("{} of {} right", r.frames_ok, r.frames), if all { GOOD } else { WARN }),
                    (
                        "Bits corrected",
                        if r.bits > 0 { format!("{:.2} %", 100.0 * r.bit_errors as f32 / r.bits as f32) } else { "-".into() },
                        TEXT,
                    ),
                    ("Bursts added", format!("{}", r.bursts_added), if r.bursts_added > 1 { WARN } else { TEXT }),
                    ("Pilot SNR", r.pilot_snr_db.map_or("-".into(), |s| format!("{s:.1} dB")), TEXT),
                    ("Repeats out", if v.bursts.0 > 0 { format!("{:.0} %", 100.0 * v.bursts.1 as f32 / v.bursts.0 as f32) } else { "-".into() }, TEXT),
                ]
            }
            None => vec![("Code", "-".into(), DIM), ("Frames", "-".into(), DIM), ("Bits corrected", "-".into(), DIM)],
        };
        block(x1, y0, "FEC, last data burst in", &fec);
        let y1 = y0 + 18.0 + 16.0 * 7.0 + 10.0;
        let h = v.heard.as_ref();
        block(
            x0,
            y1,
            "Sounding, last burst heard",
            &[
                ("Burst", h.map_or("-".into(), |h| format!("{}, {:.0} s ago", h.what, (v.time - h.time).max(0.0))), TEXT),
                ("SNR", h.map_or("-".into(), |h| format!("{:.1} dB", h.snr_db)), TEXT),
                ("Delay span", h.map_or("-".into(), |h| format!("{:.2} ms", h.span_ms)), TEXT),
                ("Doppler", h.map_or("-".into(), |h| format!("{:.2} Hz", h.doppler_hz)), TEXT),
                ("Offset", h.map_or("-".into(), |h| format!("{:+.1} Hz", h.offset_hz)), TEXT),
            ],
        );
        // The path profile.
        p.text(pos2(x1, y1), Align2::LEFT_TOP, "Path profile", head, BLUE);
        let plot = Rect::from_min_max(pos2(x1, y1 + 20.0), pos2(rect.right() - 12.0, y1 + 18.0 + 16.0 * 5.0 - 14.0));
        p.line_segment([plot.left_bottom(), plot.right_bottom()], Stroke::new(1.0, EDGE));
        if let Some(h) = h {
            let top = h.taps.iter().map(|t| t.1).fold(1e-9, f32::max);
            let lo = h.taps.iter().map(|t| t.0).fold(0.0, f32::min).min(-0.5);
            let hi = h.taps.iter().map(|t| t.0).fold(0.0, f32::max).max(4.0);
            for &(ms, power) in &h.taps {
                let x = plot.left() + (ms - lo) / (hi - lo) * plot.width();
                // 30 dB of range.
                let hgt = ((10.0 * (power / top).log10() + 30.0) / 30.0).clamp(0.03, 1.0) * plot.height();
                p.line_segment([pos2(x, plot.bottom()), pos2(x, plot.bottom() - hgt)], Stroke::new(4.0, BLUE));
            }
            p.text(plot.left_bottom() + vec2(0.0, 3.0), Align2::LEFT_TOP, format!("{lo:.1} ms"), FontId::monospace(11.0), DIM);
            p.text(plot.right_bottom() + vec2(0.0, 3.0), Align2::RIGHT_TOP, format!("{hi:.1} ms, 30 dB range"), FontId::monospace(11.0), DIM);
        }
    }

    fn constellation(&self, ui: &mut Ui, rect: Rect) {
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 6.0, PANEL);
        p.rect_stroke(rect, 6.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);
        let r = self.view.report.as_ref();
        let title = r.map_or("Symbols".to_string(), |r| format!("{} symbols, level {}", r.points.len(), level_name(r.level)));
        p.text(rect.left_top() + vec2(10.0, 8.0), Align2::LEFT_TOP, title, FontId::proportional(12.0), BLUE);
        let side = (rect.width() - 24.0).min(rect.height() - 40.0);
        let sq = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 10.0 - side / 2.0), vec2(side, side));
        p.line_segment([sq.center_top(), sq.center_bottom()], Stroke::new(1.0, EDGE));
        p.line_segment([sq.left_center(), sq.right_center()], Stroke::new(1.0, EDGE));
        let Some(r) = r else { return };
        // Scale: the corner point of 256QAM is at 1.15 for unit mean power.
        let scale = side / 2.0 / 1.45;
        let colour = if r.frames_ok == r.frames { GOOD } else { WARN };
        for z in &r.points {
            let q = pos2(sq.center().x + z.re * scale, sq.center().y - z.im * scale);
            if sq.contains(q) {
                p.rect_filled(Rect::from_center_size(q, vec2(1.2, 1.2)), 0.0, colour.gamma_multiply(0.75));
            }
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
            p.add(egui::Shape::line(pts, Stroke::new(5.0, colour)));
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
                (true, true) if *n != "IDLE" => (Color32::from_rgb(0x63, 0x38, 0x06), WARN, Color32::from_rgb(0xfa, 0xc7, 0x75)),
                (true, _) => (Color32::from_rgb(0x08, 0x50, 0x41), GOOD, Color32::from_rgb(0x9f, 0xe1, 0xcb)),
            };
            p.rect_filled(cell, 4.0, fill);
            p.rect_stroke(cell, 4.0, Stroke::new(1.0, edge), StrokeKind::Inside);
            p.text(cell.center(), Align2::CENTER_CENTER, *n, FontId::proportional(11.0), text);
        }
    }

    fn waterfall(&mut self, ui: &mut Ui, height: f32) {
        let (response, p) = ui.allocate_painter(vec2(ui.available_width(), height), Sense::hover());
        // The picture has exactly the physical pixels of the widget: no scale
        // on the GPU, so no row or bin drops out.
        let ppp = ui.ctx().pixels_per_point();
        let rect = Rect::from_min_max(
            pos2((response.rect.left() * ppp).round() / ppp, (response.rect.top() * ppp).round() / ppp),
            pos2((response.rect.right() * ppp).round() / ppp, (response.rect.bottom() * ppp).round() / ppp),
        );
        let size = [((rect.width() * ppp).round() as usize).max(8), ((rect.height() * ppp).round() as usize).max(8)];
        if self.view.rows_total != self.drawn_rows || size != self.drawn_size {
            self.drawn_rows = self.view.rows_total;
            self.drawn_size = size;
            let [w, h] = size;
            let mut pixels = vec![heat(0); w * h];
            // One row of data for each pixel row, the newest at the top.
            for (y, row) in self.view.rows.iter().rev().take(h).enumerate() {
                for x in 0..w {
                    // The strongest of the bins in this pixel; with fewer
                    // bins than pixels, between two bins.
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
                    pixels[y * w + x] = heat(v);
                }
            }
            self.image = ColorImage::new(size, pixels);
            match &mut self.texture {
                Some(t) => t.set(self.image.clone(), TextureOptions::NEAREST),
                None => self.texture = Some(ui.ctx().load_texture("waterfall", self.image.clone(), TextureOptions::NEAREST)),
            }
        }
        let Some(texture) = &self.texture else { return };
        p.image(texture.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        // The limits of the profile: 1500 Hz centre, on a 0 to 3000 Hz axis.
        let half = Profile::P2400.width_hz() as f32 / 2.0;
        for hz in [1500.0 - half, 1500.0 + half] {
            let x = rect.left() + hz / 3000.0 * rect.width();
            p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, BAD));
        }
        for hz in [500, 1000, 1500, 2000, 2500] {
            let x = rect.left() + hz as f32 / 3000.0 * rect.width();
            let text = p.layout_no_wrap(format!("{hz}"), FontId::monospace(11.0), TEXT);
            let at = pos2(x - text.size().x / 2.0, rect.top() + 2.0);
            p.rect_filled(Rect::from_min_size(at, text.size()).expand(2.0), 2.0, Color32::from_black_alpha(190));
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
                        if ui.button("Far sends 2 kB").clicked() {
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
                State::Calling => format!("{LOCAL} calls {FAR}"),
                State::Closing => "Disconnect".to_string(),
                _ => format!("{LOCAL} <-> {FAR}"),
            };
            ui.label(RichText::new(state).color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                lamp(ui, "Simulated link", WARN);
                ui.label(RichText::new("2400").color(DIM));
                ui.label(RichText::new(format!("in {} B", v.received_bytes)).color(DIM));
                ui.label(RichText::new(format!("out {} B", v.sent_bytes)).color(DIM));
                ui.label(RichText::new(format!("({}) {:.0} bit/s", v.levels.0 + 1, v.rate)).color(TEXT));
                ui.label(RichText::new(format!("{:.0} s", v.time)).color(DIM));
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.view = self.handle.view.lock().unwrap().clone();
        self.script();
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));

        egui::Panel::top("controls").show(ui, |ui| {
            ui.add_space(4.0);
            self.controls(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(3.0);
            self.status(ui);
            ui.add_space(3.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            let w = ui.available_width();
            // Top: figures and constellation.
            let top_h = 268.0;
            let (top, _) = ui.allocate_exact_size(vec2(w, top_h), Sense::hover());
            let split = top.left() + w - top_h - 8.0;
            self.info(ui, Rect::from_min_max(top.min, pos2(split, top.bottom())));
            self.constellation(ui, Rect::from_min_max(pos2(split + 8.0, top.top()), top.max));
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
            let margin = LEVELS.get(inn).map(|l| snr - l.snr_db).filter(|_| live && v.report.is_some());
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
            let term_h = (rest * 0.45).clamp(110.0, 220.0);
            self.waterfall(ui, (rest - term_h - 8.0).max(60.0));
            ui.add_space(6.0);
            self.terminal(ui, term_h - 4.0);
        });
    }
}
