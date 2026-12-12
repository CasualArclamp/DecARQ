//! The ARQ link (DESIGN.md section 6), on the DSSS and the OFDM levels.
//!
//! One cycle is one data burst and one ACK burst. A data burst holds some frames
//! of one type. A scrambling sequence tells the receiver the level, the sequence
//! number and the repeat number. A DSSS burst has it on its pilot, so it has no
//! header. An OFDM burst has a short pilot-only header after the preamble.
//!
//! The fixed parts of a cycle get shorter when the SNR permits it: the upper
//! levels use a short preamble, and the sender asks for a fast ACK when the last
//! ACK came in strong.
//!
//! A repeat sends the next code bits of the same frames. The receiver adds the
//! soft bits of all bursts of a sequence number and decodes again.

pub mod sim;
pub mod station;
pub mod stream;

use decarq_core::{C32, Profile, Rng};
use decarq_fec::frame::{Frame, FrameType};
use decarq_phy::dsss::{Dsss, detect, identify, tone};
use decarq_phy::fast::{self, Qam};
use decarq_phy::probe::{Preamble, Sounding, acquire, longer};

#[derive(Clone, Copy, Debug)]
pub enum Wave {
    Dsss { sf: usize, qpsk: bool },
    /// Clipped OFDM (`decarq_phy::fast`), with the clip level in dB.
    Ofdm { qam: Qam, clip_db: f32 },
}

/// One step of the ladder.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub wave: Wave,
    pub frame: FrameType,
    /// Frames in a burst.
    pub frames: usize,
    /// Code bits of one frame in one burst.
    pub bits: usize,
    /// SNR in 2400 Hz at which the rate control selects the level (draft, set
    /// from `decarq arq --level N` and `decarq fast` runs on white noise).
    pub snr_db: f32,
}

const fn dsss(sf: usize, qpsk: bool, frame: FrameType, frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Dsss { sf, qpsk }, frame, frames, bits, snr_db }
}

const fn ofdm(qam: Qam, clip_db: f32, frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Ofdm { qam, clip_db }, frame: FrameType::ExtraLong, frames, bits, snr_db }
}

/// The levels of the 2400 profile (draft): six DSSS levels, then nine OFDM
/// levels with the clip levels of DESIGN.md section 4.
pub const LEVELS: [Level; 15] = [
    // The lowest level has no level below it. Its figure is where it works
    // with less than 5 % repeats (measured on AWGN, `decarq arq --level 1`).
    dsss(12, false, FrameType::Tiny, 2, 256, -14.0),
    dsss(6, false, FrameType::Short, 1, 1024, -11.5),
    dsss(6, false, FrameType::Short, 2, 512, -8.5),
    dsss(2, false, FrameType::Long, 1, 4096, -8.0),
    dsss(2, false, FrameType::Long, 2, 2048, -5.0),
    dsss(2, true, FrameType::ExtraLong, 1, 8192, -2.0),
    ofdm(Qam::Qpsk, 2.0, 2, 8192, 3.0),
    ofdm(Qam::Psk8, 4.0, 3, 8192, 6.0),
    ofdm(Qam::Qam16, 2.0, 4, 8192, 9.0),
    ofdm(Qam::Qam32, 4.0, 5, 8192, 11.0),
    ofdm(Qam::Qam64, 4.0, 6, 8192, 13.0),
    ofdm(Qam::Qam64, 5.0, 8, 6144, 16.5),
    ofdm(Qam::Qam64, 6.0, 10, 5120, 19.5),
    ofdm(Qam::Qam256, 7.0, 12, 6144, 21.5),
    ofdm(Qam::Qam256, 8.0, 14, 5120, 25.0),
];

/// The first OFDM level.
const FIRST_OFDM: usize = 6;

/// Chips of the pilot-only header of an OFDM burst (0.26 s).
const HEADER_CHIPS: usize = 512;

/// Probability that one header sequence number passes with no header there.
/// The list has more than 1000 numbers. With 1e-4, about one DSSS burst in ten
/// gave a false OFDM header and was lost (measured: 213 bit/s at -4 dB on
/// AWGN, 259 bit/s with a list of 224 numbers).
const HEADER_P_FALSE: f64 = 1e-8;

/// The first level with the short preamble (draft).
const FIRST_SHORT: usize = 3;

