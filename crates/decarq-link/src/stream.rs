//! Reception from a continuous stream of samples, as a sound card gives it.
//!
//! The simulation of `sim.rs` gives each burst to the receiver with its
//! limits. A real station has no limits: the [`Listener`] keeps the last
//! seconds of samples and lets the station look at them again each time more
//! samples come in, until the station can read a burst.

use crate::station::{Control, Kind, MAX_BURST_S, Seen, State, Station};
use decarq_core::Profile;
use decarq_core::{C32, FS};

/// Samples between two looks: 0.2 s. With no burst in the buffer, the
/// listener makes the gap longer on a slow processor (up to `LOOK_MAX`).
const LOOK: usize = 2400;
/// The longest gap between two looks with no burst: 1 s.
const LOOK_MAX: usize = 12000;
/// The part of the processor time that the looks with no burst can use.
/// Measured on a Ryzen 7 9800X3D: a look at 1.6 s of noise takes 24 ms
/// (hop::find 10 ms, acquire 13 ms), 15 % of one core at 0.2 s gaps. An
/// older processor can need three times as long.
const IDLE_LOAD: f64 = 0.3;
/// The same, while a burst comes in. A longer gap makes the answer late: with
/// 0.5 the turn took 0.1 to 0.3 s more (measured on a simulated link).
const BURST_LOAD: f64 = 0.9;
/// With no preamble in the samples, the listener keeps this much: more than
/// the long preamble (1.3 s with its tail).
const KEEP_S: f64 = 1.6;
/// After a burst that the station cannot read, the listener keeps this much.
/// The sender of a call that had no answer calls again 5 to 6 s after its
/// burst of 4.2 s (derived), so the next call is at most 4 s old here.
const NEXT_S: f64 = 4.0;

/// The longest burst that an idle station can read: a call, s. Each control
/// burst has the same length for a width and a kind of burst.
fn call_s() -> f64 {
    static S: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *S.get_or_init(|| {
        let c = Control { kind: Kind::Connect, level: 0, to: "AB1CDE".into(), from: "AB1CDE".into() };
        let longest = [c.burst(Profile::P2400).len(), c.burst(Profile::P500).len(), c.burst_flutter(Profile::P2400).len(), c.burst_flutter(Profile::P500).len()].into_iter().max().unwrap_or(0);
        longest as f64 / FS
    })
}

/// An idle station that sees a preamble: samples between two looks, 0.5 s. A
/// sound that is not a call can pass the preamble search. Then the looks at
/// each 0.2 s used up to 90 % of a processor core for 9.5 s (Arclamp: "the
/// longer the reciving goes on with no signal the higher the RX load"). The
/// answer to a call is at most 0.3 s later.
const LOOK_CALL: usize = 6000;
/// The part of the processor time for these looks.
const CALL_LOAD: f64 = 0.5;

pub struct Listener {
    buf: Vec<C32>,
    fresh: usize,
    /// When the station first saw a preamble that it cannot read.
    since: Option<f64>,
    /// A burst with a known length is in the buffer: no look before the
    /// buffer has this many samples. A look at a long buffer costs time.
    wait_for: usize,
    /// Samples between two looks with no burst.
    gap: usize,
    /// Looks and the time they took, for a load figure.
    pub looks: usize,
    pub busy_s: f64,
    /// For a test of a slow processor: each look takes this many times as
    /// long (1 = no change). `DECARQ_SLOW` in the station window sets it.
    pub slow: f64,
}

impl Default for Listener {
    fn default() -> Self {
        Listener::new()
    }
}

impl Listener {
    pub fn new() -> Listener {
        Listener { buf: Vec::new(), fresh: 0, since: None, wait_for: 0, gap: LOOK, looks: 0, busy_s: 0.0, slow: 1.0 }
    }

    /// A burst that the station cannot read yet is in the buffer.
    pub fn busy(&self) -> bool {
        self.since.is_some()
    }

    /// The samples that the listener keeps.
    pub fn samples(&self) -> &[C32] {
        &self.buf
    }

    /// Forgets the samples: the station sent a burst, or the audio had a gap.
    pub fn clear(&mut self) {
        self.buf.clear();
        self.fresh = 0;
        self.since = None;
        self.wait_for = 0;
        self.gap = LOOK;
    }

