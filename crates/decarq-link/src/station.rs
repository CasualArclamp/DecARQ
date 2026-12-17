//! A station (DESIGN.md section 6): the connect and disconnect exchange with
//! callsigns, and data in the two directions with the turn.
//!
//! One station holds the turn. It sends data bursts and the other station
//! answers each with an ACK. The holder gives the turn away with a turn burst
//! when its queue is empty, or when the other station asked for the turn and
//! the holder has sent `TURN_AFTER` bursts. Two stations with no data pass
//! the turn to and fro; that is the keep-alive of the link.
//!
//! Only the station that holds the turn, or that offered it, sends with no
//! burst heard. The other station only answers. That keeps the two stations
//! off the air at the same time after a lost burst.
//!
//! The station has no clock of its own: the caller gives it the time, asks
//! it for a burst at its deadline, and gives it what the radio heard.

use crate::{Ack, DataReport, FAST_ACK_SNR_DB, Receiver, Sender, Tried, ack_chips, ack_preamble, flutter_burst, hop_sounding, levels, name_chips, shuffle};
use decarq_phy::hop;
use decarq_phy::mfsk::Mfsk;
use decarq_core::{C32, FS, Profile};
use decarq_fec::frame::{Frame, FrameType};
use decarq_phy::dsss::{Dsss, identify, tone};
use decarq_phy::probe::{Preamble, Sounding, acquire, acquire_within, longer};

/// Time for a radio to go from transmit to receive or back (DESIGN.md: the
/// default before the stations measure it).
pub const SWITCH_S: f64 = 0.15;
/// Chips in one displayed symbol of an ACK or a turn burst: 64, about one
/// period of the preamble (63 chips), so the two parts of the diagram have the
/// same despread gain. The fast ACK (512 chips) gives 8 symbols, the long one
/// (2048 chips) 32. For the display only.
const ACK_BLOCK: usize = 64;

/// Allowance for the delay of the path and of the filters, s.
const AIR_S: f64 = 0.2;
/// The longest data burst, s (a test checks it). An MFSK level with the 8 ms
/// guard takes up to 8.5 s.
pub const MAX_BURST_S: f64 = 9.0;
/// The longest long burst, s (a test checks it). A turn can start with one.
/// The station that gave the turn sees its preamble and then holds its next
/// turn burst for `MAX_BURST_S` more (`due`), which is 18.4 s after its turn
/// burst (derived), so it does not send on top of it.
pub const MAX_LONG_S: f64 = 13.5;
/// How long a station waits for an answer to its turn burst: the other station
/// can answer with the longest data burst, and this station must not send
/// while that burst is on the air.
const OFFER_WAIT_S: f64 = MAX_BURST_S + 0.4;
/// How long a station with no data keeps the turn before it gives it back.
const IDLE_WAIT_S: f64 = 2.0;
/// A station that only answers goes back to idle after this time with no burst.
const WATCHDOG_S: f64 = 90.0;
/// Time for the answer of the other station, on top of the length of the
/// answer: both radios switch, the path, and the decode. It was 0.8 s, and a
/// station on an 8th gen Core answered later than that, so the sender sent
/// again on top of the ACK (Arclamp: "the faster machine on the other end
/// doesnt wait long enough for the ack from the slow end").
const SLACK_FIRST_S: f64 = 1.5;
/// The shortest wait, after answers that came at once.
const SLACK_MIN_S: f64 = 0.8;
/// After two answers in sequence that did not come, the sender waits this much
/// longer.
const SLACK_STEP_S: f64 = 1.0;
const SLACK_MAX_S: f64 = 5.0;
/// The wait above the latest answers.
const SLACK_OVER_S: f64 = 0.5;
const CONNECT_TRIES: u32 = 8;
const CLOSE_TRIES: u32 = 3;
const OFFER_TRIES: u32 = 8;
/// Data bursts with no ACK before the link counts as lost.
const SEND_TRIES: u32 = 20;
/// Confirmed bursts after which the holder gives the turn to a station that
/// asked for it.
const TURN_AFTER: u32 = 8;

/// Sequence numbers of the turn burst: 1 bit class, 4 bits level.
const TURN_CODE: u32 = 32768;
/// Sequence numbers of the control frames: 2 bits kind, 4 bits level.
const CTRL_CODE: u32 = 32768 + 256;
/// A control burst is two tiny frames, with the spread factor of level 1.
const CTRL_SF: usize = 12;
/// The same in the 500 profile (3.8 s on the air; 4.1 s in the 2400 profile).
const CTRL_SF_NARROW: usize = 2;
const CTRL_BITS: usize = 256;
/// The MFSK body of a control frame: the tones of level 16.
const CTRL_MFSK: Mfsk = Mfsk::new(32, 64);
const CTRL_MFSK_NARROW: Mfsk = Mfsk::narrow(8, 64);

fn ctrl_mfsk(profile: Profile) -> Mfsk {
    if profile == Profile::P500 { CTRL_MFSK_NARROW } else { CTRL_MFSK }
}
/// The form of each connect try. Odd tries have the coherent form, which
/// connects down to the lowest SNR on a steady path. Even tries have the tone
/// pattern and the MFSK body, which a flutter path can read. Thus a flutter
/// path connects at try 2, not at try 4 (Arclamp: "MFSK connect first").
fn mfsk_try(tries: u32) -> bool {
    tries.is_multiple_of(2)
}

/// Characters of a callsign. A callsign has 9 or fewer: 38^9 < 2^48, so it
/// fits in the 6 bytes of a tiny frame.
const ALPHABET: &[u8] = b" ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/";
pub const CALL_LEN: usize = 9;

/// A callsign in 6 bytes. `None` when it is too long or has other characters.
pub fn pack_call(call: &str) -> Option<[u8; 6]> {
    let call = call.trim().to_ascii_uppercase();
    if call.is_empty() || call.len() > CALL_LEN {
        return None;
    }
    let mut v = 0u64;
    for i in 0..CALL_LEN {
        let c = call.as_bytes().get(i).copied().unwrap_or(b' ');
        v = v * ALPHABET.len() as u64 + ALPHABET.iter().position(|&a| a == c)? as u64;
    }
    let b = v.to_be_bytes();
    Some([b[2], b[3], b[4], b[5], b[6], b[7]])
}