/// First scrambling sequence of the ACK bursts: 2048 for each class.
const ACK_CODE: u32 = 4096;

/// The sender asks for the fast ACK when the last ACK came in at this SNR or
/// more (draft).
const FAST_ACK_SNR_DB: f32 = 0.0;

/// Frames in a burst of a size class. Class 0 is a full burst. A burst of the
/// classes 1 to 3 is not full: its first two bytes are the byte count. On an
/// OFDM level it then has one frame, half of the frames or all frames. A DSSS
/// burst always has all frames: the receiver finds its sequence number in a
/// fixed count of chips.
fn frames_of(l: &Level, class: u8) -> usize {
    match (l.wave, class) {
        (Wave::Ofdm { .. }, 1) => 1,
        (Wave::Ofdm { .. }, 2) => l.frames.div_ceil(2),
        _ => l.frames,
    }
}

impl Level {
    /// Code bits of one frame in one burst.
    pub fn frame_bits(&self) -> usize {
        self.bits
    }

    pub fn burst_bits(&self) -> usize {
        self.frames * self.bits
    }

    pub fn fast_wave(&self) -> Option<fast::Wave> {
        match self.wave {
            Wave::Ofdm { qam, clip_db } => Some(fast::Wave::new(fast::Kind::Ofdm, qam, Some(clip_db))),
            Wave::Dsss { .. } => None,
        }
    }

    /// Payload bits each second while the data part of a burst is on the air
    /// (no preamble, no header, no ACK).
    pub fn net_rate(&self, profile: Profile) -> f64 {
        let seconds = match self.wave {
            Wave::Dsss { sf, qpsk } => (self.burst_bits() * sf) as f64 / (profile.chip_rate() * if qpsk { 2.0 } else { 1.0 }),
            Wave::Ofdm { .. } => self.fast_wave().unwrap().ofdm_len(self.burst_bits()) as f64 / decarq_core::FS,
        };
        (self.frames * self.frame.payload_bytes() * 8) as f64 / seconds
    }
}

fn preamble(profile: Profile, level: usize) -> Preamble {
    if level >= FIRST_SHORT { Preamble::short(profile) } else { Preamble::connect(profile) }
}

fn modem(profile: Profile, level: usize, code: u32) -> Dsss {
    let (sf, qpsk) = match LEVELS[level].wave {
        Wave::Dsss { sf, qpsk } => (sf, qpsk),
        Wave::Ofdm { .. } => (1, false),
    };
    Dsss { pre: preamble(profile, level), sf, qpsk, code }
}

/// Scrambling sequence number of a data burst: 2 bits size class, 1 bit for the
/// ACK that the sender asks for, 4 bits level, 2 bits sequence number, 2 bits
/// repeat number.
fn code_of(class: u8, fast_ack: bool, level: usize, seq: u8, rv: u8) -> u32 {
    u32::from(class & 3) << 9 | u32::from(fast_ack) << 8 | (level as u32) << 4 | u32::from(seq & 3) << 2 | u32::from(rv & 3)
}

/// A fixed shuffle of the code bits of a burst, so a fade hits all frames and
/// all parts of a frame alike.
fn shuffle(n: usize) -> Vec<usize> {
    let mut rng = Rng::new(0x5AFF_1E00 + n as u64);
    let mut p: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        p.swap(i, (rng.next_u64() >> 20) as usize % (i + 1));
    }
    p
}

/// A fixed random bit for each bit of a burst. The sender adds it to the code
/// bits. Without it, bytes of one value give long runs of one code bit: an
/// OFDM burst then has a high crest factor, and the clip destroys it.
fn whiten(n: usize) -> Vec<u8> {
    let mut rng = Rng::new(0x57A7_1C00);
    (0..n).map(|_| rng.bit()).collect()
}

/// Positions in the whole code of a frame that repeat number `rv` sends: the
/// next `count` bits round a ring of `total` bits.
fn ring(rv: u8, count: usize, total: usize) -> impl Iterator<Item = usize> {
    let start = usize::from(rv & 3) * count;
    (0..count).map(move |i| (start + i) % total)
}

/// What the ACK burst carries: 11 bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ack {
    /// Sequence number that the receiver waits for.
    pub expect: u8,
    /// Level that the receiver wants for the next new data.
    pub level: u8,
    /// Level of the burst that the receiver gave out last. The sender can have
    /// framed one sequence number at two levels; this tells which one got
    /// through, and thus how many bytes.
    pub got_level: u8,
    /// The receiver has data and wants the turn.
    pub turn: bool,
}

