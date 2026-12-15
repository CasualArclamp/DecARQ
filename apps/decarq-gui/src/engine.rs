//! The two stations and the channel model between them, in a thread, at the
//! speed of a clock. The window reads a copy of the state.
//!
//! This is the simulated link of milestone 1. The local station is the one
//! in the window. The far station answers each message by itself.

use decarq_chan::{Channel, Model, Noise};
use decarq_core::{C32, FS, Profile, power};
use decarq_link::DataReport;
use decarq_link::station::{Control, Heard, Kind, State, Station};
use decarq_phy::fast::fft;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const LOCAL: &str = "AB1CDE";
pub const FAR: &str = "XY9ZZZ/P";

/// Columns of a waterfall row: 0 to 3000 Hz of audio, 2.9 Hz each. This is
/// more than the pixels of a wide window, so each pixel gets one bin or more.
pub const BINS: usize = 1024;
/// The FFT of a row, with zeros after the samples.
const NFFT: usize = 4096;
/// Samples in the spectrum of a row at 12 kHz: 85 ms.
pub const ROW: usize = 1024;
/// Samples from one row to the next: 60 rows a second.
pub const HOP: usize = 200;
/// The live display looks at a burst each 0.25 s of audio.
const PEEK: usize = 3000;
/// Rows that the window keeps: one for each pixel row of a tall waterfall.
pub const ROWS: usize = 1200;

pub enum Cmd {
    /// Call this station. The simulated link has one far station only.
    Connect(String),
    /// The engine stops and frees its devices.
    Stop,
    Disconnect,
    /// Text from the local station.
    Send(String),
    /// The far station sends this many bytes.
    FarSend(usize),
    /// The highest level out and in of the local station (0 is level 1).
    Limit(usize, usize),
    /// The width for the next call.
    Width(Profile),
    Channel(String),
    Snr(f32),
    Speed(f32),
    /// CAT: set the dial frequency of the radio, Hz.
    Tune(u64),
}

/// The radio on CAT, for the window.
#[derive(Clone, Debug)]
pub struct RadioView {
    pub name: &'static str,
    /// Dial frequency, Hz; `None` before the first answer.
    pub hz: Option<u64>,
    /// The data mode that the station selected, or empty.
    pub mode: &'static str,
    /// The last CAT fault, if the last command failed.
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct View {
    pub time: f64,
    pub state: State,
    /// The width of the link, or of the next call.
    pub width: Profile,
    pub channel: String,
    pub snr_db: f32,
    /// Level of the local data, level of the far data, smoothed SNR.
    pub levels: (usize, usize, f32),
    pub heard: Option<Heard>,
    pub report: Option<DataReport>,
    /// A data burst that is still coming in.
    pub live: Option<decarq_link::Live>,
    /// The radio on CAT.
    pub radio: Option<RadioView>,
    pub queue: usize,
    pub sent_bytes: usize,
    pub received_bytes: usize,
    /// Payload bit/s in the two directions, over the last 30 s.
    pub rate: f32,
    /// Data bursts of the local station, and repeats among them.
    pub bursts: (usize, usize),
    /// The burst on the air: its name, and if the local station sends it.
    pub on_air: Option<(String, bool)>,
    pub audio_db: f32,
    pub rows: VecDeque<[u8; BINS]>,
    pub rows_total: u64,
    pub log: VecDeque<String>,
    /// Lines of the terminal: true for the local station.
    pub terminal: Vec<(bool, String)>,
    /// True for the real station (sound card), false for the simulated link.
    pub real: bool,
    pub local: String,
    pub far: String,
    /// Why the engine stopped.
    pub error: Option<String>,
    /// Processor time of the receiver for each second of audio.
    pub load: f32,
}

pub fn blank_view(channel: &str, snr_db: f32) -> View {
    View {
        time: 0.0,
        state: State::Idle,
        width: Profile::P2400,
        channel: channel.to_string(),
        snr_db,
        levels: (0, 0, f32::NAN),
        heard: None,
        report: None,
        live: None,
        radio: None,
        queue: 0,
        sent_bytes: 0,
        received_bytes: 0,
        rate: 0.0,
        bursts: (0, 0),
        on_air: None,
        audio_db: -60.0,
        rows: VecDeque::new(),
        rows_total: 0,
        log: VecDeque::new(),
        terminal: Vec::new(),
        real: false,
        local: LOCAL.to_string(),
        far: FAR.to_string(),
        error: None,
        load: 0.0,
    }
}

/// The waterfall rows: spectrum of 85 ms, against a noise floor that the
/// rows with no burst give.
pub struct Fall {
    floor_db: f32,
    /// The top of the colour scale above the floor, dB: 40 or more.
    range_db: f32,
    /// The last `ROW` samples, and the samples since the last row.
    hist: VecDeque<C32>,
    fresh: usize,
}

impl Default for Fall {
    fn default() -> Self {
        Fall::new()
    }
}

impl Fall {
    pub fn new() -> Fall {
        Fall { floor_db: f32::NAN, range_db: 40.0, hist: std::iter::repeat_n(C32::ZERO, ROW).collect(), fresh: 0 }
    }