pub fn unpack_call(bytes: &[u8]) -> Option<String> {
    let mut v = bytes.iter().fold(0u64, |v, &b| v << 8 | u64::from(b));
    if bytes.len() != 6 || v >= (ALPHABET.len() as u64).pow(CALL_LEN as u32) {
        return None;
    }
    let mut out = [b' '; CALL_LEN];
    for c in out.iter_mut().rev() {
        *c = ALPHABET[(v % ALPHABET.len() as u64) as usize];
        v /= ALPHABET.len() as u64;
    }
    let call = String::from_utf8_lossy(&out).trim().to_string();
    (!call.is_empty()).then_some(call)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Connect,
    Accept,
    Disconnect,
}

const KINDS: [Kind; 3] = [Kind::Connect, Kind::Accept, Kind::Disconnect];

/// A control burst: the long preamble, then two tiny frames with the two
/// callsigns in clear. The sequence number gives the kind and a level.
#[derive(Clone, PartialEq, Debug)]
pub struct Control {
    pub kind: Kind,
    /// Accept: the level that the answering station wants for the first data.
    pub level: u8,
    pub to: String,
    pub from: String,
}

impl Control {
    fn code(kind: Kind, level: u8) -> u32 {
        CTRL_CODE + ((kind as u32) << 5 | u32::from(level & 31))
    }

    fn modem(profile: Profile, code: u32) -> Dsss {
        Dsss { pre: Preamble::connect(profile), sf: if profile == Profile::P500 { CTRL_SF_NARROW } else { CTRL_SF }, qpsk: false, code }
    }

    /// Seconds on the air.
    pub fn seconds(profile: Profile) -> f64 {
        Control::modem(profile, 0).burst_len(2 * CTRL_BITS) as f64 / FS
    }

    /// The burst. The callsigns must be valid.
    pub fn burst(&self, profile: Profile) -> Vec<C32> {
        let frame = Frame::new(FrameType::Tiny, CTRL_BITS);
        let mut bits = frame.encode(&pack_call(&self.to).expect("callsign"));
        bits.extend(frame.encode(&pack_call(&self.from).expect("callsign")));
        let order = shuffle(bits.len());
        let mixed: Vec<u8> = order.iter().map(|&i| bits[i]).collect();
        Control::modem(profile, Control::code(self.kind, self.level)).modulate(&mixed)
    }

    /// The burst for a channel that changes fast: the tone pattern, a header
    /// word with the kind and the level (bit 11 is 1), then the same frames
    /// as MFSK tones. The receiver needs no phase reference.
    pub fn burst_flutter(&self, profile: Profile) -> Vec<C32> {
        let frame = Frame::new(FrameType::Tiny, CTRL_BITS);
        let mut bits = frame.encode(&pack_call(&self.to).expect("callsign"));
        bits.extend(frame.encode(&pack_call(&self.from).expect("callsign")));
        let order = shuffle(bits.len());
        let mixed: Vec<u8> = order.iter().map(|&i| bits[i]).collect();
        let word = 1 << 11 | (self.kind as u16) << 5 | u16::from(self.level & 31);
        flutter_burst(profile, word, &ctrl_mfsk(profile).modulate(&mixed))
    }

    /// The frames of a burst with the tone pattern. `Err` gives the samples
    /// that the burst needs (0: the burst is all there, but it is not a
    /// control burst or it does not decode).
    fn read_flutter(profile: Profile, f: &hop::Found, rx: &[C32]) -> Result<(Control, Vec<C32>), usize> {
        let mfsk = ctrl_mfsk(profile);
        if f.word >> 11 != 1 {
            return Err(0);
        }
        let nbits = 2 * CTRL_BITS;
        let len = mfsk.burst_len(nbits);
        if f.body + len > rx.len() {
            return Err(f.body + len);
        }
        let part = hop::derotate(rx, f.body, len, f.offset_hz);
        let llr = mfsk.demodulate(&part, nbits);
        let order = shuffle(llr.len());
        let mut plain = vec![0f32; llr.len()];
        order.iter().zip(&llr).for_each(|(&i, &v)| plain[i] = v);
        let frame = Frame::new(FrameType::Tiny, CTRL_BITS);
        let call = |soft: &[f32]| frame.decode(soft).and_then(|b| unpack_call(&b));
        let (Some(to), Some(from)) = (call(&plain[..CTRL_BITS]), call(&plain[CTRL_BITS..])) else { return Err(0) };
        let kind = *KINDS.get(usize::from(f.word >> 5 & 3)).ok_or(0usize)?;
        Ok((Control { kind, level: (f.word & 31) as u8, to, from }, CTRL_MFSK.points(&part, nbits, 3000)))
    }

    /// Sequence numbers of some kinds.
    fn codes(profile: Profile, kinds: &[Kind]) -> Vec<u32> {
        kinds.iter().flat_map(|&k| (0..levels(profile).len() as u8).map(move |l| Control::code(k, l))).collect()
    }

    /// The frames of a burst with a known sequence number.
    /// The frame, and its despread symbols (BPSK) for a display.
    fn read(profile: Profile, code: u32, mf: &[C32], s: &Sounding) -> Option<(Control, Vec<C32>)> {
        let modem = Control::modem(profile, code);
        let (llr, points) = modem.demodulate_points(mf, s, 2 * CTRL_BITS, modem.pilot_window(s), 2 * CTRL_BITS)?;
        let order = shuffle(llr.len());
        let mut plain = vec![0f32; llr.len()];
        order.iter().zip(&llr).for_each(|(&i, &v)| plain[i] = v);
        let frame = Frame::new(FrameType::Tiny, CTRL_BITS);
        let to = unpack_call(&frame.decode(&plain[..CTRL_BITS])?)?;
        let from = unpack_call(&frame.decode(&plain[CTRL_BITS..])?)?;
        let word = code - CTRL_CODE;
        Some((Control { kind: *KINDS.get((word >> 5) as usize)?, level: (word & 31) as u8, to, from }, points))
    }