/// Chips of the pilot in the robust ACK (1.0 s) and in the fast ACK (0.26 s).
/// Measured on the fading channels: 4096 chips for the robust ACK gave less
/// throughput than 2048 (DESIGN.md section 6).
fn ack_chips(fast: bool) -> usize {
    if fast { 512 } else { 2048 }
}

/// Probability that noise gives an ACK (draft).
const ACK_P_FALSE: f64 = 1e-9;

fn ack_preamble(profile: Profile, fast: bool) -> Preamble {
    if fast { Preamble::short(profile) } else { Preamble::connect(profile) }
}

/// The ACK has no coded frame. It is a preamble and a pilot at full power, and
/// the number of the scrambling sequence is the message: one of 2048 for each
/// class. A fade or a fast channel hurts it less than a frame, because the
/// receiver adds block powers and needs no channel estimate.
impl Ack {
    fn code(&self, fast: bool) -> u32 {
        ACK_CODE
            + (u32::from(fast) << 11 | u32::from(self.turn) << 10 | u32::from(self.expect & 3) << 8 | u32::from(self.got_level & 15) << 4 | u32::from(self.level & 15))
    }

    /// All sequence numbers of one ACK class.
    pub fn codes(fast: bool) -> Vec<u32> {
        let base = ACK_CODE + (u32::from(fast) << 11);
        (base..base + 2048).collect()
    }

    pub fn from_code(code: u32) -> Ack {
        Ack { turn: code >> 10 & 1 != 0, expect: (code >> 8 & 3) as u8, got_level: (code >> 4 & 15) as u8, level: (code & 15) as u8 }
    }

    pub fn burst(&self, profile: Profile, fast: bool) -> Vec<C32> {
        tone(&ack_preamble(profile, fast), self.code(fast), ack_chips(fast))
    }

    /// The ACK and the SNR at which it came in. `found` tells if the preamble
    /// was there.
    pub fn receive(profile: Profile, rx: &[C32], fast: bool, found: &mut bool) -> Option<(Ack, f32)> {
        let pre = ack_preamble(profile, fast);
        let (mf, s) = acquire(&pre, rx)?;
        *found = true;
        let code = detect(&pre, &mf, &s, &Ack::codes(fast), ack_chips(fast), ACK_P_FALSE)?;
        Some((Ack::from_code(code), s.snr_db))
    }
}

