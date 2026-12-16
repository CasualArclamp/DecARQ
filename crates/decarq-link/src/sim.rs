//! Two stations and the channel model between them: the loopback of the first
//! milestone. Time counts in samples at 12 kHz.

use crate::station::{SWITCH_S, State, Station};
use crate::{Ack, LEVELS, Receiver, Sender};
use decarq_chan::{Channel, Model, Noise};
use decarq_core::{C32, FS, Profile, power};


pub struct Setup<'a> {
    pub profile: Profile,
    pub model: &'a Model,
    pub snr_db: f32,
    pub seconds: f64,
    /// `Some(n)`: stay at level n. `None`: the receiver selects the level.
    pub level: Option<usize>,
    pub seed: u64,
    /// The SNR goes from `snr_db` to `snr_db + ramp_db` through the run.
    pub ramp_db: f32,
    /// Keep what is on the air, for a recording.
    pub record: bool,
    /// `Some`: the OFDM bursts keep this guard option.
    pub guard: Option<decarq_phy::fast::Guard>,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub seconds: f64,
    pub delivered_bytes: usize,
    pub wrong_bytes: usize,
    pub bursts: usize,
    pub repeats: usize,
    pub lost_acks: usize,
    pub not_identified: usize,
    /// Cycles where the receiver found no data burst, where the sender found no
    /// ACK preamble, and where the ACK frame did not decode.
    pub no_burst: usize,
    pub no_ack_preamble: usize,
    pub ack_not_decoded: usize,
    /// Data bursts at each level.
    pub at_level: [usize; LEVELS.len()],
    /// With `record`: the two directions as a listener hears them, at 12 kHz
    /// complex baseband, and the time, level and SNR of each data burst.
    pub audio: Vec<C32>,
    pub events: Vec<(f64, usize, f32)>,
}

impl Outcome {
    /// Payload bits each second, all overhead counted.
    pub fn throughput(&self) -> f64 {
        (self.delivered_bytes * 8) as f64 / self.seconds
    }
}

/// One burst through one direction of the channel, with noise.
fn pass(chan: &mut Channel, burst: &[C32], snr_db: f32, seed: u64) -> Vec<C32> {
    let mut tx = vec![C32::ZERO; 1200];
    tx.extend_from_slice(burst);
    tx.extend(std::iter::repeat_n(C32::ZERO, 1200));
    let mut rx = chan.process(&tx);
    Noise::new(seed, power(burst), snr_db).add(&mut rx);
    rx
}

pub fn run(setup: &Setup) -> Outcome {
    let switch = (SWITCH_S * FS) as usize;
    // The two directions fade independently (draft: a real path is the same both ways).
    let mut forward = Channel::new(setup.model, setup.seed);
    let mut back = Channel::new(setup.model, setup.seed ^ 0xBAC0);
    let mut sender = Sender::new(setup.profile, setup.level.unwrap_or(0));
    sender.fixed_guard = setup.guard;
    // Test bytes without end: the queue always fills a burst.
    let mut fed = 0usize;
    let mut receiver = Receiver::new(setup.profile);
    let mut out = Outcome::default();
    let ack_len = |fast| Ack { expect: 0, level: 0, got_level: 0, turn: false }.burst(setup.profile, fast).len();
    let ack_len = [ack_len(false), ack_len(true)];
    let mut now = 0usize;
    let mut n = 0u64;
    while (now as f64) < setup.seconds * FS {
        n += 1;
        out.at_level[sender.level] += 1;
        let snr_db = setup.snr_db + setup.ramp_db * (now as f64 / (setup.seconds * FS)) as f32;
        while sender.waiting() < 8192 {
            sender.push(&(fed..fed + 4096).map(|i| crate::stream_byte(setup.seed, i)).collect::<Vec<u8>>());
            fed += 4096;
        }
        let burst = sender.burst();
        let rx = pass(&mut forward, &burst, snr_db, setup.seed.wrapping_add(n * 2));
        let quiet = |count: usize| Noise::new(setup.seed.wrapping_add(n * 7919 + count as u64), power(&burst), snr_db).only(count);
        if setup.record {
            out.events.push((now as f64 / FS, sender.level, snr_db));
            out.audio.extend_from_slice(&rx);
            out.audio.extend(quiet(switch));
        }
        back.skip(rx.len() + switch);
        forward.skip(switch);
        now += rx.len() + switch;
        // The ACK slot.
        // The sender listens for the ACK class that it asked for, for that long.
        let asked = sender.fast_ack;
        let slot = ack_len[usize::from(asked)] + 2400;
        let reply = receiver.on_burst(&rx);
        if reply.is_none() {
            out.no_burst += 1;
        }
        let mut heard = None;
        let flutter = sender.flutter();
        // 500 profile: a receiver on a channel that changes fast answers with
        // the tone form. The sender listens for the two forms.
        let tones = setup.profile == Profile::P500 && receiver.flutter();
        let short = tones && receiver.short_ack();
        let slot = if tones { (crate::tone_ack_seconds(short) * FS) as usize + 2400 } else { slot };
        let ack = reply.and_then(|(a, fast)| {
            let tx = if tones { a.tone_burst(short) } else { a.burst(setup.profile, fast) };
            let rxa = pass(&mut back, &tx, snr_db, setup.seed.wrapping_add(n * 2 + 1));
            if setup.record {
                heard = Some(rxa.clone());
            }
            let mut found = None;
            let got = if tones {
                Ack::receive_tone(&rxa).map(|(a, f)| {
                    sender.note_tone_span(f.span_ms);
                    (a, f.snr_db)
                })
            } else if fast == asked {
                Ack::receive(setup.profile, &rxa, fast, flutter, &mut found)
            } else {
                None
            };
            if got.is_none() {
                if found.is_some() { out.ack_not_decoded += 1 } else { out.no_ack_preamble += 1 }
            }
            if let Some(s) = &found {
                sender.note_channel(s, fast);
            }
            got
        });
        if setup.record {
            match heard {
                Some(rxa) => out.audio.extend(rxa),
                None => out.audio.extend(quiet(slot)),
            }
            out.audio.extend(quiet(switch + 1));
        }
        forward.skip(slot + switch);
        back.skip(switch);
        now += slot + switch;
        sender.on_ack(ack, setup.level.is_some());
    }
    out.seconds = now as f64 / FS;
    out.delivered_bytes = sender.delivered_bytes;
    out.bursts = sender.bursts;
    out.repeats = sender.repeats;
    out.lost_acks = sender.lost_acks;
    out.not_identified = receiver.not_identified;
    // What the receiver gave out must be the stream, and it must have all that
    // the sender counts as through.
    out.wrong_bytes = receiver.delivered.iter().enumerate().filter(|&(i, &b)| b != crate::stream_byte(setup.seed, i)).count()
        + sender.delivered_bytes.saturating_sub(receiver.delivered.len());
    out
}