    /// Takes samples and gives one row for each `HOP` of them: 60 rows a
    /// second, each from the last `ROW` samples.
    pub fn push(&mut self, x: &[C32], learn: bool) -> Vec<[u8; BINS]> {
        let mut rows = Vec::new();
        for &v in x {
            self.hist.pop_front();
            self.hist.push_back(v);
            self.fresh += 1;
            if self.fresh == HOP {
                self.fresh = 0;
                let chunk: Vec<C32> = self.hist.iter().copied().collect();
                rows.push(self.row(&chunk, learn));
            }
        }
        rows
    }

    /// `learn`: this row can move the floor.
    fn row(&mut self, chunk: &[C32], learn: bool) -> [u8; BINS] {
        let mut x = vec![C32::ZERO; NFFT];
        for (i, (o, v)) in x.iter_mut().zip(chunk).enumerate() {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / ROW as f32).cos();
            *o = v * w;
        }
        fft(&mut x, false);
        // Audio 0 to 3000 Hz is baseband -1500 to +1500 Hz.
        let db: Vec<f32> = (0..BINS)
            .map(|b| {
                let k = b as isize - (BINS / 2) as isize;
                10.0 * (x[k.rem_euclid(NFFT as isize) as usize].norm_sqr() / ROW as f32 + 1e-12).log10()
            })
            .collect();
        if learn || self.floor_db.is_nan() {
            let mut sorted = db.clone();
            sorted.sort_by(f32::total_cmp);
            // A silent input (an audio cable with no radio) has no noise:
            // the floor does not go below -75 dB for a bin.
            let median = sorted[BINS / 2].max(-75.0);
            // Down fast, up slowly: a burst does not lift the floor.
            self.floor_db = if self.floor_db.is_nan() || median < self.floor_db { median } else { 0.98 * self.floor_db + 0.02 * median };
        }
        // A strong signal makes the scale longer at once; the scale comes
        // back slowly. So a burst far above the floor is not one flat colour.
        let mut sorted = db.clone();
        sorted.sort_by(f32::total_cmp);
        let strong = sorted[BINS * 19 / 20] - self.floor_db + 3.0;
        self.range_db = if strong > self.range_db { strong } else { (self.range_db - 0.01).max(40.0) };
        let mut row = [0u8; BINS];
        for (o, d) in row.iter_mut().zip(&db) {
            *o = ((d - self.floor_db + 6.0) / self.range_db * 255.0).clamp(0.0, 255.0) as u8;
        }
        row
    }
}

pub struct Handle {
    pub view: Arc<Mutex<View>>,
    pub cmd: Sender<Cmd>,
}

pub fn start(channel_key: &str, snr_db: f32, monitor: std::sync::Arc<crate::monitor::Shared>) -> Handle {
    let view = Arc::new(Mutex::new(blank_view(channel_key, snr_db)));
    let (cmd, rx) = channel();
    let shared = view.clone();
    let key = channel_key.to_string();
    std::thread::spawn(move || Engine::new(shared, rx, &key, snr_db, monitor).run());
    Handle { view, cmd }
}