/// Byte `i` of the test stream of a seed.
pub fn stream_byte(seed: u64, i: usize) -> u8 {
    let mut x = (seed ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_add(0x1234_5678_9ABC_DEF1);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    (x >> 40) as u8
}

/// The sending side: a queue of bytes, and a count of what the other side
/// confirmed.
pub struct Sender {
    profile: Profile,
    pub level: usize,
    /// The operator's limit: the sender uses no level above this one.
    pub max_level: usize,
    seq: u8,
    rv: u8,
    misses: u32,
    /// The ACK class that the next burst asks for.
    pub fast_ack: bool,
    /// Bytes that the other side did not confirm yet, oldest first.
    queue: Vec<u8>,
    /// For the present sequence number, at each level where the sender framed
    /// it: the bytes of the queue in the burst, and if the burst has a count.
    framed: [Option<(usize, u8)>; LEVELS.len()],
    class: u8,
    /// A burst of the present sequence number went out.
    sent: bool,
    /// The whole code of each frame of the present sequence number.
    codes: Vec<Vec<u8>>,
    /// Bytes that the receiver confirmed.
    pub delivered_bytes: usize,
    pub bursts: usize,
    pub repeats: usize,
    pub lost_acks: usize,
}

impl Sender {
    pub fn new(profile: Profile, level: usize) -> Sender {
        Sender {
            profile,
            level,
            max_level: LEVELS.len() - 1,
            seq: 0,
            rv: 0,
            misses: 0,
            fast_ack: false,
            queue: Vec::new(),
            framed: [None; LEVELS.len()],
            class: 0,
            sent: false,
            codes: Vec::new(),
            delivered_bytes: 0,
            bursts: 0,
            repeats: 0,
            lost_acks: 0,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.queue.extend_from_slice(bytes);
    }

    /// Bytes that the other side did not confirm yet.
    pub fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// No burst of the present sequence number went out yet.
    pub fn at_start(&self) -> bool {
        !self.sent
    }

    /// The level for the next new data. No effect on data in flight.
    pub fn set_level(&mut self, level: usize) {
        if !self.sent {
            self.level = level.min(self.max_level);
        }
    }

    pub fn repeat(&self) -> u8 {
        self.rv
    }

    /// Frames at the present level, from the front of the queue. A burst that
    /// the queue cannot fill starts with a 16-bit byte count, and it is as short
    /// as its size class permits. The sender frames a sequence number the same
    /// way each time at one level: the receiver adds the soft bits of all bursts
    /// of one level.
    fn load(&mut self) {
        let l = &LEVELS[self.level];
        let size = l.frame.payload_bytes();
        let waiting = self.queue.len();
        let (count, class) = *self.framed[self.level].get_or_insert_with(|| {
            if waiting >= l.frames * size {
                return (l.frames * size, 0);
            }
            let class = (1..=3).find(|&c| waiting + 2 <= frames_of(l, c) * size).unwrap_or(3);
            (waiting.min(frames_of(l, class) * size - 2), class)
        });
        let room = frames_of(l, class) * size;
        let mut bytes = Vec::with_capacity(room);
        if class != 0 {
            bytes.extend_from_slice(&(count as u16).to_le_bytes());
        }
        bytes.extend_from_slice(&self.queue[..count]);
        bytes.resize(room, 0);
        let frame = Frame::new(l.frame, l.frame_bits());
        self.codes = bytes.chunks(size).map(|c| frame.encode(c)).collect();
        self.class = class;
        self.rv = 0;
    }

    /// The next data burst. The queue must hold data.
    pub fn burst(&mut self) -> Vec<C32> {
        if !self.sent {
            self.framed = [None; LEVELS.len()];
            self.load();
            self.sent = true;
        }
        let l = &LEVELS[self.level];
        let mut bits = Vec::with_capacity(self.codes.len() * l.frame_bits());
        for code in &self.codes {
            bits.extend(ring(self.rv, l.frame_bits(), code.len()).map(|i| code[i]));
        }
        let order = shuffle(bits.len());
        let mixed: Vec<u8> = order.iter().zip(whiten(bits.len())).map(|(&i, w)| bits[i] ^ w).collect();
        self.bursts += 1;
        if self.rv > 0 {
            self.repeats += 1;
        }
        let code = code_of(self.class, self.fast_ack, self.level, self.seq, self.rv);
        match l.fast_wave() {
            None => modem(self.profile, self.level, code).modulate(&mixed),
            Some(wave) => {
                // Preamble and header, then the OFDM symbols at the same mean power.
                let mut tx = tone(&preamble(self.profile, self.level), code, HEADER_CHIPS);
                let scale = 1.0 / (self.profile.sps() as f32).sqrt();
                tx.extend(wave.modulate(&mixed).iter().map(|v| v * scale));
                tx
            }
        }
    }

    /// The answer to the last burst with the SNR at which it came in, or `None`
    /// when no ACK came. Gives true when the ACK confirmed the burst.
    pub fn on_ack(&mut self, ack: Option<(Ack, f32)>, fixed_level: bool) -> bool {
        // A strong ACK: ask for the fast one. No ACK: back to the robust one.
        self.fast_ack = ack.is_some_and(|(_, snr)| snr >= FAST_ACK_SNR_DB);
        match ack.map(|a| a.0) {
            Some(a) if self.sent && a.expect == (self.seq + 1) & 3 => {
                // The bytes of the burst at the level that got through.
                let count = self.framed[usize::from(a.got_level).min(LEVELS.len() - 1)].map_or(0, |x| x.0);
                self.queue.drain(..count);
                self.delivered_bytes += count;
                self.seq = a.expect;
                self.misses = 0;
                self.sent = false;
                self.rv = 0;
                self.codes.clear();
                if !fixed_level {
                    self.level = usize::from(a.level).min(self.max_level);
                }
                true
            }
            Some(a) => {
                // Not through yet: the next code bits. After four bursts of one
                // sequence number, start it again at the level the receiver wants.
                self.misses = 0;
                self.rv += 1;
                if self.rv >= 4 && !fixed_level && usize::from(a.level).min(self.max_level) != self.level {
                    self.level = usize::from(a.level).min(self.max_level);
                    self.load();
                }
                false
            }
            None => {
                self.lost_acks += 1;
                self.misses += 1;
                self.rv += 1;
                // Three cycles with no answer: one level down, from the start.
                if self.misses >= 3 && !fixed_level && self.level > 0 {
                    self.level -= 1;
                    self.misses = 0;
                    self.load();
                }
                false
            }
        }
    }
}

/// The soft bits of the OFDM part of a burst. The sounding of the preamble gives
/// the timing (the first path), the offset and the delay span. Also gives the
/// SNR from the pilots.
fn ofdm_part(wave: &fast::Wave, rx: &[C32], pre: &Preamble, s: &Sounding, nbits: usize) -> Option<(Vec<f32>, f32, Vec<C32>)> {
    let sps = pre.profile.sps();
    // Sample 0 of the burst is `SPAN` chips before the peak of chip 0.
    // The first path: the first tap within 10 dB of the strongest one. A weak
    // tap can be a product of the short preamble.
    let top = s.taps.iter().map(|t| t.power).fold(0.0, f32::max);
    let strong = || s.taps.iter().filter(|t| t.power >= 0.1 * top).map(|t| t.delay);
    let early = strong().min().unwrap_or(0).min(0) - 2;
    // The delay span of the same taps, with a margin, inside the 4 ms guard.
    let span_ms = ((strong().max().unwrap_or(0) - strong().min().unwrap_or(0)) as f32 / decarq_core::FS as f32 * 1e3 + 0.5).min(3.5);
    let head = (pre.chip_count() + HEADER_CHIPS) * sps + 2 * decarq_phy::pulse::SPAN * sps;
    let start = s.origin as isize - (decarq_phy::pulse::SPAN * sps) as isize + early + head as isize;
    let len = wave.ofdm_len(nbits);
    if start < 0 || start as usize + len > rx.len() {
        return None;
    }
    let start = start as usize;
    let step = -std::f64::consts::TAU * f64::from(s.carrier_hz) / decarq_core::FS;
    let part: Vec<C32> = rx[start..start + len]
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let ph = step * i as f64;
            v * C32::new(ph.cos() as f32, ph.sin() as f32)
        })
        .collect();
    Some(wave.ofdm_receive(&part, nbits, span_ms))
}