/// A session of two stations: connect, messages in the two directions,
/// disconnect.
pub struct Script<'a> {
    pub profile: Profile,
    pub model: &'a Model,
    pub snr_db: f32,
    pub seed: u64,
    /// Messages in sequence: the station (0 is the one that calls) and the
    /// byte count.
    pub messages: &'a [(usize, usize)],
    /// True: all messages are in the queues at connect. False: a message
    /// starts when the one before it is through.
    pub together: bool,
    pub max_seconds: f64,
    pub record: bool,
}

#[derive(Debug, Default)]
pub struct Session {
    /// Time at which the calling station got the accept burst.
    pub connect_s: Option<f64>,
    pub connect_tries: u32,
    pub seconds: f64,
    /// Bytes that came out at the other station, for the data of each station.
    pub delivered: [usize; 2],
    pub wrong_bytes: usize,
    /// Times that the turn changed.
    pub turns: usize,
    /// Times that the two stations sent at the same time.
    pub collisions: usize,
    /// All messages came through, and the two stations are idle at the end.
    pub complete: bool,
    /// Time, station and name of each burst.
    pub log: Vec<(f64, usize, String)>,
    pub audio: Vec<C32>,
}

pub const CALLS: [&str; 2] = ["AB1CDE", "XY9ZZZ/P"];