    /// A control burst of one of `kinds` in what a station heard.
    pub fn receive(profile: Profile, rx: &[C32], kinds: &[Kind]) -> Option<(Control, f32)> {
        let pre = Preamble::connect(profile);
        let (mf, s) = acquire(&pre, rx)?;
        let (code, ratio) = identify(&pre, &mf, &s, &Control::codes(profile, kinds), name_chips(profile))?;
        (ratio >= 1.25).then(|| Control::read(profile, code, &mf, &s)).flatten().map(|c| (c.0, s.snr_db))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Not connected. The station listens for a connect burst.
    Idle,
    /// It sends connect bursts.
    Calling,
    /// It holds the turn.
    Sending,
    /// It sent a turn burst and waits for the other station to take the turn.
    Offering,
    /// The other station holds the turn. This station only answers.
    Receiving,
    /// It sends disconnect bursts.
    Closing,
}

enum Reply {
    Ack(Ack, bool),
    Accept,
    Disconnect,
}

enum Event {
    Ack(Ack),
    Turn(u8),
    Data { fast: bool },
    Control(Control),
}

/// When the station sends again with nothing heard.
enum Wait {
    Never,
    After(f64),
    /// After the first data burst of a turn: long enough for the other station
    /// to send its turn burst again, if it did not hear this burst.
    Fresh(f64),
}

/// The last burst that a station heard and could read, for a display.
#[derive(Clone, Debug, Default)]
pub struct Heard {
    pub time: f64,
    pub what: &'static str,
    pub snr_db: f32,
    pub offset_hz: f32,
    pub span_ms: f32,
    pub doppler_hz: f32,
    /// Paths: delay in ms from the strongest one, and power.
    pub taps: Vec<(f32, f32)>,
    /// Power against delay: the delay of the first value in ms, and one
    /// value for each sample of the baseband.
    pub profile: (f32, Vec<f32>),
    /// Equalised symbols of the burst, for a display: the chips of the
    /// preamble, then the symbols of a control frame. A data burst has its
    /// symbols in the `DataReport`.
    pub points: Vec<C32>,
}

/// What [`Station::hear_stream`] found in the samples.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Seen {
    /// A burst, read and acted on.
    Read,
    /// A preamble, but no burst that the station can read (yet).
    Preamble,
    Nothing,
}

pub struct Station {
    /// The width of the present link. An idle station looks for calls of each
    /// width in turn.
    profile: Profile,
    /// The width for the next call from this station.
    width: Profile,
    pub call: String,
    pub peer: String,
    pub state: State,
    tx: Sender,
    rx: Receiver,
    /// The operator's limits for the level out and the level in.
    limits: (usize, usize),
    deadline: Option<f64>,
    /// How long it waits for an answer, above the length of the answer.
    slack: f64,
    /// How late the answers came, with a slow decay.
    late: f64,
    /// End of its last burst that needs an answer, plus the answer's length.
    answer_at: Option<f64>,
    /// Answers in sequence that did not come.
    missed: u32,
    /// The last look found a burst of a known length: the number of samples it
    /// looked at, and if the burst has the tone pattern.
    found: Option<(usize, bool)>,
    reply: Option<Reply>,
    awaiting_ack: bool,
    /// It has the turn, and the other station did not answer since.
    fresh: bool,
    tries: u32,
    want_close: bool,
    peer_wants_turn: bool,
    /// Bursts confirmed since it got the turn.
    acked: u32,
    /// SNR of the last burst from the other station.
    last_snr: f32,
    /// Earliest time for a burst after the last one heard.
    earliest: f64,
    /// Times that it took the turn.
    pub turns: usize,
    pub connect_tries: u32,
    pub heard: Option<Heard>,
    /// Symbols of the last control frame.
    control_points: Vec<C32>,
    /// The control bursts of this link have the MFSK body.
    flutter_ctrl: bool,
    /// The last control burst that the station read had the MFSK body.
    heard_flutter: bool,
}

impl Station {
    /// `None` when the callsign is not valid.
    pub fn new(profile: Profile, call: &str) -> Option<Station> {
        pack_call(call)?;
        Some(Station {
            profile,
            width: profile,
            call: call.trim().to_ascii_uppercase(),
            peer: String::new(),
            state: State::Idle,
            tx: Sender::new(profile, 0),
            rx: Receiver::new(profile),
            limits: (crate::NO_LIMIT, crate::NO_LIMIT),
            deadline: None,
            slack: SLACK_FIRST_S,
            late: 0.0,
            answer_at: None,
            missed: 0,
            found: None,
            reply: None,
            awaiting_ack: false,
            fresh: false,
            tries: 0,
            want_close: false,
            peer_wants_turn: false,
            acked: 0,
            last_snr: f32::NAN,
            earliest: 0.0,
            turns: 0,
            connect_tries: 0,
            heard: None,
            control_points: Vec::new(),
            flutter_ctrl: false,
            heard_flutter: false,
        })
    }

    fn reset(&mut self, peer: &str) {
        self.peer = peer.trim().to_ascii_uppercase();
        let old = std::mem::replace(&mut self.tx, Sender::new(self.profile, 0));
        self.tx.keep_channel(&old);
        self.rx = Receiver::new(self.profile);
        self.flutter_ctrl = false;
        self.limit(self.limits.0, self.limits.1);
        self.reply = None;
        (self.slack, self.late, self.answer_at, self.missed) = (SLACK_FIRST_S, 0.0, None, 0);
        self.awaiting_ack = false;
        self.fresh = false;
        self.tries = 0;
        self.want_close = false;
        self.peer_wants_turn = false;
        self.acked = 0;
    }

    /// The operator's limits: the highest level that this station sends at,
    /// and the highest level that it asks the other station for (0 is level
    /// 1). A limit applies from the next new data, also on a link that is up.
    pub fn limit(&mut self, out: usize, inn: usize) {
        self.limits = (crate::limit_level(out), crate::limit_level(inn));
        self.tx.max_level = self.limits.0;
        self.rx.max_level = self.limits.1;
    }

    /// Start a call. Gives false when the station is not idle or the callsign
    /// is not valid.
    pub fn connect(&mut self, to: &str, now: f64) -> bool {
        if self.state != State::Idle || pack_call(to).is_none() {
            return false;
        }
        self.profile = self.width;
        self.reset(to);
        self.state = State::Calling;
        self.connect_tries = 0;
        self.deadline = Some(now);
        true
    }