/// What the receiver measured on the last data burst, for a display.
#[derive(Clone, Debug, Default)]
pub struct DataReport {
    pub level: usize,
    pub repeat: u8,
    pub frames: usize,
    /// Frames with a right CRC after this burst.
    pub frames_ok: usize,
    /// Code bits of this burst in the frames that decoded, and how many of
    /// them were wrong before the decoder.
    pub bits: usize,
    pub bit_errors: usize,
    /// Bursts of this sequence number that the receiver added together.
    pub bursts_added: u8,
    /// Received symbols after the equaliser, at unit mean power: OFDM data
    /// cells, or the despread symbols of a DSSS burst. Not raw samples.
    pub points: Vec<C32>,
    /// SNR from the OFDM pilots.
    pub pilot_snr_db: Option<f32>,
}

/// What `Receiver::try_data` found.
pub enum Tried {
    /// A data burst; `fast` is the ACK class that its sender asks for.
    Data { fast: bool },
    /// One of the extra sequence numbers.
    Other(u32),
    /// A data burst that is not all in the samples yet (stream reception).
    Wait,
    No,
}

/// The receiving side.
pub struct Receiver {
    profile: Profile,
    expect: u8,
    /// Level and size class of the soft bits in `soft`.
    /// The operator's limit: the receiver asks for no level above this one.
    pub max_level: usize,
    held_level: usize,
    /// Soft bits of the whole code of each frame of the sequence number that the
    /// receiver waits for, and the highest repeat number seen.
    soft: Vec<Vec<f32>>,
    top_rv: u8,
    done: Vec<Option<Vec<u8>>>,
    /// Smoothed SNR, and the margin that the frame results move.
    snr_db: f32,
    margin_db: f32,
    got_level: u8,
    /// Level of the last burst that the receiver identified.
    last_level: usize,
    pub delivered: Vec<u8>,
    pub not_identified: usize,
    pub last: Option<DataReport>,
    bursts_added: u8,
    /// Stream reception: the samples can end before the burst does.
    pub stream: bool,
    cut_short: bool,
    /// Stream reception: samples that the burst in the buffer needs before
    /// the receiver can read it (0 = not known). The header gives the length.
    pub need: usize,
}

