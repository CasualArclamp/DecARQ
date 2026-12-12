//! `decarq-chat`: a chat window with file transfer, on the TCP interface of
//! the DecARQ modem (`decarq-gui`, see `docs/HOST-API.md`).
//!
//! Flags: --host H, --port P, --dir D. For a run with nobody at the keyboard:
//! --connect CALL, --say TEXT, --file PATH (done in this sequence).
#![cfg_attr(windows, windows_subsystem = "windows")]

use decarq_chat::{Client, Event};
use eframe::egui::{self, Color32, FontId, RichText, Stroke, TextEdit, Ui, vec2};
use std::path::PathBuf;

const GOOD: Color32 = Color32::from_rgb(110, 220, 110);
const WARN: Color32 = Color32::from_rgb(240, 200, 80);
const BAD: Color32 = Color32::from_rgb(230, 110, 110);
const DIM: Color32 = Color32::from_gray(140);

#[derive(Clone, PartialEq)]
struct Settings {
    host: String,
    port: u16,
    dir: String,
    to: String,
}

fn settings_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("DecARQ").join("chat.txt"))
}

impl Settings {
    fn load() -> Settings {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
        let mut s = Settings { host: "127.0.0.1".into(), port: 8515, dir: home.join("Downloads").join("DecARQ").display().to_string(), to: String::new() };
        if let Some(text) = settings_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
                match k {
                    "host" => s.host = v.to_string(),
                    "port" => s.port = v.parse().unwrap_or(s.port),
                    "dir" => s.dir = v.to_string(),
                    "to" => s.to = v.to_string(),
                    _ => {}
                }
            }
        }
        s
    }

    fn save(&self) {
        let Some(p) = settings_path() else { return };
        let _ = p.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(p, format!("host={}\nport={}\ndir={}\nto={}\n", self.host, self.port, self.dir, self.to));
    }
}

/// Who a line of the window is from.
#[derive(Clone, Copy, PartialEq)]
enum Who {
    Me,
    Them,
    Note,
}

struct Transfer {
    name: String,
    size: u64,
    done: u64,
    out: bool,
}

struct App {
    settings: Settings,
    draft: Settings,
    setup_open: bool,
    help_open: bool,
    client: Client,
    ctx: egui::Context,
    tcp: bool,
    call: String,
    peer: String,
    state: String,
    buffer: usize,
    lines: Vec<(Who, String)>,
    /// The station of the last line, for the `>CALL` and `<CALL` headers.
    last: Option<Who>,
    entry: String,
    transfer: Option<Transfer>,
    /// The steps of a run with nobody at the keyboard.
    script: Vec<(&'static str, String)>,
}

fn clock() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{:02}:{:02}:{:02} UTC", s / 3600 % 24, s / 60 % 60, s % 60)
}