    /// The width for the next call from this station. The width of a link that
    /// is up does not change. A call from another station comes in at its width
    /// (Arclamp: "Caller selects").
    pub fn set_width(&mut self, width: Profile) {
        self.width = width;
        if self.state == State::Idle && self.reply.is_none() {
            self.profile = width;
        }
    }

    /// The width of the link, or of the next call when there is none.
    pub fn link_width(&self) -> Profile {
        // After a link at the width of the other station, `profile` still has
        // that width. An idle station shows the selected one.
        if self.state == State::Idle && self.reply.is_none() { self.width } else { self.profile }
    }

    pub fn connected(&self) -> bool {
        matches!(self.state, State::Sending | State::Offering | State::Receiving)
    }

    /// Bytes for the other station. Only a connected station takes them.
    pub fn send(&mut self, bytes: &[u8], now: f64) -> bool {
        if !self.connected() {
            return false;
        }
        self.tx.push(bytes);
        self.wake(now);
        true
    }

    /// End the link when the queue is empty and this station has the turn.
    pub fn disconnect(&mut self, now: f64) {
        if self.connected() {
            self.want_close = true;
            self.wake(now);
        }
    }

    /// A holder of the turn that waits with no data does not wait longer.
    fn wake(&mut self, now: f64) {
        if self.state == State::Sending && !self.awaiting_ack && self.reply.is_none() {
            self.deadline = self.deadline.map(|d| d.min(now.max(self.earliest)));
        }
    }