struct Engine {
    view: Arc<Mutex<View>>,
    cmd: Receiver<Cmd>,
    st: [Station; 2],
    model: Model,
    /// chan[i] carries what station i sends.
    chan: [Channel; 2],
    pos: [usize; 2],
    snr_db: f32,
    speed: f32,
    now: f64,
    n: u64,
    /// Power of a burst: the noise level comes from it.
    ref_power: f32,
    fall: Fall,
    /// When the next chunk of audio is due on the wall clock.
    due: std::time::Instant,
    /// Bytes through the link, for the rate.
    history: VecDeque<(f64, usize)>,
    total: usize,
    local_rx: usize,
    /// Text that the local station got, not yet a full line.
    inbox: Vec<u8>,
    far_inbox: usize,
    far_reply_at: Option<f64>,
    monitor: crate::monitor::Feed,
    look: crate::look::Look,
}

impl Engine {
    fn new(view: Arc<Mutex<View>>, cmd: Receiver<Cmd>, key: &str, snr_db: f32, monitor: Arc<crate::monitor::Shared>) -> Engine {
        let profile = Profile::P2400;
        let model = decarq_chan::model(key).unwrap_or_else(|| decarq_chan::model("awgn").unwrap());
        let probe = Control { kind: Kind::Connect, level: 0, to: FAR.into(), from: LOCAL.into() }.burst(profile);
        Engine {
            view,
            cmd,
            st: [Station::new(profile, LOCAL).unwrap(), Station::new(profile, FAR).unwrap()],
            chan: [Channel::new(&model, 11), Channel::new(&model, 11 ^ 0xBAC0)],
            model,
            pos: [0; 2],
            snr_db,
            speed: 1.0,
            now: 0.0,
            n: 0,
            ref_power: power(&probe),
            fall: Fall::new(),
            due: std::time::Instant::now(),
            history: VecDeque::new(),
            total: 0,
            local_rx: 0,
            inbox: Vec::new(),
            far_inbox: 0,
            far_reply_at: None,
            monitor: crate::monitor::Feed::new(monitor),
            look: crate::look::Look::new(),
        }
    }

    fn log(&self, line: String) {
        let mut v = self.view.lock().unwrap();
        v.log.push_back(format!("{:7.1} s  {line}", self.now));
        while v.log.len() > 200 {
            v.log.pop_front();
        }
    }

