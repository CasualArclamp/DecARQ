//! `decarq-mail`: a mail window on the TCP interface of the DecARQ modem
//! (`decarq-gui`). The mail goes through a mailbox station (see
//! `docs/MAIL.md`).
//!
//! Flags: --host H, --port P, --dir D, --mailbox CALL. For a run with nobody
//! at the keyboard: --sync (one visit to the mailbox at the start).
#![cfg_attr(windows, windows_subsystem = "windows")]

use decarq_chat::{Client, Event};
use decarq_mail::gateway::is_address;
use decarq_mail::{Frame, Message, Parser, Report, Store, Sync, default_dir, is_call};
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2};
use std::collections::HashSet;
use std::path::PathBuf;

const GOOD: Color32 = Color32::from_rgb(110, 220, 110);
const WARN: Color32 = Color32::from_rgb(240, 200, 80);
const BAD: Color32 = Color32::from_rgb(230, 110, 110);
const DIM: Color32 = Color32::from_gray(140);
const TEXT: Color32 = Color32::from_gray(220);

/// The folders of the store, and their names in the window.
const FOLDERS: [(&str, &str); 4] = [("inbox", "Inbox"), ("outbox", "Outbox"), ("sent", "Sent"), ("deleted", "Deleted")];

#[derive(Clone, PartialEq)]
struct Settings {
    host: String,
    port: u16,
    dir: String,
    mailbox: String,
}

fn settings_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("DecARQ").join("mail.txt"))
}

impl Settings {
    fn load() -> Settings {
        let mut s = Settings { host: "127.0.0.1".into(), port: 8515, dir: default_dir("mail").display().to_string(), mailbox: String::new() };
        if let Some(text) = settings_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
                match k {
                    "host" => s.host = v.to_string(),
                    "port" => s.port = v.parse().unwrap_or(s.port),
                    "dir" => s.dir = v.to_string(),
                    "mailbox" => s.mailbox = v.to_string(),
                    _ => {}
                }
            }
        }
        s
    }

    fn save(&self) {
        let Some(p) = settings_path() else { return };
        let _ = p.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(p, format!("host={}\nport={}\ndir={}\nmailbox={}\n", self.host, self.port, self.dir, self.mailbox));
    }
}

/// One visit to the mailbox.
enum Visit {
    Idle,
    Calling,
    Running(Box<Sync>, Parser),
    Closing(Report),
}

#[derive(Default)]
struct Draft {
    open: bool,
    to: String,
    subject: String,
    body: String,
    error: String,
}

struct App {
    settings: Settings,
    setup: Settings,
    setup_open: bool,
    client: Client,
    ctx: egui::Context,
    tcp: bool,
    call: String,
    state: String,
    visit: Visit,
    /// The modem left IDLE in this visit, so the next IDLE is the end of it.
    busy_seen: bool,
    result: String,
    lists: [Vec<Message>; 4],
    read: HashSet<String>,
    folder: usize,
    selected: Option<String>,
    draft: Draft,
    sync_at_start: bool,
}

fn clock() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{:02}:{:02} UTC", s / 3600 % 24, s / 60 % 60)
}

fn summary(r: &Report) -> String {
    if let Some(why) = &r.no_proof {
        return format!("the mailbox did not accept the proof of identity: {why}");
    }
    let mut text = format!("sent {}, received {}", r.sent.len(), r.received.len());
    if let Some((_, why)) = r.refused.first() {
        text += &format!(", refused {} ({why})", r.refused.len());
    }
    text
}

impl App {
    fn new(ctx: egui::Context, settings: Settings, sync_at_start: bool) -> App {
        let client = App::client(&ctx, &settings);
        let mut app = App {
            setup: settings.clone(),
            settings,
            setup_open: false,
            client,
            ctx,
            tcp: false,
            call: String::new(),
            state: "IDLE".into(),
            visit: Visit::Idle,
            busy_seen: false,
            result: String::new(),
            lists: Default::default(),
            read: HashSet::new(),
            folder: 0,
            selected: None,
            draft: Draft::default(),
            sync_at_start,
        };
        app.reload();
        app
    }

