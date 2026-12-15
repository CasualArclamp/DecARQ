//! The real station: a sound card to and from the radio, a PTT line, and the
//! clock of the computer.
//!
//! The station is half duplex. It listens through a `Listener` while it does
//! not send. To send, it keys the PTT, waits the TX delay, plays the burst
//! and releases the PTT when the sound card has played all of it.

use crate::audio::Input;
use crate::engine::{Cmd, Fall, Handle, ROWS, View, blank_view};
use crate::monitor::{self, Feed, Shared};
use crate::ptt::{Method, Ptt};
use crate::settings::Settings;
use decarq_core::{C32, FS, power};
use decarq_link::station::{State, Station};
use decarq_link::stream::Listener;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Time that the sound card needs to start and to finish the audio, s. The
/// PTT stays on for this long after the queue is empty.
const TAIL_S: f64 = 0.08;

/// Audio that waits for the receiver: more than this, and the old part is
/// not decoded.
const BEHIND_S: f64 = 5.0;

pub fn start(cfg: Settings, monitor: Arc<Shared>) -> Handle {
    let mut first = blank_view(&format!("{} > {}", cfg.input_name(), cfg.output_name()), 0.0);
    first.real = true;
    first.local = cfg.call.clone();
    first.far = cfg.to.clone();
    let view = Arc::new(Mutex::new(first));
    let (cmd, rx) = channel();
    let shared = view.clone();
    std::thread::spawn(move || {
        if let Err(why) = run(&cfg, &shared, &rx, monitor) {
            let mut v = shared.lock().unwrap();
            v.log.push_back(format!("stopped: {why}"));
            v.error = Some(why);
        }
    });
    Handle { view, cmd }
}

impl Settings {
    fn input_name(&self) -> &str {
        if self.input.is_empty() { "default input" } else { &self.input }
    }
    fn output_name(&self) -> &str {
        if self.output.is_empty() { "default output" } else { &self.output }
    }
}