impl Receiver {
    pub fn new(profile: Profile) -> Receiver {
        Receiver {
            profile,
            expect: 0,
            max_level: LEVELS.len() - 1,
            held_level: usize::MAX,
            soft: Vec::new(),
            top_rv: 0,
            done: Vec::new(),
            snr_db: f32::NAN,
            // Measured in sessions on fading channels: a start margin of 3, 5 or
            // 7 dB gives fewer repeats but longer sessions (DESIGN.md section 6).
            margin_db: 1.0,
            got_level: 0,
            last_level: 0,
            delivered: Vec::new(),
            not_identified: 0,
            last: None,
            bursts_added: 0,
            stream: false,
            cut_short: false,
            need: 0,
        }
    }

    /// The level for the next new data: the highest one that the SNR permits.
    fn want_level(&self) -> u8 {
        let snr = self.snr_db - self.margin_db;
        let by_snr = LEVELS.iter().rposition(|l| l.snr_db <= snr).unwrap_or(0);
        // Among the OFDM levels, go up one level at a time: the SNR figure of a
        // burst with a hard clip does not reach far up.
        let last = self.last_level;
        (if last + 1 >= FIRST_OFDM { by_snr.min(last + 1) } else { by_snr }).min(self.max_level) as u8
    }

    /// The burst that it waits for has the short preamble.
    pub fn expects_short(&self) -> bool {
        usize::from(self.want_level()) >= FIRST_SHORT && !self.snr_db.is_nan()
    }

    /// The ACK for the present state.
    pub fn reply(&self) -> Ack {
        let level = if self.snr_db.is_nan() { 0 } else { self.want_level() };
        Ack { expect: self.expect, level, got_level: self.got_level, turn: false }
    }

    /// The smoothed SNR of the other station, and the level of its last burst.
    pub fn snr_db(&self) -> f32 {
        self.snr_db
    }

    pub fn last_level(&self) -> usize {
        self.last_level
    }

    /// The SNR of a burst from the other station.
    pub fn note_snr(&mut self, snr_db: f32) {
        self.snr_db = if self.snr_db.is_nan() { snr_db } else { 0.7 * self.snr_db + 0.3 * snr_db };
    }

    /// Handle what the receiver heard in the data slot. Gives the ACK to send and
    /// its class (true = fast), or `None` when it found no burst.
    pub fn on_burst(&mut self, rx: &[C32]) -> Option<(Ack, bool)> {
        // The receiver does not know which preamble the burst has. It tries the
        // one of the level that it asked for first. A burst counts as found with
        // the wrong preamble too; the scrambling sequence then does not show.
        let want_short = self.expects_short();
        let mut heard = false;
        for short in [want_short, !want_short] {
            let pre = ack_preamble(self.profile, short);
            let Some((mf, s)) = acquire(&pre, rx) else { continue };
            heard = true;
            // The short preamble is the end of the long one.
            if short && longer(&pre, &mf, &s) {
                continue;
            }
            if let Tried::Data { fast } = self.try_data(rx, short, &pre, &mf, &s, &[]) {
                return Some((self.reply(), fast));
            }
        }
        if !heard {
            return None;
        }
        self.not_identified += 1;
        Some((self.reply(), false))
    }