    fn client(ctx: &egui::Context, s: &Settings) -> Client {
        let ctx = ctx.clone();
        Client::start_raw(&s.host, s.port, move || ctx.request_repaint())
    }

    fn store(&self) -> Store {
        Store::new(&self.settings.dir)
    }

    fn reload(&mut self) {
        let store = self.store();
        self.lists = FOLDERS.map(|(folder, _)| {
            // The newest message is at the top.
            let mut list = store.list(folder);
            list.reverse();
            list
        });
        self.read = std::fs::read_to_string(store.root.join("read.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    }

    fn mark_read(&mut self, id: &str) {
        if self.read.insert(id.to_string()) {
            let mut all: Vec<&str> = self.read.iter().map(String::as_str).collect();
            all.sort_unstable();
            let _ = std::fs::write(self.store().root.join("read.txt"), all.join("\n"));
        }
    }

    fn unread(&self) -> usize {
        self.lists[0].iter().filter(|m| !self.read.contains(&m.id)).count()
    }

    fn message(&self) -> Option<&Message> {
        let id = self.selected.as_ref()?;
        self.lists[self.folder].iter().find(|m| &m.id == id)
    }

    fn send(&self, frames: Vec<Frame>) {
        if !frames.is_empty() {
            self.client.send_bytes(frames.iter().flat_map(Frame::encode).collect());
        }
    }

    fn start_visit(&mut self) {
        let mailbox = self.settings.mailbox.trim().to_uppercase();
        if !is_call(&mailbox) {
            self.result = "Type the callsign of the mailbox first".into();
            return;
        }
        self.settings.mailbox = mailbox;
        self.settings.save();
        if self.client.command(&format!("CONNECT {}", self.settings.mailbox)) {
            self.visit = Visit::Calling;
            self.busy_seen = false;
        } else {
            self.result = "No modem: start decarq-gui first".into();
        }
    }

    fn end_visit(&mut self) {
        self.busy_seen = false;
        let report = match std::mem::replace(&mut self.visit, Visit::Idle) {
            Visit::Idle => return,
            Visit::Calling => {
                self.result = format!("{}: no answer from {}", clock(), self.settings.mailbox);
                return;
            }
            Visit::Running(sync, _) => {
                self.result = format!("{}: the link ended before the visit was complete; {}", clock(), summary(&sync.report));
                sync.report
            }
            Visit::Closing(report) => {
                self.result = format!("Last visit {}: {}", clock(), summary(&report));
                report
            }
        };
        self.reload();
        // Show the newest message that came in.
        if let Some(id) = report.received.last() {
            self.folder = 0;
            self.selected = Some(id.clone());
            self.mark_read(&id.clone());
        }
    }

    fn events(&mut self) {
        loop {
            let Ok(e) = self.client.events.lock().unwrap().try_recv() else { break };
            match e {
                Event::Tcp(up) => {
                    self.tcp = up;
                    if !up {
                        self.state = "IDLE".into();
                        self.busy_seen = true;
                        self.end_visit();
                    }
                }
                Event::MyCall(call) => self.call = call,
                Event::State { state, .. } => {
                    self.state = state;
                    match self.state.as_str() {
                        "CALLING" => self.busy_seen = true,
                        "CONNECTED" => {
                            self.busy_seen = true;
                            if matches!(self.visit, Visit::Calling) {
                                let mut sync = Sync::new(self.store());
                                let first = sync.start(&self.call, &self.settings.mailbox);
                                self.send(first);
                                self.visit = Visit::Running(Box::new(sync), Parser::default());
                            }
                        }
                        "IDLE" if self.busy_seen => self.end_visit(),
                        _ => {}
                    }
                }
                Event::Bytes(bytes) => {
                    let mut answers = Vec::new();
                    let mut done = None;
                    if let Visit::Running(sync, parser) = &mut self.visit {
                        for frame in parser.feed(&bytes) {
                            answers.extend(sync.on_frame(&frame));
                        }
                        if sync.report.done {
                            done = Some(sync.report.clone());
                        }
                    }
                    self.send(answers);
                    self.reload();
                    if let Some(report) = done {
                        self.client.command("DISCONNECT");
                        self.visit = Visit::Closing(report);
                    }
                }
                _ => {}
            }
        }
    }

    fn delete(&mut self) {
        let Some(id) = self.selected.take() else { return };
        let store = self.store();
        let folder = FOLDERS[self.folder].0;
        if folder == "deleted" {
            store.remove(folder, &id);
        } else {
            store.shift(folder, "deleted", &id);
        }
        self.reload();
    }

    fn reply(&mut self) {
        let Some(m) = self.message() else { return };
        let subject = if m.subject.to_ascii_lowercase().starts_with("re:") { m.subject.clone() } else { format!("Re: {}", m.subject) };
        self.draft = Draft { open: true, to: m.from.clone(), subject, ..Draft::default() };
    }

    /// Puts the draft in the outbox, if its addresses are right.
    fn put_draft(&mut self) {
        let to: Vec<&str> = self.draft.to.split(',').map(str::trim).filter(|t| !t.is_empty()).collect();
        self.draft.error = if to.is_empty() {
            "Type the callsign of the recipient.".into()
        } else if let Some(bad) = to.iter().find(|t| !is_call(t) && !is_address(t)) {
            format!("{bad} is not a callsign or an address.")
        } else {
            String::new()
        };
        if !self.draft.error.is_empty() {
            return;
        }
        let from = if self.call.is_empty() { "ME" } else { &self.call };
        let to: Vec<String> = to.iter().map(|t| if is_call(t) { t.to_uppercase() } else { t.to_string() }).collect();
        let m = Message::new(from, &to.join(", "), self.draft.subject.trim(), &self.draft.body);
        match self.store().put("outbox", &m) {
            Ok(()) => {
                self.draft = Draft::default();
                self.reload();
                self.folder = 1;
                self.selected = Some(m.id);
            }
            Err(e) => self.draft.error = format!("Cannot write the message: {e}"),
        }
    }

    fn menu(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("Setup").clicked() {
                self.setup = self.settings.clone();
                self.setup_open = true;
            }
            ui.separator();
            if ui.button("Write").clicked() {
                self.draft = Draft { open: true, ..Draft::default() };
            }
            let one = self.message().is_some();
            if ui.add_enabled(one && self.folder == 0, egui::Button::new("Reply")).clicked() {
                self.reply();
            }
            if ui.add_enabled(one, egui::Button::new("Delete")).clicked() {
                self.delete();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let idle = matches!(self.visit, Visit::Idle) && self.state == "IDLE";
                if ui.add_enabled(self.tcp && idle, egui::Button::new(RichText::new("Send / Receive").color(WARN))).clicked() {
                    self.start_visit();
                }
                ui.add_enabled(idle, TextEdit::singleline(&mut self.settings.mailbox).hint_text("Callsign").desired_width(90.0));
                ui.label(RichText::new("Mailbox").color(DIM));
            });
        });
    }