fn run(cfg: &Settings, view: &Arc<Mutex<View>>, cmd: &Receiver<Cmd>, monitor: Arc<Shared>) -> Result<(), String> {
    let mut st = Station::new(cfg.width, &cfg.call).ok_or_else(|| format!("{:?} is not a callsign that the modem can send", cfg.call))?;
    let input = Input::open((!cfg.input.is_empty()).then_some(cfg.input.as_str()))?;
    let radio = Shared::radio(cfg.drive);
    let (_out, out_name) = monitor::open(radio.clone(), (!cfg.output.is_empty()).then_some(cfg.output.as_str()))?;
    let mut feed = Feed::new(radio.clone());
    let show = Show::start(input.tap(), Feed::new(monitor), view.clone());
    let method = Method::from_parts(&cfg.ptt, &cfg.ptt_target, cfg.cat_baud);
    let mut ptt = Ptt::open(&method)?;
    // CAT: the data mode at the start, then the frequency each second while
    // the station does not send.
    let mut cat_note: Option<String> = None;
    let mut mode = "";
    if let Some(r) = ptt.radio() {
        if cfg.data_mode {
            match r.set_data_mode() {
                Ok(()) => mode = r.rig.data_mode(),
                Err(why) => cat_note = Some(why),
            }
        }
        view.lock().unwrap().radio = Some(crate::engine::RadioView { name: r.rig.name(), hz: r.freq().ok(), mode, error: cat_note.clone() });
    }
    let mut tune: Option<u64> = None;
    let mut cat_at = 0.0f64;
    // `DECARQ_LOG=file`: the burst log goes to this file too, for a run with
    // nobody at the keyboard.
    let file = std::env::var_os("DECARQ_LOG").and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok());
    let log = |now: f64, line: String| {
        if let Some(mut f) = file.as_ref() {
            use std::io::Write;
            let _ = writeln!(f, "{now:7.1} s  {}  {line}", cfg.call);
        }
        let mut v = view.lock().unwrap();
        v.log.push_back(format!("{now:7.1} s  {line}"));
        while v.log.len() > 200 {
            v.log.pop_front();
        }
    };
    log(0.0, format!("in: {}", input.name));
    log(0.0, format!("out: {out_name}"));
    log(0.0, format!("PTT: {}, TX delay {} ms", method.describe(), cfg.tx_delay_ms));
    let host = crate::host::get();
    match host.map(|h| &h.port) {
        Some(Ok(port)) => log(0.0, format!("TCP: commands on {port}, data on {}", port + 1)),
        Some(Err(why)) => log(0.0, why.clone()),
        None => {}
    }

    let t0 = Instant::now();
    let mut ear = Listener::new();
    ear.slow = std::env::var("DECARQ_SLOW").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let mut tx: Option<(String, f64)> = None; // label, earliest end
    let mut rx_show: Option<(String, f64)> = None;
    let mut heard_at = -1.0f64;
    // The live display: a look at the burst that comes in, each 0.25 s.
    let mut live: Option<decarq_link::Live> = None;
    let mut look = crate::look::Look::new();
    let mut peek_at = 0.0f64;
    let mut inbox: Vec<u8> = Vec::new();
    let mut history: VecDeque<(f64, usize)> = VecDeque::new();
    let (mut total, mut local_rx) = (0usize, 0usize);
    let mut work: VecDeque<(f64, f64)> = VecDeque::new();
    let mut audio_db = -90.0f32;
    let (mut stat_at, mut got_samples) = (0.0f64, 0usize);
    loop {
        let now = t0.elapsed().as_secs_f64();
        loop {
            match cmd.try_recv() {
                Ok(Cmd::Connect(to)) => {
                    if st.connect(&to, now) {
                        log(now, format!("{} calls {to}, {} Hz", cfg.call, st.link_width().name()));
                        view.lock().unwrap().far = to;
                    } else {
                        log(now, format!("cannot call {to:?}"));
                    }
                }
                Ok(Cmd::Disconnect) => st.disconnect(now),
                Ok(Cmd::Limit(out, inn)) => st.limit(out, inn),
                Ok(Cmd::Width(width)) => st.set_width(width),
                // The radio changes frequency only while it does not send.
                Ok(Cmd::Tune(hz)) => tune = Some(hz),
                Ok(Cmd::Send(text)) => {
                    if st.send(format!("{text}\n").as_bytes(), now) {
                        view.lock().unwrap().terminal.push((true, text));
                    }
                }
                Ok(Cmd::Stop) | Err(TryRecvError::Disconnected) => return Ok(()),
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
            }
        }

        // ---- CAT: a new frequency, and a look at the dial each second.
        if tx.is_none()
            && !ptt.keyed
            && (tune.is_some() || now - cat_at >= 1.0)
            && let Some(r) = ptt.radio()
        {
            cat_at = now;
            let mut error = None;
            if let Some(hz) = tune.take() {
                match r.set_freq(hz) {
                    Ok(()) => log(now, format!("{}: {:.3} kHz", r.rig.name(), hz as f64 / 1e3)),
                    Err(why) => error = Some(why),
                }
            }
            let hz = r.freq().map_err(|why| error.get_or_insert(why).clone()).ok();
            let name = r.rig.name();
            if error.is_some() && error != cat_note {
                log(now, format!("CAT: {}", error.clone().unwrap_or_default()));
            }
            cat_note.clone_from(&error);
            let mut v = view.lock().unwrap();
            let old = v.radio.as_ref().and_then(|x| x.hz);
            v.radio = Some(crate::engine::RadioView { name, hz: hz.or(old), mode, error });
        }

        // ---- Applications on the TCP ports.
        if let Some(host) = host {
            for c in host.commands() {
                match c {
                    crate::host::HostCmd::Connect(to) => {
                        if st.connect(&to, now) {
                            log(now, format!("{} calls {to}, {} Hz", cfg.call, st.link_width().name()));
                            view.lock().unwrap().far = to;
                        }
                    }
                    crate::host::HostCmd::Disconnect => st.disconnect(now),
                    crate::host::HostCmd::Width(width) => st.set_width(width),
                }
            }
            if st.connected() {
                let bytes = host.take();
                if !bytes.is_empty() {
                    st.send(&bytes, now);
                    view.lock().unwrap().terminal.push((true, format!("({} bytes from the TCP client)", bytes.len())));
                }
            }
            host.status(&cfg.call, st.state, &st.peer, st.waiting());
        }

        // ---- Receive.
        let x = input.take();
        if !x.is_empty() {
            audio_db = 10.0 * (power(&x) + 1e-9).log10();
        }
        match &tx {
            Some((_, end)) => {
                // The burst is over when the sound card has played it.
                if radio.queued() == 0 && now >= *end {
                    std::thread::sleep(Duration::from_secs_f64(TAIL_S));
                    if let Err(why) = ptt.set(false) {
                        log(now, format!("PTT: {why}"));
                    }
                    log(now, "end of transmission".to_string());
                    tx = None;
                    show.own(None);
                    ear.clear();
                    // What came in while the station sent is its own signal.
                    let _ = input.take();
                }
            }
            None => {
                // Arclamp, on an 8th gen Core: the window stopped for longer
                // and longer times. When the receiver is slower than the sound
                // card, the audio waits and the next pass takes longer. More
                // than BEHIND_S that waits: the receiver forgets the old part.
                let mut x_rx = &x[..];
                if x.len() > (BEHIND_S * FS) as usize {
                    let skip = x.len() - (0.5 * FS) as usize;
                    log(now, format!("the receiver fell behind: {:.1} s of audio not decoded", skip as f64 / FS));
                    ear.clear();
                    x_rx = &x[skip..];
                }
                for chunk in x_rx.chunks(1200) {
                    if ear.push(&mut st, chunk, now) {
                        live = None;
                        look.clear();
                    }
                }
                if !ear.busy() {
                    live = None;
                    look.clear();
                } else {
                    if let Some(x) = look.take() {
                        live = x;
                    }
                    if now - peek_at >= 0.25
                        && let Some(looker) = st.looker()
                    {
                        peek_at = now;
                        look.ask(looker, ear.samples());
                    }
                }
            }
        }
        // Each 5 s: how much audio came in, for a fault search.
        got_samples += x.len();
        if now - stat_at >= 5.0 {
            if let Some(mut f) = file.as_ref() {
                use std::io::Write;
                let _ = writeln!(f, "{now:7.1} s  {}  input: {got_samples} samples in {:.1} s, level {audio_db:.0} dBFS, state {:?}, {} looks, {:.2} s of work", cfg.call, now - stat_at, st.state, ear.looks, ear.busy_s);
            }
            stat_at = now;
            got_samples = 0;
        }
        if st.heard.as_ref().is_some_and(|h| h.time != heard_at) {
            let h = st.heard.as_ref().unwrap();
            heard_at = h.time;
            rx_show = Some((h.what.to_string(), now + 0.8));
            log(now, format!("heard {} at {:.1} dB", h.what, h.snr_db));
        }
        if rx_show.as_ref().is_some_and(|r| now > r.1) {
            rx_show = None;
        }

        // ---- The terminal.
        let got = st.received();
        total += got.len();
        local_rx += got.len();
        if !got.is_empty() && host.is_some_and(|h| h.deliver(&got)) {
            view.lock().unwrap().terminal.push((false, format!("({} bytes to the TCP client)", got.len())));
        } else {
            inbox.extend(got);
        }
        while let Some(end) = inbox.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = inbox.drain(..=end).collect();
            view.lock().unwrap().terminal.push((false, String::from_utf8_lossy(&line[..line.len() - 1]).to_string()));
        }

        // ---- Transmit.
        if tx.is_none() && st.due(now, ear.busy()) {
            let lead = f64::from(cfg.tx_delay_ms) / 1e3;
            match st.transmit(now + lead) {
                Some((label, burst)) => {
                    if let Err(why) = ptt.set(true) {
                        log(now, format!("PTT: {why}"));
                    }
                    // The gain and the picture first: the waterfall starts
                    // with the sound (Arclamp: "the tx waterfall laggs"). The
                    // power was found again for each sample, after the sound
                    // started.
                    let keyed = Instant::now();
                    let gain = 0.25 / power(&burst).sqrt().max(1e-9);
                    let picture: VecDeque<C32> = burst.iter().map(|v| v * gain).collect();
                    std::thread::sleep(Duration::from_secs_f64(lead).saturating_sub(keyed.elapsed()));
                    show.own(Some(picture));
                    feed.push(&burst, gain);
                    log(now, format!("{}  {label}", cfg.call));
                    let t = t0.elapsed().as_secs_f64();
                    tx = Some((label, t + burst.len() as f64 / FS));
                }
                None => log(now, "no answer: the station stops".to_string()),
            }
        }

        // ---- The window.
        while history.front().is_some_and(|h| h.0 < now - 30.0) {
            history.pop_front();
        }
        let sent = st.confirmed();
        history.push_back((now, total + sent));
        let (ta, ba) = *history.front().unwrap();
        let counts = st.counts();
        {
            let mut v = view.lock().unwrap();
            v.time = now;
            v.state = st.state;
            v.width = st.link_width();
            v.levels = st.levels();
            v.heard = st.heard.clone();
            v.report = st.report().cloned();
            v.live = live.clone();
            v.queue = st.waiting();
            v.sent_bytes = sent;
            v.received_bytes = local_rx;
            v.rate = if now - ta > 1.0 { ((total + sent - ba) * 8) as f32 / (now - ta) as f32 } else { 0.0 };
            v.bursts = (counts.0, counts.1);
            v.audio_db = audio_db;
            v.on_air = match (&tx, &rx_show) {
                (Some((label, _)), _) => Some((label.clone(), true)),
                (None, Some((what, _))) => Some((what.clone(), false)),
                _ => None,
            };
            // The load of the last 30 s. Before, it was the mean since the
            // start, which hid a change.
            while work.len() > 1 && work[1].0 < now - 30.0 {
                work.pop_front();
            }
            work.push_back((now, ear.busy_s));
            let (t, w) = work[0];
            v.load = if now - t > 1.0 { ((ear.busy_s - w) / (now - t)) as f32 } else { 0.0 };
            if st.state != State::Idle && !st.peer.is_empty() {
                v.far = st.peer.clone();
            }
        }
        // 5 ms: the window gets new rows and figures for each 60 Hz frame.
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The waterfall and the monitor, on their own thread (Arclamp, on an 8th gen
/// Core: the window stopped while the receiver decoded). The thread reads its
/// own copy of the input. While the station sends, it shows the burst at the
/// speed of the clock in place of the input.
struct Show {
    own: Arc<Mutex<Option<VecDeque<C32>>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Show {
    fn start(tap: crate::audio::Tap, mut speaker: Feed, view: Arc<Mutex<View>>) -> Show {
        let own: Arc<Mutex<Option<VecDeque<C32>>>> = Arc::default();
        let stop: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let (own2, stop2) = (own.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut fall = Fall::new();
            let mut last = Instant::now();
            // Samples of the burst that are due, with the part of a sample.
            let mut due = 0.0f64;
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                let x = tap.take();
                let now = Instant::now();
                let dt = (now - last).as_secs_f64();
                last = now;
                let rows = match own2.lock().unwrap().as_mut() {
                    Some(burst) => {
                        due += dt * FS;
                        let n = (due as usize).min(burst.len());
                        due -= n as f64;
                        if burst.is_empty() {
                            due = 0.0;
                        }
                        let part: Vec<C32> = burst.drain(..n).collect();
                        fall.push(&part, false)
                    }
                    None => {
                        due = 0.0;
                        speaker.push(&x, 1.0);
                        fall.push(&x, true)
                    }
                };
                if !rows.is_empty() {
                    let mut v = view.lock().unwrap();
                    v.rows_total += rows.len() as u64;
                    v.rows.extend(rows);
                    while v.rows.len() > ROWS {
                        v.rows.pop_front();
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        Show { own, stop }
    }

    /// The burst that the station sends, or None when it is over.
    fn own(&self, burst: Option<VecDeque<C32>>) {
        *self.own.lock().unwrap() = burst;
    }
}

impl Drop for Show {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