    /// New samples; `now` is the time of the last one. True when the station
    /// read a burst.
    pub fn push(&mut self, st: &mut Station, x: &[C32], now: f64) -> bool {
        self.buf.extend_from_slice(x);
        self.fresh += x.len();
        // With a known length, the look comes when the burst is complete.
        let gap = if self.wait_for > 0 { 1 } else { self.gap };
        if self.fresh < gap || self.buf.len() < self.wait_for {
            return false;
        }
        self.fresh = 0;
        let t0 = std::time::Instant::now();
        if self.since.is_none() {
            st.new_samples();
        }
        let seen = st.hear_stream(&self.buf, now, false);
        self.looks += 1;
        let mut took = t0.elapsed().as_secs_f64();
        if self.slow > 1.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(took * (self.slow - 1.0)));
            took *= self.slow;
        }
        self.busy_s += took;
        match seen {
            Seen::Read => {
                self.clear();
                return true;
            }
            Seen::Preamble => {
                // Not more than the longest burst, if the header was read wrong.
                self.wait_for = st.need().min(self.buf.len() + (MAX_BURST_S * FS) as usize);
                // A burst of unknown length makes each look longer. The looks
                // must not take more time than the audio, or the audio waits.
                let idle = st.state == State::Idle;
                self.gap = if idle { ((took / CALL_LOAD * FS) as usize).clamp(LOOK_CALL, LOOK_MAX) } else { ((took / BURST_LOAD * FS) as usize).clamp(LOOK, LOOK_MAX) };
                // An idle station can read a call only, and a call is shorter
                // than the longest data burst.
                let longest = if idle { call_s() + 1.0 } else { MAX_BURST_S + 0.5 };
                let since = *self.since.get_or_insert(now);
                // The longest burst is over: the station cannot read this one.
                // The next one can be in the buffer already, so its samples stay.
                // Without them, a second call that came at this time was lost:
                // 4 of 12 connects on the flutter channel took 10 to 30 s more
                // (measured, `decarq stream`).
                if now - since > longest {
                    if st.hear_stream(&self.buf, now, true) == Seen::Read {
                        self.clear();
                        return true;
                    }
                    let tail = self.buf.split_off(self.buf.len().saturating_sub((NEXT_S * FS) as usize));
                    self.clear();
                    self.buf = tail;
                }
            }
            Seen::Nothing => {
                self.since = None;
                self.wait_for = 0;
                // A gap that keeps the looks under IDLE_LOAD of the time. The
                // buffer keeps the gap too, so that no preamble is cut.
                let want = (took / IDLE_LOAD * FS) as usize;
                self.gap = want.clamp(LOOK, LOOK_MAX);
                let keep = (KEEP_S * FS) as usize + self.gap;
                if self.buf.len() > keep {
                    self.buf.drain(..self.buf.len() - keep);
                }
            }
        }
        false
    }
}

/// Two stations on a continuous simulated channel: for tests and for
/// `decarq stream`.
pub struct StreamRun {
    pub seconds: f64,
    pub connected: bool,
    pub closed: bool,
    /// Bytes that each station gave out, and if they are the bytes sent.
    pub delivered: [usize; 2],
    pub right: bool,
    /// Bursts sent while the other station sent.
    pub overlaps: usize,
    /// Processor time of the listeners for each second of audio.
    pub load: f64,
    pub log: Vec<String>,
}

/// `messages`: (station, bytes), queued at the connect. The run ends after
/// the disconnect or at `max_s`.
pub fn run(model: &decarq_chan::Model, snr_db: f32, messages: &[(usize, usize)], seed: u64, max_s: f64) -> StreamRun {
    run_late(model, snr_db, messages, seed, max_s, [0.0; 2])
}

/// As `run`, with stations on slow processors: each burst of station `i` goes
/// out `late[i]` seconds after its time.
pub fn run_late(model: &decarq_chan::Model, snr_db: f32, messages: &[(usize, usize)], seed: u64, max_s: f64, late: [f64; 2]) -> StreamRun {
    run_width(decarq_core::Profile::P2400, model, snr_db, messages, seed, max_s, late)
}