pub fn session(script: &Script) -> Session {
    let mut st = [Station::new(script.profile, CALLS[0]).unwrap(), Station::new(script.profile, CALLS[1]).unwrap()];
    // chan[i] carries what station i sends.
    let mut chan = [Channel::new(script.model, script.seed), Channel::new(script.model, script.seed ^ 0xBAC0)];
    let mut pos = [0usize; 2];
    let mut out = Session::default();
    let total: [usize; 2] = [0, 1].map(|w| script.messages.iter().filter(|m| m.0 == w).map(|m| m.1).sum());
    let mut queued = [0usize; 2];
    let mut got: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut next = 0usize;
    let mut through = [0usize; 2];
    let mut closing = false;
    let mut now = 0.0f64;
    let mut n = 0u64;
    let mut ref_power = 0f32;
    let mut recorded = 0usize;
    st[0].connect(CALLS[1], 0.0);
    while now < script.max_seconds {
        // The application: messages, then the disconnect.
        for w in 0..2 {
            got[w].extend(st[1 - w].received());
        }
        if out.connect_s.is_none() && st[0].connected() {
            out.connect_s = Some(now);
        }
        while next < script.messages.len() {
            let (w, bytes) = script.messages[next];
            let before_done = next == 0 || script.together || got.iter().zip(&through).all(|(g, &t)| g.len() >= t);
            if !before_done || !st[w].connected() {
                break;
            }
            let data: Vec<u8> = (queued[w]..queued[w] + bytes).map(|i| crate::stream_byte(script.seed + w as u64, i)).collect();
            st[w].send(&data, now);
            queued[w] += bytes;
            through[w] = queued[w];
            next += 1;
        }
        if !closing && next == script.messages.len() && out.connect_s.is_some() && (0..2).all(|w| got[w].len() >= total[w]) {
            closing = true;
            st[0].disconnect(now);
        }
        // The station with the earlier deadline sends.
        let i = match (st[0].deadline(), st[1].deadline()) {
            (None, None) => break,
            (Some(_), None) => 0,
            (None, Some(_)) => 1,
            (Some(a), Some(b)) => usize::from(b < a),
        };
        let j = 1 - i;
        let t = st[i].deadline().unwrap().max(now);
        let Some((label, burst)) = st[i].transmit(t) else { continue };
        n += 1;
        if ref_power == 0.0 {
            ref_power = power(&burst);
        }
        let at = (t * FS) as usize;
        chan[i].skip(at.saturating_sub(pos[i]));
        let rx = pass(&mut chan[i], &burst, script.snr_db, script.seed.wrapping_add(n * 2));
        pos[i] = at + rx.len();
        let end = t + rx.len() as f64 / FS;
        out.log.push((t, i, label));
        if script.record {
            let gap = at.saturating_sub(recorded);
            out.audio.extend(Noise::new(script.seed.wrapping_add(n * 7919), ref_power, script.snr_db).only(gap));
            out.audio.extend_from_slice(&rx);
            recorded = at.max(recorded) + rx.len();
        }
        // A station that starts to send before it can find the preamble of
        // this burst does not hear it, and its own burst is lost too.
        if let Some(dj) = st[j].deadline()
            && dj < t + 1.3
            && dj < end
        {
            out.collisions += 1;
            let tj = dj.max(t);
            if let Some((label, other)) = st[j].transmit(tj) {
                out.log.push((tj, j, format!("{label} (collision)")));
                now = end.max(tj + (other.len() + 2400) as f64 / FS);
                continue;
            }
        }
        st[j].hear(&rx, end);
        now = end;
    }
    for w in 0..2 {
        got[w].extend(st[1 - w].received());
        out.delivered[w] = got[w].len();
        out.wrong_bytes += got[w].iter().enumerate().filter(|&(k, &b)| b != crate::stream_byte(script.seed + w as u64, k)).count();
        out.wrong_bytes += got[w].len().saturating_sub(queued[w]);
    }
    out.seconds = now;
    out.connect_tries = st[0].connect_tries;
    out.turns = st[0].turns + st[1].turns;
    out.complete = closing && st.iter().all(|x| x.state == State::Idle) && (0..2).all(|w| got[w].len() == total[w]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two paths 7 ms apart: the medium guard (4 ms) fails, and the sender
    /// goes to the long guard from the sounding. Measured at 20 dB: 2180 bit/s,
    /// and 460 bit/s with the medium guard.
    #[test]
    fn a_long_delay_link_goes_to_the_long_guard() {
        let model = decarq_chan::model("nvis").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: 20.0, seconds: 150.0, level: None, seed: 1, ramp_db: 0.0, record: false, guard: None });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.throughput() > 1200.0, "{o:?}");
    }

    #[test]
    fn a_flutter_link_goes_to_the_mfsk_levels() {
        // One path with a Doppler spread of 25 Hz: the coherent levels fail.
        let model = decarq_chan::model("flutter").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: 8.0, seconds: 200.0, level: None, seed: 1, ramp_db: 0.0, record: false, guard: None });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.at_level[crate::FIRST_MFSK..].iter().sum::<usize>() > 15, "{o:?}");
        assert!(o.throughput() > 80.0, "{o:?}");
    }

    /// 10 Hz with a delay span of 6 ms (`ld`): the coherent levels have
    /// repeats in half of their bursts there, and the link goes to
    /// differential OFDM. Measured at 18 dB: 695 to 703 bit/s; with the
    /// coherent levels only (v0.1.13): 209 to 244 bit/s. The 500 profile:
    /// 101 to 105 bit/s; before: 45 to 47 bit/s.
    #[test]
    fn a_10_hz_link_goes_to_differential_ofdm() {
        let model = decarq_chan::model("ld").unwrap();
        for (profile, least) in [(Profile::P2400, 500.0), (Profile::P500, 75.0)] {
            let o = run(&Setup { profile, model: &model, snr_db: 18.0, seconds: 300.0, level: None, seed: 1, ramp_db: 0.0, record: false, guard: None });
            assert_eq!(o.wrong_bytes, 0);
            assert!(o.at_level[crate::first_dofdm(profile)..].iter().sum::<usize>() > 15, "{o:?}");
            assert!(o.throughput() > least, "{o:?}");
        }
    }

    #[test]
    fn a_strong_steady_link_delivers_right_data_at_the_top_level() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: 32.0, seconds: 150.0, level: None, seed: 1, ramp_db: 0.0, record: false, guard: None });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.at_level[crate::FIRST_MFSK - 1] > 3, "{o:?}");
        assert!(o.throughput() > 4000.0, "{o:?}");
    }

    #[test]
    fn a_weak_link_still_delivers_right_data() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: -11.0, seconds: 90.0, level: None, seed: 2, ramp_db: 0.0, record: false, guard: None });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.delivered_bytes > 0, "{o:?}");
    }

    /// The sender changes level with data in flight here. Before the ACK had a
    /// stream position, this run gave 145 wrong bytes.
    #[test]
    fn level_changes_on_a_fading_link_lose_no_data() {
        let model = decarq_chan::model("mm").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: -10.0, seconds: 400.0, level: None, seed: 1, ramp_db: 0.0, record: false, guard: None });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.delivered_bytes > 300, "{o:?}");
    }

    fn script(model: &Model, snr_db: f32, messages: &[(usize, usize)], together: bool) -> Session {
        session(&Script { profile: Profile::P2400, model, snr_db, seed: 4, messages, together, max_seconds: 900.0, record: false })
    }

    /// Two paths 7 ms apart with a Doppler spread of 30 Hz: the coherent
    /// connect burst gets no answer, and the fourth try has the MFSK body.
    #[test]
    fn a_call_on_a_flutter_channel_connects_with_the_mfsk_burst() {
        let model = decarq_chan::model("hd").unwrap();
        let o = session(&Script { profile: Profile::P2400, model: &model, snr_db: 12.0, seed: 1, messages: &[(0, 300), (1, 300)], together: false, max_seconds: 900.0, record: false });
        assert!(o.complete, "{:?}", o.log);
        assert!(o.log.iter().any(|l| l.2.contains("CONNECT MFSK")), "{:?}", o.log);
        assert_eq!((o.delivered, o.wrong_bytes, o.collisions), ([300, 300], 0, 0));
    }

    #[test]
    fn two_stations_connect_talk_in_turns_and_disconnect() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = script(&model, 10.0, &[(0, 3000), (1, 5000), (0, 200), (1, 40)], false);
        assert!(o.complete, "{:?}", o.log);
        assert_eq!((o.delivered, o.wrong_bytes, o.collisions), ([3200, 5040], 0, 0));
        assert_eq!(o.connect_tries, 1);
        assert!(o.turns >= 4, "{}", o.turns);
    }

    #[test]
    fn two_stations_with_data_at_the_same_time_share_the_link() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = script(&model, 3.0, &[(0, 12_000), (1, 12_000)], true);
        assert!(o.complete, "{:?}", o.log);
        assert_eq!((o.delivered, o.wrong_bytes), ([12_000, 12_000], 0));
        // The station that calls does not send all its data first.
        assert!(o.turns >= 3, "{}", o.turns);
    }

    /// Before a short message had a short burst, this session took 125 s.
    #[test]
    fn short_messages_on_a_strong_link_use_short_bursts() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = script(&model, 25.0, &[(0, 40), (1, 40), (0, 40), (1, 40), (0, 40), (1, 40)], false);
        assert!(o.complete, "{:?}", o.log);
        assert_eq!((o.delivered, o.wrong_bytes), ([120, 120], 0));
        assert!(o.seconds < 80.0, "{}", o.seconds);
    }

    /// Two faults that this session showed. The zero bytes that fill a burst
    /// gave all-zero code words, and the clip destroyed that OFDM signal: each
    /// first burst failed. And a station that waited for a short preamble took
    /// the disconnect burst for data and answered with an ACK.
    #[test]
    fn fill_bytes_need_no_repeat_and_the_disconnect_gets_its_answer() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = script(&model, 22.0, &[(0, 1500), (1, 1500), (0, 1500), (1, 1500)], false);
        assert!(o.complete, "{:?}", o.log);
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.log.iter().all(|x| !x.2.contains("repeat")), "{:?}", o.log);
        let last: Vec<&str> = o.log.iter().rev().take(2).map(|x| x.2.as_str()).collect();
        assert_eq!(last, ["DISCONNECT", "DISCONNECT"], "{:?}", o.log);
    }

    #[test]
    fn a_session_on_a_weak_fading_link_loses_no_data() {
        let model = decarq_chan::model("mm").unwrap();
        let o = script(&model, -6.0, &[(0, 300), (1, 300), (0, 60)], false);
        assert_eq!(o.wrong_bytes, 0, "{:?}", o.log);
        assert!(o.complete, "{:?}", o.log);
    }
}