    /// Bytes from the other station, in sequence.
    pub fn received(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.rx.delivered)
    }

    /// Bytes that the other station did not confirm yet.
    pub fn waiting(&self) -> usize {
        self.tx.waiting()
    }

    /// Level of this station's data, level of the other station's last data
    /// burst, and the smoothed SNR of the other station.
    pub fn levels(&self) -> (usize, usize, f32) {
        (self.tx.level, self.rx.last_level(), self.rx.snr_db())
    }

    /// What the receiver measured on the last data burst.
    pub fn report(&self) -> Option<&DataReport> {
        self.rx.last.as_ref()
    }

    /// Bytes that the other station confirmed.
    pub fn confirmed(&self) -> usize {
        self.tx.delivered_bytes
    }

    /// Data bursts sent, repeats among them, and data bursts with no ACK.
    pub fn counts(&self) -> (usize, usize, usize) {
        (self.tx.bursts, self.tx.repeats, self.tx.lost_acks)
    }

    /// The time at which the station sends its next burst if it hears nothing
    /// before. `None`: it only listens.
    pub fn deadline(&self) -> Option<f64> {
        self.deadline
    }

    /// The station sends now. `busy`: a burst that it cannot read yet comes
    /// in. A station that waits for an answer lets that burst end first; its
    /// own burst on top of the answer loses both.
    pub fn due(&self, now: f64, busy: bool) -> bool {
        let Some(d) = self.deadline else { return false };
        let hold = match self.state {
            _ if !busy || self.reply.is_some() => 0.0,
            State::Offering => MAX_BURST_S,
            State::Calling | State::Closing => Control::seconds(self.profile),
            State::Sending if self.awaiting_ack => self.ack_seconds(false),
            _ => 0.0,
        };
        now >= d + hold
    }

    /// How long this station waits for an answer, above its length, s.
    pub fn slack(&self) -> f64 {
        self.slack
    }

    /// An answer did not come. One lost answer is usual on a fading channel,
    /// and a longer wait then costs time: the links on the flutter channel
    /// took 10 % longer (measured). Two in sequence can be a slow station.
    fn no_answer(&mut self) {
        if self.answer_at.take().is_none() {
            return;
        }
        self.missed += 1;
        if self.missed >= 2 {
            self.slack = (self.slack + SLACK_STEP_S).min(SLACK_MAX_S);
        }
    }

    /// An answer came, and it ended at `end`.
    fn answered(&mut self, end: f64) {
        self.missed = 0;
        if let Some(at) = self.answer_at.take() {
            self.late = (end - at).clamp(0.0, SLACK_MAX_S).max(0.9 * self.late);
            self.slack = (self.late + SLACK_OVER_S).clamp(SLACK_MIN_S, SLACK_MAX_S);
        }
    }

    /// The samples of the next look are not those of the last one.
    pub fn new_samples(&mut self) {
        self.found = None;
    }

    fn control(&self, kind: Kind, level: u8) -> Vec<C32> {
        let c = Control { kind, level, to: self.peer.clone(), from: self.call.clone() };
        if self.flutter_ctrl || self.tx.flutter() || self.rx.flutter() { c.burst_flutter(self.profile) } else { c.burst(self.profile) }
    }

    /// 500 profile, on a channel that changes fast: the ACK and the turn burst
    /// have the tone form. A station listens for the two forms at all times.
    fn tone_form(&self) -> bool {
        self.profile == Profile::P500 && (self.flutter_ctrl || self.heard_flutter || self.tx.flutter() || self.rx.flutter())
    }

    fn ack_seconds(&self, fast: bool) -> f64 {
        let coherent = (ack_preamble(self.profile, fast).chip_count() + ack_chips(self.profile, fast)) as f64 / self.profile.chip_rate();
        // 500 profile: the other station selects the form of its ACK, and
        // the tone form is the longer one (1.7 s). A station that sent again
        // after the length of the coherent form sent on top of a tone ACK
        // (measured: 1 to 2 such bursts in a session on the 10 Hz channel).
        if self.profile == Profile::P500 { coherent.max(crate::tone_ack_seconds(false)) } else { coherent }
    }

    /// The burst for the present deadline, with a name for a log. `None`: the
    /// station gave up and is idle, or it has nothing to send.
    pub fn transmit(&mut self, now: f64) -> Option<(String, Vec<C32>)> {
        self.deadline = None;
        if self.reply.is_none() && matches!(self.state, State::Calling | State::Closing | State::Sending) {
            self.no_answer();
        }
        self.answer_at = None;
        let answer = self.slack;
        let (label, burst, wait) = if let Some(reply) = self.reply.take() {
            match reply {
                Reply::Ack(ack, _) if self.tone_form() => {
                    let short = self.rx.short_ack();
                    (format!("ACK MFSK{}{}", if short { " short" } else { "" }, if ack.turn { ", wants the turn" } else { "" }), ack.tone_burst(short), Wait::After(WATCHDOG_S))
                }
                Reply::Ack(ack, fast) => {
                    (format!("ACK{}{}", if fast { " fast" } else { "" }, if ack.turn { ", wants the turn" } else { "" }), ack.burst(self.profile, fast), Wait::After(WATCHDOG_S))
                }
                Reply::Accept => ("ACCEPT".to_string(), self.control(Kind::Accept, self.rx.reply().level), Wait::After(WATCHDOG_S)),
                Reply::Disconnect => {
                    self.state = State::Idle;
                    ("DISCONNECT".to_string(), self.control(Kind::Disconnect, 0), Wait::Never)
                }
            }
        } else {
            match self.state {
                State::Idle => return None,
                State::Receiving => {
                    // Nothing heard for a long time: the link is lost.
                    self.state = State::Idle;
                    return None;
                }
                State::Calling => {
                    if self.tries >= CONNECT_TRIES {
                        self.state = State::Idle;
                        return None;
                    }
                    self.tries += 1;
                    self.connect_tries += 1;
                    self.flutter_ctrl = mfsk_try(self.tries);
                    let burst = self.control(Kind::Connect, 0);
                    let wait = answer + Control::seconds(self.profile).max(burst.len() as f64 / FS);
                    (if self.flutter_ctrl { "CONNECT MFSK" } else { "CONNECT" }.to_string(), burst, Wait::After(wait))
                }
                State::Closing => self.close()?,
                State::Offering => {
                    if self.tries >= OFFER_TRIES {
                        self.state = State::Idle;
                        return None;
                    }
                    self.tries += 1;
                    self.offer()
                }
                State::Sending => {
                    if self.awaiting_ack {
                        self.awaiting_ack = false;
                        self.tx.on_ack(None, false);
                        self.tries += 1;
                        if self.tries >= SEND_TRIES {
                            self.state = State::Idle;
                            return None;
                        }
                    }
                    if self.tx.waiting() == 0 && self.want_close {
                        self.state = State::Closing;
                        self.tries = 0;
                        self.close()?
                    } else if self.tx.waiting() == 0 || (self.peer_wants_turn && self.acked >= TURN_AFTER && self.tx.at_start()) {
                        self.state = State::Offering;
                        self.tries = 1;
                        self.offer()
                    } else {
                        let burst = self.tx.burst();
                        self.awaiting_ack = true;
                        let label = format!("DATA level {}{}", self.tx.level + 1, if self.tx.repeat() > 0 { ", repeat" } else { "" });
                        let wait = answer + self.ack_seconds(self.tx.fast_ack);
                        (label, burst, if self.fresh { Wait::Fresh(wait) } else { Wait::After(wait) })
                    }
                }
            }
        };
        let end = now + burst.len() as f64 / FS + AIR_S;
        self.deadline = match wait {
            Wait::Never => None,
            Wait::After(w) => {
                // Not for a burst that only answers, and not for the turn
                // burst: the other station can keep the turn for a time.
                if w < OFFER_WAIT_S && self.state != State::Offering {
                    self.answer_at = Some(end - AIR_S + w - answer);
                }
                Some(end + w)
            }
            // The other station can send its turn burst again until it hears
            // this one.
            Wait::Fresh(w) => {
                self.answer_at = Some(end - AIR_S + w - answer);
                Some((end + w).max(now + OFFER_WAIT_S + answer - SLACK_MIN_S + self.ack_seconds(false) + 0.6))
            }
        };
        Some((label, burst))
    }

    fn close(&mut self) -> Option<(String, Vec<C32>, Wait)> {
        if self.tries >= CLOSE_TRIES {
            self.state = State::Idle;
            return None;
        }
        self.tries += 1;
        let burst = self.control(Kind::Disconnect, 0);
        let wait = self.slack + Control::seconds(self.profile).max(burst.len() as f64 / FS);
        Some(("DISCONNECT".to_string(), burst, Wait::After(wait)))
    }

    /// The turn burst: a preamble and a pilot, as the ACK. Its sequence number
    /// gives the level that this station wants for the data of the other one.
    fn offer(&mut self) -> (String, Vec<C32>, Wait) {
        let wait = Wait::After(OFFER_WAIT_S + self.slack - SLACK_MIN_S);
        if self.tone_form() {
            return ("TURN MFSK".to_string(), crate::tone_ack_burst(crate::turn_word(self.rx.reply().level), false), wait);
        }
        let fast = self.last_snr >= FAST_ACK_SNR_DB;
        let code = TURN_CODE + (u32::from(fast) << 5 | u32::from(self.rx.reply().level));
        ("TURN".to_string(), tone(&ack_preamble(self.profile, fast), code, ack_chips(self.profile, fast)), Wait::After(OFFER_WAIT_S + self.slack - SLACK_MIN_S))
    }

    /// What the radio heard, and the time at which it ended.
    /// A data burst that is still coming in, for a display only.
    pub fn peek(&self, rx: &[C32]) -> Option<crate::Live> {
        self.looker().and_then(|l| l.look(rx))
    }

    /// For a look on another thread: `None` when the station does not
    /// receive data.
    pub fn looker(&self) -> Option<crate::Looker> {
        matches!(self.state, State::Offering | State::Receiving).then(|| self.rx.looker())
    }

    pub fn hear(&mut self, rx: &[C32], end: f64) {
        self.hear_stream(rx, end, true);
    }

    /// Stream reception, after [`Seen::Preamble`]: the samples that the
    /// burst needs before the station can read it (0 = not known).
    pub fn need(&self) -> usize {
        self.rx.need
    }

    /// As [`Station::hear`], for samples that can end before the burst does.
    /// With `last` false, a burst that the station cannot read yet changes
    /// nothing: the caller gives the samples again when there are more.
    pub fn hear_stream(&mut self, rx: &[C32], end: f64, last: bool) -> Seen {
        if self.state != State::Idle || self.reply.is_some() {
            return self.hear_width(rx, end, last);
        }
        // An idle station does not know the width of the next call. The wide
        // one goes first: its tone pattern gives the length of a burst.
        let mut seen = Seen::Nothing;
        for width in [Profile::P2400, Profile::P500] {
            self.profile = width;
            match self.hear_width(rx, end, last) {
                Seen::Read => {
                    // A burst for another station starts no link: the width
                    // of the next call stays the selected one.
                    if self.state == State::Idle && self.reply.is_none() {
                        self.profile = self.width;
                    }
                    return Seen::Read;
                }
                Seen::Preamble => seen = Seen::Preamble,
                Seen::Nothing => {}
            }
            if self.rx.need > 0 {
                break;
            }
        }
        self.profile = self.width;
        seen
    }

    fn hear_width(&mut self, rx: &[C32], end: f64, last: bool) -> Seen {
        self.rx.stream = !last;
        self.rx.need = 0;
        let short_first = match self.state {
            State::Sending => self.tx.fast_ack,
            State::Offering | State::Receiving => self.rx.expects_short(),
            _ => false,
        };
        let classes: &[bool] = match self.state {
            State::Idle | State::Calling | State::Closing => &[false],
            _ if short_first => &[true, false],
            _ => &[false, true],
        };
        let mut heard = false;
        // The last look read the start of this burst: look for the start in
        // the same samples only. On the full burst the search took more time
        // than the decode, and the answer went out late on a slow processor.
        let found = self.found.take().filter(|f| !last && f.0 <= rx.len());
        // A burst with the tone pattern: MFSK data or an MFSK control burst.
        let pattern = match found {
            Some((_, false)) => Err(0),
            Some((n, true)) => hop::find(self.profile == Profile::P500, &rx[..n]),
            None => hop::find(self.profile == Profile::P500, rx),
        };
        match pattern {
            // An ACK or a turn burst in the tone form.
            Ok(f) if f.ack => {
                heard = true;
                let event = match (Ack::from_tone_word(f.word), f.word >> 13 == 1) {
                    (Some(ack), _) if self.state == State::Sending && self.awaiting_ack => Some(Event::Ack(ack)),
                    (_, true) if self.connected() && usize::from(f.word & 31) < levels(self.profile).len() => Some(Event::Turn((f.word & 31) as u8)),
                    _ => None,
                };
                if let Some(event) = event {
                    self.control_points.clear();
                    self.tx.note_tone_span(f.span_ms);
                    let s = hop_sounding(&f, 0.0);
                    self.heard = Some(Heard {
                        points: Vec::new(),
                        time: end,
                        what: if matches!(event, Event::Ack(_)) { "ACK MFSK" } else { "TURN MFSK" },
                        snr_db: s.snr_db,
                        offset_hz: s.carrier_hz,
                        span_ms: 0.0,
                        doppler_hz: 0.0,
                        taps: Vec::new(),
                        profile: (0.0, Vec::new()),
                    });
                    self.handle(event, s.snr_db, end);
                    return Seen::Read;
                }
            }
            Ok(f) => {
                heard = true;
                self.control_points.clear();
                if let Some((event, points, doppler_hz)) = self.read_hop(rx, &f) {
                    let s = hop_sounding(&f, doppler_hz);
                    self.heard = Some(Heard {
                        points,
                        time: end,
                        what: match &event {
                            Event::Control(c) => match c.kind {
                                Kind::Connect => "CONNECT MFSK",
                                Kind::Accept => "ACCEPT MFSK",
                                Kind::Disconnect => "DISCONNECT MFSK",
                            },
                            _ => "DATA",
                        },
                        snr_db: s.snr_db,
                        offset_hz: s.carrier_hz,
                        span_ms: 0.0,
                        doppler_hz,
                        taps: Vec::new(),
                        profile: (0.0, Vec::new()),
                    });
                    self.handle(event, s.snr_db, end);
                    return Seen::Read;
                }
                if !last && self.rx.need > 0 {
                    self.found = Some((found.map_or(rx.len(), |f| f.0), true));
                    return Seen::Preamble;
                }
            }
            Err(need) if need > 0 => {
                heard = true;
                if !last {
                    self.rx.need = need;
                    return Seen::Preamble;
                }
            }
            Err(_) => {}
        }
        for &short in classes {
            let pre = ack_preamble(self.profile, short);
            let Some((mf, s)) = (match found {
                Some((n, _)) => acquire_within(&pre, rx, n),
                None => acquire(&pre, rx),
            }) else {
                continue;
            };
            heard = true;
            // The short preamble is the end of the long one.
            if short && longer(&pre, &mf, &s) {
                continue;
            }
            self.control_points.clear();
            if let Some(event) = self.read(rx, short, &pre, &mf, &s) {
                // Despread symbols: one for each period of the preamble, then
                // those of the burst (Arclamp: "change the symbol diagram on DSS
                // to despead symbols"). Before, the preamble gave 3000 chips.
                let mut points = decarq_phy::probe::period_points(&pre, &mf, &s);
                points.append(&mut self.control_points);
                self.heard = Some(Heard {
                    points,
                    time: end,
                    what: match &event {
                        Event::Ack(_) => "ACK",
                        Event::Turn(_) => "TURN",
                        Event::Data { .. } => "DATA",
                        Event::Control(c) => match c.kind {
                            Kind::Connect => "CONNECT",
                            Kind::Accept => "ACCEPT",
                            Kind::Disconnect => "DISCONNECT",
                        },
                    },
                    snr_db: s.snr_db,
                    offset_hz: s.carrier_hz,
                    span_ms: s.delay_span_ms,
                    doppler_hz: s.doppler_hz,
                    taps: s.taps.iter().map(|t| (t.delay as f32 / FS as f32 * 1e3, t.power)).collect(),
                    profile: (s.profile_start as f32 / FS as f32 * 1e3, s.profile.clone()),
                });
                // The data receiver notes the Doppler spread of a data burst
                // itself. This comes after `handle`: a connect starts the
                // receiver again, and the figure must stay.
                let data = matches!(event, Event::Data { .. });
                let sounding = s.clone();
                self.handle(event, s.snr_db, end);
                if !short && !data {
                    self.rx.note_doppler(s.doppler_hz);
                }
                self.tx.note_channel(&sounding, short);
                return Seen::Read;
            }
            // The header is read and the burst is not complete. The other
            // preamble class must not look at it: the long preamble on a burst
            // with the short one gave a false Doppler spread, and a link with
            // 56 dB SNR went to the flutter levels (measured).
            if !last && self.rx.need > 0 {
                self.found = Some((found.map_or(rx.len(), |f| f.0), false));
                return Seen::Preamble;
            }
        }
        if !last {
            return if heard { Seen::Preamble } else { Seen::Nothing };
        }
        // A burst that this station cannot read: it answers with its ACK, so
        // the sender does not wait for nothing.
        if heard && self.state == State::Receiving {
            self.rx.note_miss();
            self.earliest = end + SWITCH_S;
            self.answer(false);
        }
        if heard { Seen::Preamble } else { Seen::Nothing }
    }

    /// A burst with the tone pattern. Gives the event, points for a display
    /// and the Doppler spread from the tones.
    fn read_hop(&mut self, rx: &[C32], f: &hop::Found) -> Option<(Event, Vec<C32>, f32)> {
        if f.word >> 11 & 1 == 0 {
            if !matches!(self.state, State::Offering | State::Receiving) {
                return None;
            }
            return match self.rx.try_flutter(rx, f) {
                Tried::Data { fast } => Some((Event::Data { fast }, Vec::new(), self.rx.fade_hz())),
                _ => None,
            };
        }
        let kinds: &[Kind] = match self.state {
            State::Idle | State::Receiving => &[Kind::Connect, Kind::Disconnect],
            State::Calling => &[Kind::Accept],
            _ => &[Kind::Disconnect],
        };
        match Control::read_flutter(self.profile, f, rx) {
            Ok((control, points)) if kinds.contains(&control.kind) => {
                self.heard_flutter = true;
                Some((Event::Control(control), points, 0.0))
            }
            Ok(_) => None,
            Err(need) => {
                if need > 0 && self.rx.stream {
                    self.rx.need = need;
                }
                None
            }
        }
    }

    fn read(&mut self, rx: &[C32], short: bool, pre: &Preamble, mf: &[C32], s: &Sounding) -> Option<Event> {
        // The bursts with a pilot only: the ACK and the turn burst.
        let mut tones = Vec::new();
        if self.state == State::Sending && self.awaiting_ack && short == self.tx.fast_ack {
            tones = Ack::codes(self.profile, short);
        }
        if self.connected() {
            let base = TURN_CODE + (u32::from(short) << 5);
            tones.extend(base..base + levels(self.profile).len() as u32);
        }
        if !tones.is_empty()
            && let Some(code) = crate::ack_code(pre, mf, s, &tones, short, self.tx.flutter() || self.rx.flutter())
        {
            self.control_points = decarq_phy::dsss::pilot_points(pre, mf, s, code, ack_chips(self.profile, short), if self.profile == Profile::P500 { ACK_BLOCK / 4 } else { ACK_BLOCK }).unwrap_or_default();
            return Some(if code >= TURN_CODE { Event::Turn((code & 31) as u8) } else { Event::Ack(Ack::from_code(code)) });
        }
        // Control frames have the long preamble.
        let kinds: &[Kind] = match self.state {
            State::Idle | State::Receiving => &[Kind::Connect, Kind::Disconnect],
            State::Calling => &[Kind::Accept],
            _ => &[Kind::Disconnect],
        };
        let control = if short { Vec::new() } else { Control::codes(self.profile, kinds) };
        let code = if matches!(self.state, State::Offering | State::Receiving) {
            match self.rx.try_data(rx, short, pre, mf, s, &control) {
                Tried::Data { fast } => return Some(Event::Data { fast }),
                Tried::Other(code) => Some(code),
                Tried::Wait => return None,
                Tried::No => None,
            }
        } else if short {
            None
        } else {
            identify(pre, mf, s, &control, name_chips(self.profile)).filter(|x| x.1 >= 1.25).map(|x| x.0)
        };
        if let Some(code) = code {
            let (control, points) = Control::read(self.profile, code, mf, s)?;
            self.control_points = points;
            self.heard_flutter = false;
            return Some(Event::Control(control));
        }
        None
    }

    fn answer(&mut self, fast: bool) {
        let mut ack = self.rx.reply();
        ack.turn = self.tx.waiting() > 0 || self.want_close;
        self.reply = Some(Reply::Ack(ack, fast));
        self.deadline = Some(self.earliest);
    }

    fn handle(&mut self, event: Event, snr: f32, end: f64) {
        self.last_snr = snr;
        self.earliest = end + SWITCH_S;
        if matches!((self.state, &event), (State::Sending, Event::Ack(_)) | (State::Calling | State::Closing, Event::Control(_))) {
            self.answered(end);
        }
        match (self.state, event) {
            (State::Sending, Event::Ack(ack)) => {
                self.awaiting_ack = false;
                self.fresh = false;
                self.tries = 0;
                self.peer_wants_turn = ack.turn;
                if self.tx.on_ack(Some((ack, snr)), false) {
                    // A long burst counts as two or three: the turn comes
                    // after the same time on the air as before.
                    self.acked += self.tx.units;
                }
                self.rx.note_snr(snr);
                self.deadline = Some(self.earliest);
            }
            // The other station offered the turn again: it did not hear this
            // station. Send again now.
            (State::Sending, Event::Turn(_)) => self.deadline = Some(self.earliest),
            (State::Offering | State::Receiving, Event::Turn(level)) => {
                self.state = State::Sending;
                self.fresh = true;
                self.awaiting_ack = false;
                self.tries = 0;
                self.acked = 0;
                self.peer_wants_turn = false;
                self.turns += 1;
                self.rx.note_snr(snr);
                self.tx.set_level(usize::from(level));
                self.tx.fast_ack = snr >= FAST_ACK_SNR_DB;
                let idle = self.tx.waiting() == 0 && !self.want_close;
                self.deadline = Some(self.earliest + if idle { IDLE_WAIT_S } else { 0.0 });
            }
            (State::Offering | State::Receiving, Event::Data { fast }) => {
                self.state = State::Receiving;
                self.tries = 0;
                self.answer(fast);
            }
            (State::Idle, Event::Control(c)) if c.kind == Kind::Connect && c.to == self.call => {
                self.reset(&c.from);
                self.state = State::Receiving;
                self.rx.note_snr(snr);
                // A connect with the MFSK body: the link starts at MFSK.
                self.flutter_ctrl = self.heard_flutter;
                if self.heard_flutter {
                    self.rx.force_flutter();
                }
                self.reply = Some(Reply::Accept);
                self.deadline = Some(self.earliest);
            }
            // The calling station did not hear the accept burst.
            (State::Receiving, Event::Control(c)) if c.kind == Kind::Connect && c.to == self.call && c.from == self.peer => {
                if self.heard_flutter {
                    self.flutter_ctrl = true;
                    self.rx.force_flutter();
                }
                self.reply = Some(Reply::Accept);
                self.deadline = Some(self.earliest);
            }
            (State::Calling, Event::Control(c)) if c.kind == Kind::Accept && c.to == self.call && c.from == self.peer => {
                self.state = State::Sending;
                self.tries = 0;
                self.rx.note_snr(snr);
                self.flutter_ctrl = self.heard_flutter;
                if self.heard_flutter {
                    self.rx.force_flutter();
                }
                self.tx.set_level(usize::from(c.level));
                self.tx.fast_ack = snr >= FAST_ACK_SNR_DB;
                self.deadline = Some(self.earliest);
            }
            (State::Closing, Event::Control(c)) if c.kind == Kind::Disconnect && c.to == self.call && c.from == self.peer => {
                self.state = State::Idle;
                self.deadline = None;
            }
            (_, Event::Control(c)) if c.kind == Kind::Disconnect && c.to == self.call && c.from == self.peer => {
                self.reply = Some(Reply::Disconnect);
                self.deadline = Some(self.earliest);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LEVELS;
    use decarq_chan::pass;

    #[test]
    fn a_callsign_goes_into_six_bytes_and_back() {
        for call in ["AB1CDE", "XY9ZZZ/P", "A1A", "ZZ9ZZZ/MM", "9A/AB1CD"] {
            assert_eq!(unpack_call(&pack_call(call).unwrap()).as_deref(), Some(call));
        }
        assert_eq!(unpack_call(&pack_call("ab1cde ").unwrap()).as_deref(), Some("AB1CDE"));
        assert!(pack_call("TOOLONG/CALL").is_none());
        assert!(pack_call("AB-1").is_none());
        assert!(pack_call("").is_none());
        assert!(unpack_call(&[255; 6]).is_none());
    }

    #[test]
    fn a_control_burst_carries_the_callsigns_at_minus_12_db() {
        let model = decarq_chan::model("awgn").unwrap();
        let c = Control { kind: Kind::Accept, level: 9, to: "AB1CDE".into(), from: "XY9ZZZ/P".into() };
        for (profile, seed) in [Profile::P2400, Profile::P500].into_iter().flat_map(|p| (0..5).map(move |s| (p, s))) {
            let rx = pass(&c.burst(profile), &model, -12.0, 30.0, 60 + seed);
            assert_eq!(Control::receive(profile, &rx, &[Kind::Accept, Kind::Disconnect]).map(|x| x.0), Some(c.clone()));
        }
    }

    /// An idle station with the 500 Hz width hears a 2400 Hz call for another
    /// station. Its next call must stay at 500 Hz.
    #[test]
    fn a_call_for_another_station_does_not_change_the_width() {
        let mut st = Station::new(Profile::P500, "AB1CDE").unwrap();
        let mut rx = vec![C32::new(0.0, 0.0); 2400];
        rx.extend(Control { kind: Kind::Connect, level: 0, to: "XY9ZZZ".into(), from: "KL7MNO".into() }.burst(Profile::P2400));
        rx.extend(vec![C32::new(0.0, 0.0); 2400]);
        assert!(matches!(st.hear_stream(&rx, 1.0, true), Seen::Read));
        assert_eq!(st.state, State::Idle);
        assert_eq!(st.link_width(), Profile::P500);
    }

    #[test]
    fn no_data_burst_is_longer_than_the_wait_of_a_turn_offer() {
        use decarq_phy::fast::Guard;
        // The 500 profile uses the long guard only.
        let narrow = (0..levels(Profile::P500).len()).map(|l| (Profile::P500, l, Guard::Long));
        let wide = (0..LEVELS.len()).flat_map(|l| Guard::ALL.map(|g| (Profile::P2400, l, g)));
        for (profile, level, guard) in wide.chain(narrow) {
            let mut tx = Sender::new(profile, level);
            tx.fixed_guard = Some(guard);
            tx.push(&[7; 8192]);
            let secs = tx.burst().len() as f64 / FS;
            assert!(secs + AIR_S < MAX_BURST_S, "{} Hz level {} with {guard:?} is {secs:.2} s", profile.name(), level + 1);
        }
    }

    /// The long bursts stay below `MAX_LONG_S`.
    #[test]
    fn the_long_bursts_have_their_lengths() {
        for profile in [Profile::P2400, Profile::P500] {
            for level in 0..levels(profile).len() {
                let most = crate::long_factor_guard(profile, level, decarq_phy::fast::Guard::Medium);
                let l = &levels(profile)[level];
                let full = l.frames * l.frame.payload_bytes();
                let mut tx = Sender::new(profile, level);
                tx.push(&vec![7; 40 * full]);
                let mut secs = Vec::new();
                for _ in 0..6 {
                    secs.push(tx.burst().len() as f64 / FS);
                    let ack = Ack { expect: (secs.len() & 3) as u8, level: level as u8, got_level: level as u8, turn: false };
                    assert!(tx.on_ack(Some((ack, 20.0)), true));
                }
                if level >= crate::FIRST_MFSK || most > 1 {
                    println!("{} Hz level {}: {:.2} to {:.2} s (x{most})", profile.name(), level + 1, secs[0], secs[5]);
                }
                assert!(secs[5] > (most as f64 - 0.5) * (secs[0] - 1.4), "{} Hz level {}", profile.name(), level + 1);
                assert!(secs[5] + AIR_S < MAX_LONG_S, "{} Hz level {} is {:.2} s", profile.name(), level + 1, secs[5]);
            }
        }
    }
}