impl App {
    fn new(ctx: egui::Context, settings: Settings, script: Vec<(&'static str, String)>) -> App {
        let client = App::client(&ctx, &settings);
        App {
            draft: settings.clone(),
            settings,
            setup_open: false,
            help_open: false,
            client,
            ctx,
            tcp: false,
            call: String::new(),
            peer: String::new(),
            state: "IDLE".into(),
            buffer: 0,
            lines: Vec::new(),
            last: None,
            entry: String::new(),
            transfer: None,
            script,
        }
    }

    fn client(ctx: &egui::Context, s: &Settings) -> Client {
        let ctx = ctx.clone();
        Client::start(&s.host, s.port, PathBuf::from(&s.dir), move || ctx.request_repaint())
    }

    fn linked(&self) -> bool {
        self.state == "CONNECTED" || self.state == "CLOSING"
    }

    fn note(&mut self, text: String) {
        self.lines.push((Who::Note, text));
        self.last = Some(Who::Note);
    }

    fn say(&mut self, who: Who, text: String) {
        if self.last != Some(who) {
            let call = if who == Who::Me { format!(">{}", self.call) } else { format!("<{}", self.peer) };
            self.lines.push((who, call));
            self.last = Some(who);
        }
        self.lines.push((who, text));
    }

    fn events(&mut self) {
        loop {
            let Ok(e) = self.client.events.lock().unwrap().try_recv() else { break };
            match e {
                Event::Tcp(up) => {
                    self.tcp = up;
                    if !up {
                        self.state = "IDLE".into();
                    }
                }
                Event::MyCall(call) => self.call = call,
                Event::Buffer(n) => {
                    self.buffer = n;
                    if let Some(t) = self.transfer.as_mut().filter(|t| t.out) {
                        t.done = t.size.saturating_sub(n as u64);
                    }
                    if n == 0 && self.transfer.as_ref().is_some_and(|t| t.out) {
                        let t = self.transfer.take().unwrap();
                        self.note(format!("file sent: {} ({} bytes)", t.name, t.size));
                    }
                }
                Event::State { state, peer } => {
                    let was = self.linked();
                    self.peer = peer;
                    self.state = state;
                    match (was, self.linked()) {
                        (false, true) => self.note(format!("******* {} <-> {} *******  {}", self.call, self.peer, clock())),
                        (true, false) => self.note(format!("******* disconnected from {} *******  {}", self.peer, clock())),
                        _ => {}
                    }
                }
                Event::Text(text) => self.say(Who::Them, text),
                Event::FileStart { name, size } => {
                    self.note(format!("file comes in: {name} ({size} bytes)"));
                    self.transfer = Some(Transfer { name, size, done: 0, out: false });
                }
                Event::FileProgress { got, .. } => {
                    if let Some(t) = self.transfer.as_mut().filter(|t| !t.out) {
                        t.done = got;
                    }
                }
                Event::FileDone { name, path, size, seconds, ok } => {
                    self.transfer = None;
                    self.note(if ok {
                        format!("file received: {} ({size} bytes, {seconds:.0} s, {:.0} bit/s)", path.display(), size as f64 * 8.0 / seconds.max(0.001))
                    } else {
                        format!("file {name} has a wrong checksum; it is kept as {}", path.display())
                    });
                }
                Event::Note(text) => self.note(text),
                Event::Bytes(_) => {}
            }
        }
    }

    fn connect(&mut self) {
        let to = self.settings.to.trim().to_uppercase();
        if to.is_empty() {
            return;
        }
        if !self.client.command(&format!("CONNECT {to}")) {
            self.note("no modem: start decarq-gui first".into());
        }
        self.settings.to = to;
        self.settings.save();
    }

    fn send_line(&mut self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        self.client.send_text(&text);
        self.say(Who::Me, text);
    }

    fn send_file(&mut self, path: &std::path::Path) {
        match self.client.send_file(path) {
            Ok((name, size)) => {
                self.note(format!("file goes out: {name} ({size} bytes)"));
                self.transfer = Some(Transfer { name, size: size as u64, done: 0, out: true });
            }
            Err(why) => self.note(why),
        }
    }

    /// One step of the script when its condition holds.
    fn run_script(&mut self) {
        let Some((kind, arg)) = self.script.first().cloned() else { return };
        let ready = match kind {
            "connect" => self.tcp && !self.call.is_empty(),
            _ => self.state == "CONNECTED" && self.transfer.is_none(),
        };
        if !ready {
            return;
        }
        self.script.remove(0);
        match kind {
            "connect" => {
                self.settings.to = arg;
                self.connect();
            }
            "say" => self.send_line(arg),
            _ => self.send_file(std::path::Path::new(&arg)),
        }
    }

    fn menu(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("Setup").clicked() {
                self.draft = self.settings.clone();
                self.setup_open = true;
            }
            ui.separator();
            let busy = self.linked() || self.state == "CALLING";
            ui.add_enabled(!busy, TextEdit::singleline(&mut self.settings.to).hint_text("Callsign").desired_width(90.0));
            if ui.add_enabled(self.tcp && !busy, egui::Button::new("Connect")).clicked() {
                self.connect();
            }
            if ui.add_enabled(self.tcp && busy, egui::Button::new("Disconnect")).clicked() {
                self.client.command("DISCONNECT");
            }
            ui.separator();
            if ui.add_enabled(self.tcp && self.transfer.is_none(), egui::Button::new("Send File")).clicked()
                && let Some(path) = rfd::FileDialog::new().set_title("Send a file").pick_file()
            {
                self.send_file(&path);
            }
            if ui.button("Clear").clicked() {
                self.lines.clear();
                self.last = None;
            }
            if ui.button("Help").clicked() {
                self.help_open = true;
            }
        });
    }

    fn status(&self, ui: &mut Ui) {
        let lamp = |ui: &mut Ui, colour: Color32| {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 1.0, colour);
        };
        ui.horizontal(|ui| {
            let (colour, text) = match self.state.as_str() {
                "CONNECTED" => (GOOD, format!("Connected to {}", self.peer)),
                "CALLING" => (WARN, format!("Calls {}", self.peer)),
                "CLOSING" => (WARN, format!("Disconnects from {}", self.peer)),
                _ => (Color32::from_gray(70), "Disconnected".to_string()),
            };
            lamp(ui, colour);
            ui.label(text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                lamp(ui, if self.tcp { GOOD } else { BAD });
                ui.label(if self.tcp { format!("TCP {}", self.settings.port) } else { "No modem".to_string() });
                ui.separator();
                ui.label(RichText::new(format!("{} bytes in the queue", self.buffer)).color(DIM));
            });
        });
    }

    fn windows(&mut self, ui: &mut Ui) {
        let mut apply = false;
        let mut open = self.setup_open;
        egui::Window::new("Setup").open(&mut open).collapsible(false).resizable(false).show(ui.ctx(), |ui| {
            egui::Grid::new("setup").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("Modem address");
                ui.add(TextEdit::singleline(&mut self.draft.host).desired_width(140.0));
                ui.end_row();
                ui.label("Command port");
                ui.add(egui::DragValue::new(&mut self.draft.port).range(1..=65534));
                ui.end_row();
                ui.label("Folder for received files");
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.draft.dir).desired_width(300.0));
                    if ui.button("Browse").clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        self.draft.dir = dir.display().to_string();
                    }
                });
                ui.end_row();
            });
            ui.add_space(6.0);
            apply = ui.button("Apply").clicked();
        });
        self.setup_open = open && !apply;
        if apply {
            self.draft.to = self.settings.to.clone();
            self.settings = self.draft.clone();
            self.settings.save();
            self.client = App::client(&self.ctx, &self.settings);
            self.tcp = false;
        }
        egui::Window::new("Help").open(&mut self.help_open).collapsible(false).resizable(false).show(ui.ctx(), |ui| {
            ui.label("1. Start decarq-gui (the modem).");
            ui.label("2. Type the callsign of the other station and click Connect.");
            ui.label("3. Type a line and push Enter to send it.");
            ui.label("4. Click Send File, or drop a file on the window.");
            ui.label("Received files go to the folder in Setup.");
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.events();
        self.run_script();
        // The events wake the window. This is for a modem that goes away with no event.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        // A file that the user drops on the window goes out.
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        for path in dropped {
            if self.transfer.is_none() {
                self.send_file(&path);
            }
        }

        egui::Panel::top("menu").show(ui, |ui| {
            ui.add_space(4.0);
            self.menu(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(3.0);
            self.status(ui);
            ui.add_space(3.0);
        });
        egui::Panel::bottom("entry").show(ui, |ui| {
            ui.add_space(6.0);
            if let Some(t) = &self.transfer {
                let frac = t.done as f32 / t.size.max(1) as f32;
                let text = format!("{} {}: {} of {} bytes", if t.out { "Sends" } else { "Receives" }, t.name, t.done, t.size);
                ui.add(egui::ProgressBar::new(frac).text(text).fill(if t.out { WARN.gamma_multiply(0.45) } else { GOOD.gamma_multiply(0.45) }).corner_radius(1));
                ui.add_space(4.0);
            }
            let edit = TextEdit::singleline(&mut self.entry).font(FontId::monospace(14.0)).text_color(WARN).hint_text("Type a line and push Enter").desired_width(f32::INFINITY);
            let r = ui.add(edit);
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let text = std::mem::take(&mut self.entry);
                self.send_line(text);
                r.request_focus();
            }
            ui.add_space(6.0);
        });
        self.windows(ui);
        egui::CentralPanel::default().show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            ui.painter().rect_filled(rect, 1.0, Color32::from_gray(12));
            ui.painter().rect_stroke(rect, 1.0, Stroke::new(1.0, Color32::from_gray(60)), egui::StrokeKind::Inside);
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(8.0)), |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                    for (who, text) in &self.lines {
                        let colour = match who {
                            Who::Me => WARN,
                            Who::Them => GOOD,
                            Who::Note => DIM,
                        };
                        ui.label(RichText::new(text).font(FontId::monospace(14.0)).color(colour));
                    }
                });
            });
        });
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let mut settings = Settings::load();
    if let Some(v) = value("--host") {
        settings.host = v;
    }
    if let Some(v) = value("--port").and_then(|v| v.parse().ok()) {
        settings.port = v;
    }
    if let Some(v) = value("--dir") {
        settings.dir = v;
    }
    let script: Vec<(&'static str, String)> =
        [("connect", "--connect"), ("say", "--say"), ("file", "--file")].into_iter().filter_map(|(kind, flag)| value(flag).map(|v| (kind, v))).collect();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([620.0, 460.0]).with_min_inner_size([460.0, 300.0]).with_title("DecARQ Chat"),
        ..Default::default()
    };
    eframe::run_native(
        "DecARQ Chat",
        options,
        Box::new(move |cc| {
            // The look of the modem window: dark, one grey, almost square corners.
            let mut visuals = egui::Visuals::dark();
            let corner = egui::CornerRadius::same(1);
            let w = &mut visuals.widgets;
            for part in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                part.corner_radius = corner;
            }
            let ground = Color32::from_gray(27);
            visuals.panel_fill = ground;
            visuals.window_fill = ground;
            visuals.extreme_bg_color = Color32::from_gray(12);
            visuals.window_corner_radius = corner;
            visuals.menu_corner_radius = corner;
            cc.egui_ctx.set_visuals(visuals);
            Ok(Box::new(App::new(cc.egui_ctx.clone(), settings, script)))
        }),
    )?;
    Ok(())
}