    /// Looks for a data burst after a preamble of one class, and takes it in.
    /// `extra` holds other sequence numbers that a DSSS burst can have here.
    pub fn try_data(&mut self, rx: &[C32], short: bool, pre: &Preamble, mf: &[C32], s: &Sounding, extra: &[u32]) -> Tried {
        let levels = if short { FIRST_SHORT..LEVELS.len() } else { 0..FIRST_SHORT };
        let codes_of = |ofdm: bool| -> Vec<u32> {
            let set = levels.clone().filter(|&l| matches!(LEVELS[l].wave, Wave::Ofdm { .. }) == ofdm);
            (0u32..8).flat_map(|f| set.clone().flat_map(move |l| (0..16).map(move |x| f << 8 | (l as u32) << 4 | x))).collect()
        };
        // An OFDM burst has a pilot-only header. A DSSS burst has its pilot
        // under the data, through the burst.
        let header = codes_of(true);
        let mut code = if header.is_empty() { None } else { detect(pre, mf, s, &header, HEADER_CHIPS, HEADER_P_FALSE) };
        if code.is_none() {
            let mut list = codes_of(false);
            list.extend_from_slice(extra);
            code = identify(pre, mf, s, &list, 6000).filter(|x| x.1 >= 1.25).map(|x| x.0);
        }
        let Some(code) = code else { return Tried::No };
        if extra.contains(&code) {
            return Tried::Other(code);
        }
        // An OFDM burst gives a better SNR figure than its short preamble.
        self.cut_short = false;
        self.need = 0;
        let snr = self.take(rx, pre, mf, s, code);
        if self.cut_short && self.stream {
            return Tried::Wait;
        }
        let snr = snr.unwrap_or(s.snr_db);
        self.note_snr(snr);
        Tried::Data { fast: code & 256 != 0 }
    }