    /// False when the window wants the engine to stop.
    fn commands(&mut self) -> bool {
        loop {
            let cmd = match self.cmd.try_recv() {
                Ok(Cmd::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return false,
                Err(std::sync::mpsc::TryRecvError::Empty) => return true,
                Ok(cmd) => cmd,
            };
            match cmd {
                Cmd::Stop => {}
                Cmd::Connect(_) => {
                    if self.st[0].connect(FAR, self.now) {
                        self.log(format!("{LOCAL} calls {FAR}"));
                    }
                }
                Cmd::Disconnect => self.st[0].disconnect(self.now),
                Cmd::Send(text) => {
                    if self.st[0].send(format!("{text}\n").as_bytes(), self.now) {
                        self.view.lock().unwrap().terminal.push((true, text));
                    }
                }
                Cmd::FarSend(bytes) => {
                    // Printable test text, in lines.
                    let text: Vec<u8> = (0..bytes).map(|i| if i % 64 == 63 { b'\n' } else { b'a' + (i % 23) as u8 }).collect();
                    self.st[1].send(&text, self.now);
                }
                Cmd::Channel(key) => {
                    if let Some(model) = decarq_chan::model(&key) {
                        self.chan = [Channel::new(&model, 11 + self.n), Channel::new(&model, (11 + self.n) ^ 0xBAC0)];
                        self.pos = [(self.now * FS) as usize; 2];
                        self.model = model;
                        self.view.lock().unwrap().channel = key;
                        self.log(format!("channel: {}", self.model.name));
                    }
                }
                Cmd::Limit(out, inn) => self.st[0].limit(out, inn),
                // The far station finds the width of the call by itself.
                Cmd::Width(width) => self.st[0].set_width(width),
                Cmd::Snr(db) => self.snr_db = db,
                Cmd::Speed(x) => self.speed = x.clamp(0.25, 50.0),
                // The simulated link has no radio.
                Cmd::Tune(_) => {}
            }
        }
    }

    /// The application at each end: the terminal here, an automatic operator
    /// at the far station.
    fn applications(&mut self) {
        let host = crate::host::get();
        if let Some(host) = host {
            for c in host.commands() {
                match c {
                    crate::host::HostCmd::Connect(_) => {
                        if self.st[0].connect(FAR, self.now) {
                            self.log(format!("{LOCAL} calls {FAR}"));
                        }
                    }
                    crate::host::HostCmd::Disconnect => self.st[0].disconnect(self.now),
                    crate::host::HostCmd::Width(width) => self.st[0].set_width(width),
                }
            }
            if self.st[0].connected() {
                let bytes = host.take();
                if !bytes.is_empty() {
                    self.st[0].send(&bytes, self.now);
                    self.view.lock().unwrap().terminal.push((true, format!("({} bytes from the TCP client)", bytes.len())));
                }
            }
            host.status(LOCAL, self.st[0].state, &self.st[0].peer, self.st[0].waiting());
        }
        let got = self.st[0].received();
        self.total += got.len();
        self.local_rx += got.len();
        if !got.is_empty() && host.is_some_and(|h| h.deliver(&got)) {
            self.view.lock().unwrap().terminal.push((false, format!("({} bytes to the TCP client)", got.len())));
        } else {
            self.inbox.extend(got);
        }
        while let Some(end) = self.inbox.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.inbox.drain(..=end).collect();
            let text = String::from_utf8_lossy(&line[..line.len() - 1]).to_string();
            self.view.lock().unwrap().terminal.push((false, text));
        }
        let got = self.st[1].received();
        if !got.is_empty() {
            self.total += got.len();
            self.far_inbox += got.len();
            self.far_reply_at = Some(self.now + 0.5);
        }
        if self.far_reply_at.is_some_and(|t| self.now >= t) && self.st[1].connected() {
            let text = format!("{FAR}: copied {} bytes\n", self.far_inbox);
            self.st[1].send(text.as_bytes(), self.now);
            self.far_inbox = 0;
            self.far_reply_at = None;
        }
    }

    /// Puts what the local station hears into the waterfall, row by row, at
    /// the speed of the clock.
    fn air(&mut self, audio: &[C32], on_air: Option<(String, bool)>) {
        // A burst of the far station: the local station looks at the part
        // that is in, each `PEEK` samples, for the live display.
        let far = on_air.as_ref().is_some_and(|(_, own)| !own);
        for (k, chunk) in audio.chunks(HOP).enumerate() {
            if far
                && (k + 1) % (PEEK / HOP) == 0
                && let Some(looker) = self.st[0].looker()
            {
                // The last chunk can be shorter than HOP.
                self.look.ask(looker, &audio[..k * HOP + chunk.len()]);
            }
            if let Some(live) = self.look.take() {
                self.view.lock().unwrap().live = live;
            }
            self.monitor.push(chunk, 0.25 / self.ref_power.sqrt().max(1e-9));
            let rows = self.fall.push(chunk, on_air.is_none());
            let level = 10.0 * (power(chunk) / self.ref_power + 1e-9).log10() - 14.0;
            {
                let mut v = self.view.lock().unwrap();
                v.rows_total += rows.len() as u64;
                v.rows.extend(rows);
                while v.rows.len() > ROWS {
                    v.rows.pop_front();
                }
                v.audio_db = level;
                v.on_air = on_air.clone();
                v.time = self.now;
            }
            self.now += chunk.len() as f64 / FS;
            // The clock follows absolute time: a sleep for each chunk is a
            // few percent slow (measured: 57.9 rows a second for 60).
            self.due += Duration::from_secs_f64(chunk.len() as f64 / FS / f64::from(self.speed));
            let now = std::time::Instant::now();
            if self.due > now {
                std::thread::sleep(self.due - now);
            // After a stall of up to 1 s (a decode, a live look) the engine
            // catches up, so the monitor gets back its reserve.
            } else if now - self.due > Duration::from_millis(1000) {
                self.due = now;
            }
        }
    }