/// As `run_late`, for a call of a width. The other station has the 2400 Hz
/// width selected, so it must find the width of the call.
pub fn run_width(profile: decarq_core::Profile, model: &decarq_chan::Model, snr_db: f32, messages: &[(usize, usize)], seed: u64, max_s: f64, late: [f64; 2]) -> StreamRun {
    use crate::station::{Control, Kind};
    use decarq_chan::{Channel, Noise};
    use decarq_core::{Profile, power};
    use std::collections::VecDeque;

    const TICK: usize = 1200;
    let calls = crate::sim::CALLS;
    let mut st = [Station::new(profile, calls[0]).unwrap(), Station::new(Profile::P2400, calls[1]).unwrap()];
    let mut ear = [Listener::new(), Listener::new()];
    let mut chan = [Channel::new(model, seed), Channel::new(model, seed ^ 0xBAC0)];
    let ref_power = power(&Control { kind: Kind::Connect, level: 0, to: calls[1].into(), from: calls[0].into() }.burst(profile));
    // What is on the way to each station.
    let mut air: [VecDeque<C32>; 2] = [VecDeque::new(), VecDeque::new()];
    let mut busy_until = [0f64; 2];
    let mut sent: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut got: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut out = StreamRun { seconds: 0.0, connected: false, closed: false, delivered: [0; 2], right: false, overlaps: 0, load: 0.0, log: Vec::new() };
    let mut queued = false;
    let mut closing = false;
    let mut n = 0u64;
    let mut tick = 0usize;
    st[0].connect(calls[1], 0.0);
    loop {
        let now = tick as f64 * TICK as f64 / FS;
        if now > max_s {
            break;
        }
        // The applications.
        if st[0].connected() && st[1].connected() {
            out.connected = true;
            if !queued {
                queued = true;
                for &(who, bytes) in messages {
                    let text: Vec<u8> = (0..bytes).map(|i| crate::stream_byte(seed + who as u64, sent[who].len() + i)).collect();
                    st[who].send(&text, now);
                    sent[who].extend(text);
                }
            }
        }
        for i in 0..2 {
            got[i].extend(st[i].received());
        }
        if queued && !closing && got[0].len() == sent[1].len() && got[1].len() == sent[0].len() && st[0].waiting() == 0 && st[1].waiting() == 0 {
            closing = true;
            st[0].disconnect(now);
        }
        if closing && !st[0].connected() && !st[1].connected() && st[0].deadline().is_none() && st[1].deadline().is_none() {
            out.closed = true;
            break;
        }
        // Transmit.
        for i in 0..2 {
            if now < busy_until[i] || !st[i].due(now - late[i], ear[i].busy()) {
                continue;
            }
            let Some((label, burst)) = st[i].transmit(now) else { continue };
            n += 1;
            if now < busy_until[1 - i] {
                out.overlaps += 1;
            }
            out.log.push(format!("{now:8.2} s  {}  {label}", calls[i]));
            let mut tx = burst.clone();
            tx.extend(std::iter::repeat_n(C32::ZERO, 600));
            let rx = chan[i].process(&tx);
            let scale = (ref_power / power(&burst).max(1e-12)).sqrt();
            let dest = &mut air[1 - i];
            if dest.len() < rx.len() {
                dest.resize(rx.len(), C32::ZERO);
            }
            for (d, v) in dest.iter_mut().zip(&rx) {
                *d += v * scale;
            }
            busy_until[i] = now + burst.len() as f64 / FS;
            ear[i].clear();
        }
        // Receive one tick.
        let end = (tick + 1) as f64 * TICK as f64 / FS;
        for j in 0..2 {
            let mut chunk: Vec<C32> = (0..TICK).map(|_| air[j].pop_front().unwrap_or(C32::ZERO)).collect();
            n += 1;
            let noise = Noise::new(seed.wrapping_add(n * 7919), ref_power, snr_db).only(TICK);
            chunk.iter_mut().zip(&noise).for_each(|(c, v)| *c += v);
            // Half duplex: a station does not listen while it sends.
            if end > busy_until[j] + 0.05 {
                ear[j].push(&mut st[j], &chunk, end);
            }
        }
        tick += 1;
    }
    out.seconds = tick as f64 * TICK as f64 / FS;
    out.delivered = [got[0].len(), got[1].len()];
    out.right = got[0] == sent[1] && got[1] == sent[0];
    out.load = (ear[0].busy_s + ear[1].busy_s) / (2.0 * out.seconds.max(1e-9));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_stations_talk_through_a_continuous_stream() {
        let model = decarq_chan::model("awgn").unwrap();
        let r = run(&model, 15.0, &[(0, 600), (1, 1500)], 3, 240.0);
        assert!(r.connected && r.closed, "{:#?}", r.log);
        assert!(r.right && r.delivered == [1500, 600], "{:?} {:#?}", r.delivered, r.log);
        assert_eq!(r.overlaps, 0, "{:#?}", r.log);
    }

    /// On a clean link the station stays at the OFDM levels. A long-preamble
    /// look at a burst with the short preamble gave a false Doppler spread,
    /// and the link went to level 24 for each second burst.
    #[test]
    fn a_clean_link_stays_at_ofdm() {
        let model = decarq_chan::model("awgn").unwrap();
        let r = run(&model, 45.0, &[(0, 12000)], 5, 240.0);
        println!("{:.0} s, {:#?}", r.seconds, r.log);
        assert!(r.right, "{:?}", r.delivered);
        assert!(!r.log.iter().any(|l| l.contains("DATA level 2") || l.contains("DATA level 16")), "{:#?}", r.log);
    }

    /// Noise is not a burst: a busy listener holds the own transmission back.
    #[test]
    fn white_noise_does_not_make_the_listener_busy() {
        let mut st = Station::new(decarq_core::Profile::P2400, "AB1CDE").unwrap();
        let mut ear = Listener::new();
        let noise = decarq_chan::Noise::new(5, 1.0, 0.0).only(60 * FS as usize);
        let busy = noise.chunks(1200).enumerate().filter(|(i, c)| !ear.push(&mut st, c, (i + 1) as f64 * 0.1) && ear.busy()).count();
        // 600 parts of 0.1 s. One false preamble holds about 1.6 s.
        assert!(busy <= 20, "busy for {busy} of 600 parts");
    }

    /// A preamble with no call after it: an idle listener lets it go after
    /// the length of a call, and it looks at it each 0.5 s only.
    #[test]
    fn an_idle_listener_lets_a_false_preamble_go() {
        let mut st = Station::new(Profile::P2400, "AB1CDE").unwrap();
        let mut ear = Listener::new();
        let call = Control { kind: Kind::Connect, level: 0, to: "XY9ZZZ".into(), from: "AB1CDE".into() }.burst(Profile::P2400);
        let mut x = decarq_chan::Noise::new(5, decarq_core::power(&call), 10.0).only(12 * FS as usize);
        // The first 1.4 s of a call: the preamble and a little more.
        for (o, v) in x[12000..].iter_mut().zip(&call[..16800]) {
            *o += v;
        }
        let (mut first, mut last, mut looks) = (None, 0.0, 0);
        for (i, c) in x.chunks(1200).enumerate() {
            let now = (i + 1) as f64 * 0.1;
            let before = ear.looks;
            ear.push(&mut st, c, now);
            if ear.busy() {
                first.get_or_insert(now);
                last = now;
                looks += ear.looks - before;
            }
        }
        let first = first.expect("the listener saw the preamble");
        println!("busy from {first:.1} to {last:.1} s, {looks} looks, call {:.2} s", call_s());
        // The listener lets go 1 s after the length of a call, at a look.
        assert!(last - first < call_s() + 2.0 && looks <= 14, "{first} {last} {looks}");
    }

    /// A call in the 500 Hz width. The other station has the 2400 Hz width
    /// selected: it finds the width of the call.
    #[test]
    fn a_narrow_call_finds_a_wide_station() {
        let model = decarq_chan::model("mq").unwrap();
        let r = run_width(decarq_core::Profile::P500, &model, 12.0, &[(0, 1500), (1, 600)], 2, 400.0, [0.0; 2]);
        println!("{:.0} s, {:#?}", r.seconds, r.log);
        assert!(r.connected && r.closed && r.right && r.delivered == [600, 1500], "{:?} {:#?}", r.delivered, r.log);
        assert_eq!(r.overlaps, 0, "{:#?}", r.log);
    }

    /// The other station answers late, as on a slow processor (Arclamp: "the
    /// faster machine on the other end doesnt wait long enough for the ack").
    /// The data gets through, and the caller learns to wait: after the first
    /// answers no burst goes out on top of another one.
    #[test]
    fn a_fast_station_waits_for_a_slow_one() {
        let model = decarq_chan::model("awgn").unwrap();
        for late in [0.5, 1.0, 2.0] {
            let r = run_late(&model, 15.0, &[(0, 4000)], 3, 400.0, [0.0, late]);
            println!("late {late}: {:.0} s, {} overlaps, delivered {:?}", r.seconds, r.overlaps, r.delivered);
            assert!(r.right && r.delivered[1] == 4000, "late {late}: {:?} {:#?}", r.delivered, r.log);
            assert!(r.overlaps <= if late < 1.2 { 0 } else { 4 }, "late {late}: {} {:#?}", r.overlaps, r.log);
        }
    }
}