    /// Takes a burst in. Gives the SNR from the pilots of an OFDM burst.
    fn take(&mut self, rx: &[C32], pre: &Preamble, mf: &[C32], s: &Sounding, code: u32) -> Option<f32> {
        let (level, seq, rv) = ((code >> 4 & 15) as usize, (code >> 2 & 3) as u8, (code & 3) as u8);
        self.last_level = level.min(LEVELS.len() - 1);
        if seq != self.expect {
            return None; // a repeat of data that is already through: the ACK says so
        }
        let l = &LEVELS[level];
        let frame = Frame::new(l.frame, l.frame_bits());
        let total = frame.code_bits().1;
        let class = (code >> 9 & 3) as u8;
        let frames = frames_of(l, class);
        let nbits = frames * l.frame_bits();
        let key = level | usize::from(class) << 4;
        if key != self.held_level || self.soft.is_empty() {
            self.held_level = key;
            self.soft = vec![vec![0.0; total]; frames];
            self.done = vec![None; frames];
            self.top_rv = 0;
            self.bursts_added = 0;
        }
        let (llr, snr, points) = match l.fast_wave() {
            None => {
                // The scrambling sequence of the burst has the ACK bit too.
                let modem = modem(self.profile, level, code);
                let Some(llr) = modem.demodulate(mf, s, nbits, modem.pilot_window(s)) else {
                    self.need = s.origin + modem.burst_len(nbits);
                    self.cut_short = true;
                    return None;
                };
                // The soft bits as points: one axis for BPSK, two for QPSK.
                let qpsk = matches!(l.wave, Wave::Dsss { qpsk: true, .. });
                let scale = llr.iter().map(|v| v.abs()).sum::<f32>() / llr.len().max(1) as f32;
                let scale = if qpsk { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 } / scale.max(1e-9);
                let points = llr
                    .chunks(if qpsk { 2 } else { 1 })
                    .take(6000)
                    .map(|c| C32::new(c[0], c.get(1).copied().unwrap_or(0.0)) * scale)
                    .collect();
                (llr, None, points)
            }
            Some(wave) => {
                let Some((llr, snr, points)) = ofdm_part(&wave, rx, pre, s, nbits) else {
                    let sps = pre.profile.sps();
                    self.need = s.origin + (pre.chip_count() + HEADER_CHIPS + decarq_phy::pulse::SPAN) * sps + wave.ofdm_len(nbits);
                    self.cut_short = true;
                    return None;
                };
                (llr, Some(snr), points)
            }
        };
        self.bursts_added = self.bursts_added.saturating_add(1);
        let order = shuffle(llr.len());
        let mut plain = vec![0f32; llr.len()];
        order.iter().zip(&llr).zip(whiten(llr.len())).for_each(|((&i, &v), w)| plain[i] = if w == 0 { v } else { -v });
        self.top_rv = self.top_rv.max(rv);
        // How much of the code the bursts so far reach.
        let reach = (usize::from(self.top_rv) + 1) * l.frame_bits();
        let prefix = if reach >= total { total } else { reach.max(frame.code_bits().0) / frame.step() * frame.step() };
        let first_try = rv == 0;
        for (f, soft) in self.soft.iter_mut().enumerate() {
            let part = &plain[f * l.frame_bits()..(f + 1) * l.frame_bits()];
            ring(rv, l.frame_bits(), total).zip(part).for_each(|(i, &v)| soft[i] += v);
        }
        // Each frame on its own thread: a frame that does not decode uses all
        // iterations, and a burst has up to 14 frames (measured: a failed burst
        // of 5 frames stopped the receiver for about 1 s).
        let len = prefix.max(frame.code_bits().0);
        let todo: Vec<usize> = (0..self.soft.len()).filter(|&f| self.done[f].is_none()).collect();
        let (soft, frame_ref) = (&self.soft, &frame);
        let results: Vec<Option<Vec<u8>>> = if todo.len() < 2 {
            todo.iter().map(|&f| frame_ref.decode(&soft[f][..len])).collect()
        } else {
            std::thread::scope(|sc| {
                let handles: Vec<_> = todo.iter().map(|&f| sc.spawn(move || frame_ref.decode(&soft[f][..len]))).collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            })
        };
        for (f, r) in todo.into_iter().zip(results) {
            self.done[f] = r;
        }
        let all = self.done.iter().all(Option::is_some);
        // For a display: the wrong code bits of this burst, in the frames that
        // decoded.
        let mut report = DataReport {
            level,
            repeat: rv,
            frames,
            frames_ok: self.done.iter().flatten().count(),
            bursts_added: self.bursts_added,
            points,
            pilot_snr_db: snr,
            ..Default::default()
        };
        for (f, payload) in self.done.iter().enumerate() {
            let Some(payload) = payload else { continue };
            let sent = frame.encode(payload);
            let part = &plain[f * l.frame_bits()..(f + 1) * l.frame_bits()];
            report.bits += part.len();
            report.bit_errors += ring(rv, l.frame_bits(), total).zip(part).filter(|&(i, &v)| (sent[i] == 0) != (v > 0.0)).count();
        }
        self.last = Some(report);
        // The margin moves so that about one first burst in ten fails.
        if first_try {
            self.margin_db = (self.margin_db + if all { -0.05 } else { 0.5 }).clamp(-2.0, 6.0);
        }
        if all {
            let bytes: Vec<u8> = self.done.drain(..).flatten().flatten().collect();
            if class != 0 {
                // A burst that is not full: the byte count, then the bytes.
                let count = usize::from(u16::from_le_bytes([bytes[0], bytes[1]]));
                self.delivered.extend_from_slice(bytes.get(2..2 + count).unwrap_or(&[]));
            } else {
                self.delivered.extend(bytes);
            }
            self.soft.clear();
            self.got_level = level as u8;
            self.expect = (self.expect + 1) & 3;
        }
        snr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_chan::pass;

    #[test]
    fn the_limits_of_the_operator_hold() {
        let mut tx = Sender::new(Profile::P2400, 0);
        tx.max_level = 8;
        tx.set_level(13);
        assert_eq!(tx.level, 8);
        tx.set_level(4);
        assert_eq!(tx.level, 4);
        let mut rx = Receiver::new(Profile::P2400);
        rx.note_snr(40.0);
        rx.max_level = 2;
        assert_eq!(rx.reply().level, 2);
    }

    #[test]
    fn the_ack_carries_its_three_fields_at_minus_12_db() {
        let model = decarq_chan::model("awgn").unwrap();
        for (n, ack) in [Ack { expect: 3, level: 5, got_level: 2, turn: false }, Ack { expect: 0, level: 0, got_level: 0, turn: true }, Ack { expect: 1, level: 12, got_level: 4, turn: false }].iter().enumerate() {
            let rx = pass(&ack.burst(Profile::P2400, false), &model, -12.0, 20.0, 40 + n as u64);
            let mut found = false;
            assert_eq!(Ack::receive(Profile::P2400, &rx, false, &mut found).map(|x| x.0), Some(*ack));
        }
    }

    #[test]
    fn a_burst_that_is_not_an_ack_gives_no_ack() {
        // The preamble is right, but the sequence is one of a data burst.
        let model = decarq_chan::model("awgn").unwrap();
        let burst = tone(&Preamble::connect(Profile::P2400), 37, 2048);
        for seed in 0..10 {
            let rx = pass(&burst, &model, 0.0, 0.0, seed);
            let mut found = false;
            assert!(Ack::receive(Profile::P2400, &rx, false, &mut found).is_none());
            assert!(found);
        }
    }
}