    fn status(&self, ui: &mut Ui) {
        let lamp = |ui: &mut Ui, colour: Color32| {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().rect_filled(r, 1.0, colour);
        };
        ui.horizontal(|ui| {
            let (colour, text) = match &self.visit {
                Visit::Calling => (WARN, format!("Calls the mailbox {}", self.settings.mailbox)),
                Visit::Running(sync, _) => {
                    let (out, get) = sync.left();
                    (GOOD, format!("Connected to {}: {out} to send, {get} to get, {} received", self.settings.mailbox, sync.report.received.len()))
                }
                Visit::Closing(_) => (WARN, format!("Disconnects from {}", self.settings.mailbox)),
                Visit::Idle if self.result.is_empty() => (Color32::from_gray(70), "Not connected".to_string()),
                Visit::Idle => (Color32::from_gray(70), self.result.clone()),
            };
            lamp(ui, colour);
            ui.label(text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                lamp(ui, if self.tcp { GOOD } else { BAD });
                ui.label(if self.tcp { format!("TCP {}", self.settings.port) } else { "No modem".to_string() });
                if !self.call.is_empty() {
                    ui.separator();
                    ui.label(RichText::new(&self.call).color(DIM));
                }
            });
        });
    }

    fn folders(&mut self, ui: &mut Ui) {
        for (i, (_, name)) in FOLDERS.iter().enumerate() {
            let count = match i {
                0 => self.unread(),
                1 => self.lists[1].len(),
                _ => 0,
            };
            let text = if count > 0 { format!("{name} ({count})") } else { name.to_string() };
            let colour = match i {
                0 if count > 0 => GOOD,
                1 if count > 0 => WARN,
                0 | 1 => TEXT,
                _ => DIM,
            };
            if ui.selectable_label(self.folder == i, RichText::new(text).color(colour)).clicked() && self.folder != i {
                self.folder = i;
                self.selected = None;
            }
        }
    }

    fn list(&mut self, ui: &mut Ui) {
        let font = FontId::monospace(13.0);
        // In the inbox the other station is the sender; in the other folders it is the recipient.
        let incoming = self.folder == 0 || (self.folder == 3 && self.lists[3].iter().all(|m| m.from != self.call));
        let row = |ui: &mut Ui, who: &str, subject: &str, date: &str, colour: Color32, ground: Option<Color32>| {
            let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::click());
            let fill = ground.or(response.hovered().then(|| Color32::from_gray(36)).filter(|_| colour != DIM));
            if let Some(fill) = fill {
                ui.painter().rect_filled(r, 1.0, fill);
            }
            let y = r.center().y;
            let part = |from: f32, to: f32| ui.painter().with_clip_rect(Rect::from_min_max(pos2(r.min.x + from, r.min.y), pos2((r.min.x + to).min(r.max.x), r.max.y)));
            part(0.0, 92.0).text(pos2(r.min.x + 6.0, y), Align2::LEFT_CENTER, who, font.clone(), colour);
            part(98.0, r.width() - 128.0).text(pos2(r.min.x + 98.0, y), Align2::LEFT_CENTER, subject, font.clone(), colour);
            ui.painter().text(pos2(r.max.x - 6.0, y), Align2::RIGHT_CENTER, date, font.clone(), DIM);
            response.clicked()
        };
        row(ui, if incoming { "From" } else { "To" }, "Subject", "Date", DIM, None);
        let mut pick = None;
        egui::ScrollArea::vertical().id_salt("list").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for m in &self.lists[self.folder] {
                let colour = match self.folder {
                    0 if !self.read.contains(&m.id) => GOOD,
                    1 => WARN,
                    _ => TEXT,
                };
                let ground = (self.selected.as_ref() == Some(&m.id)).then(|| Color32::from_gray(50));
                let date = m.date.get(..16).unwrap_or(&m.date);
                if row(ui, if incoming { &m.from } else { &m.to }, &m.subject, date, colour, ground) {
                    pick = Some(m.id.clone());
                }
            }
            if self.lists[self.folder].is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("  No messages").color(DIM));
            }
        });
        if let Some(id) = pick {
            if self.folder == 0 {
                self.mark_read(&id);
            }
            self.selected = Some(id);
        }
    }

    fn view(&self, ui: &mut Ui) {
        let Some(m) = self.message() else {
            ui.label(RichText::new("Select a message").color(DIM));
            return;
        };
        ui.label(RichText::new(&m.subject).font(FontId::monospace(15.0)).color(Color32::WHITE));
        ui.label(RichText::new(format!("From {}, to {}, {}", m.from, m.to, m.date)).font(FontId::monospace(12.0)).color(DIM));
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("view").auto_shrink([false, false]).show(ui, |ui| {
            ui.label(RichText::new(&m.body).font(FontId::monospace(14.0)).color(TEXT));
        });
    }

    fn windows(&mut self, ui: &mut Ui) {
        let (mut put, mut cancel) = (false, false);
        let mut open = self.draft.open;
        egui::Window::new("Write").open(&mut open).collapsible(false).default_width(480.0).show(ui.ctx(), |ui| {
            egui::Grid::new("write").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("To");
                ui.add(TextEdit::singleline(&mut self.draft.to).hint_text("AB1CDE, name@example.com").desired_width(f32::INFINITY));
                ui.end_row();
                ui.label("Subject");
                ui.add(TextEdit::singleline(&mut self.draft.subject).desired_width(f32::INFINITY));
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.add(TextEdit::multiline(&mut self.draft.body).font(FontId::monospace(13.0)).desired_rows(10).desired_width(f32::INFINITY));
            if !self.draft.error.is_empty() {
                ui.label(RichText::new(&self.draft.error).color(BAD));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                put = ui.button("Put in Outbox").clicked();
                cancel = ui.button("Cancel").clicked();
                ui.label(RichText::new("The message goes out at the next visit, in clear.").color(DIM));
            });
        });
        self.draft.open = open && !cancel;
        if put {
            self.put_draft();
        }

        let mut apply = false;
        let mut open = self.setup_open;
        egui::Window::new("Setup").open(&mut open).collapsible(false).resizable(false).show(ui.ctx(), |ui| {
            egui::Grid::new("setup").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("Modem address");
                ui.add(TextEdit::singleline(&mut self.setup.host).desired_width(140.0));
                ui.end_row();
                ui.label("Command port");
                ui.add(egui::DragValue::new(&mut self.setup.port).range(1..=65534));
                ui.end_row();
                ui.label("Folder for the mail");
                ui.add(TextEdit::singleline(&mut self.setup.dir).desired_width(340.0));
                ui.end_row();
            });
            ui.add_space(6.0);
            apply = ui.button("Apply").clicked();
        });
        self.setup_open = open && !apply;
        if apply && matches!(self.visit, Visit::Idle) {
            self.setup.mailbox = self.settings.mailbox.clone();
            self.settings = self.setup.clone();
            self.settings.save();
            self.client = App::client(&self.ctx, &self.settings);
            self.tcp = false;
            self.selected = None;
            self.reload();
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.events();
        if self.sync_at_start && self.tcp && !self.call.is_empty() {
            self.sync_at_start = false;
            self.start_visit();
        }
        // The events wake the window. This is for a modem that goes away with no event.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));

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
        self.windows(ui);
        egui::CentralPanel::default().show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            let left = Rect::from_min_max(full.min, pos2(full.min.x + 116.0, full.max.y));
            let right = Rect::from_min_max(pos2(left.max.x + 6.0, full.min.y), full.max);
            let split = right.min.y + (right.height() * 0.4).clamp(90.0, 260.0);
            let list = Rect::from_min_max(right.min, pos2(right.max.x, split));
            let view = Rect::from_min_max(pos2(right.min.x, split + 6.0), right.max);
            let edge = Stroke::new(1.0, Color32::from_gray(60));
            for (rect, fill) in [(left, 27), (list, 27), (view, 12)] {
                ui.painter().rect_filled(rect, 1.0, Color32::from_gray(fill));
                ui.painter().rect_stroke(rect, 1.0, edge, egui::StrokeKind::Inside);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(left.shrink(6.0)), |ui| self.folders(ui));
            ui.scope_builder(egui::UiBuilder::new().max_rect(list.shrink(2.0)), |ui| self.list(ui));
            ui.scope_builder(egui::UiBuilder::new().max_rect(view.shrink(8.0)), |ui| self.view(ui));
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
    if let Some(v) = value("--mailbox") {
        settings.mailbox = v;
    }
    let sync_at_start = args.iter().any(|a| a == "--sync");

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([780.0, 520.0]).with_min_inner_size([560.0, 340.0]).with_title("DecARQ Mail"),
        ..Default::default()
    };
    eframe::run_native(
        "DecARQ Mail",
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
            visuals.selection.bg_fill = Color32::from_gray(58);
            visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
            visuals.window_corner_radius = corner;
            visuals.menu_corner_radius = corner;
            cc.egui_ctx.set_visuals(visuals);
            Ok(Box::new(App::new(cc.egui_ctx.clone(), settings, sync_at_start)))
        }),
    )?;
    Ok(())
}