    fn noise(&mut self, samples: usize) -> Vec<C32> {
        self.n += 1;
        Noise::new(977 * self.n, self.ref_power, self.snr_db).only(samples)
    }

    fn publish(&mut self) {
        while self.history.front().is_some_and(|h| h.0 < self.now - 30.0) {
            self.history.pop_front();
        }
        self.history.push_back((self.now, self.total));
        let (t0, b0) = *self.history.front().unwrap();
        let rate = if self.now - t0 > 1.0 { ((self.total - b0) * 8) as f64 / (self.now - t0) } else { 0.0 };
        let counts = self.st[0].counts();
        let mut v = self.view.lock().unwrap();
        v.time = self.now;
        v.state = self.st[0].state;
        v.width = self.st[0].link_width();
        v.snr_db = self.snr_db;
        v.levels = self.st[0].levels();
        v.heard = self.st[0].heard.clone();
        v.report = self.st[0].report().cloned();
        v.live = None;
        self.look.clear();
        v.queue = self.st[0].waiting();
        v.sent_bytes = self.st[0].confirmed();
        v.received_bytes = self.local_rx;
        v.rate = rate as f32;
        v.bursts = (counts.0, counts.1);
    }

    fn run(mut self) {
        loop {
            if !self.commands() {
                return;
            }
            self.applications();
            self.publish();
            let i = match (self.st[0].deadline(), self.st[1].deadline()) {
                (None, None) => usize::MAX,
                (Some(_), None) => 0,
                (None, Some(_)) => 1,
                (Some(a), Some(b)) => usize::from(b < a),
            };
            // Nothing to send now: one row of noise, then look again.
            if i == usize::MAX || self.st[i].deadline().unwrap() > self.now + HOP as f64 / FS {
                let quiet = self.noise(HOP);
                self.air(&quiet, None);
                continue;
            }
            let j = 1 - i;
            let t = self.st[i].deadline().unwrap().max(self.now);
            self.now = t;
            let Some((label, mut burst)) = self.st[i].transmit(t) else {
                self.log(format!("{} stops: no answer", [LOCAL, FAR][i]));
                continue;
            };
            // A burst of the 500 profile has less power for each sample. All
            // bursts go out at one level, as a radio does it.
            let scale = (self.ref_power / power(&burst).max(1e-12)).sqrt();
            burst.iter_mut().for_each(|v| *v *= scale);
            self.n += 1;
            let at = (t * FS) as usize;
            self.chan[i].skip(at.saturating_sub(self.pos[i]));
            let mut tx = vec![C32::ZERO; 1200];
            tx.extend_from_slice(&burst);
            tx.extend(std::iter::repeat_n(C32::ZERO, 1200));
            let mut rx = self.chan[i].process(&tx);
            Noise::new(313 * self.n, power(&burst), self.snr_db).add(&mut rx);
            self.pos[i] = at + rx.len();
            let end = t + rx.len() as f64 / FS;
            self.log(format!("{}  {label}", [LOCAL, FAR][i]));
            // The window shows what the local station hears; for its own
            // bursts, what it sends.
            let shown: Vec<C32> = if i == 0 {
                let mut own = tx.clone();
                Noise::new(313 * self.n + 1, power(&burst), self.snr_db.max(30.0)).add(&mut own);
                own
            } else {
                rx.clone()
            };
            self.air(&shown, Some((label, i == 0)));
            self.now = end;
            // A station that starts to send in the preamble of this burst
            // does not hear it.
            if self.st[j].deadline().is_some_and(|d| d < t + 1.3 && d < end) {
                self.log("collision".to_string());
                let _ = self.st[j].transmit(end);
                continue;
            }
            self.st[j].hear(&rx, end);
        }
    }
}
