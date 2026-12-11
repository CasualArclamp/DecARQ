//! The ARQ link (DESIGN.md section 6), on the DSSS levels.
//!
//! One cycle is one data burst and one ACK burst. A data burst holds some frames
//! of one type. The scrambling sequence of the burst tells the receiver the
//! level, the sequence number and the repeat number, so a burst has no header.
//!
//! A repeat sends the next code bits of the same frames. The receiver adds the
//! soft bits of all bursts of a sequence number and decodes again.

pub mod sim;

use decarq_core::{C32, Profile, Rng};
use decarq_fec::frame::{Frame, FrameType};
use decarq_phy::dsss::{Dsss, identify};
use decarq_phy::probe::{Preamble, Sounding, acquire};

/// One step of the ladder.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub sf: usize,
    pub qpsk: bool,
    pub frame: FrameType,
    /// Frames in a burst.
    pub frames: usize,
    /// Code bits for each information bit in the first burst: 2 or 4.
    pub inv: usize,
    /// SNR in 2400 Hz at which the rate control selects the level (draft, set
    /// from `decarq arq --level N` runs on white noise).
    pub snr_db: f32,
}

/// The DSSS levels of the 2400 profile (draft).
pub const LEVELS: [Level; 6] = [
    Level { sf: 12, qpsk: false, frame: FrameType::Tiny, frames: 2, inv: 4, snr_db: -99.0 },
    Level { sf: 6, qpsk: false, frame: FrameType::Short, frames: 1, inv: 4, snr_db: -11.5 },
    Level { sf: 6, qpsk: false, frame: FrameType::Short, frames: 2, inv: 2, snr_db: -8.5 },
    Level { sf: 2, qpsk: false, frame: FrameType::Long, frames: 1, inv: 4, snr_db: -8.0 },
    Level { sf: 2, qpsk: false, frame: FrameType::Long, frames: 2, inv: 2, snr_db: -5.0 },
    Level { sf: 2, qpsk: true, frame: FrameType::ExtraLong, frames: 1, inv: 2, snr_db: -2.0 },
];

/// Scrambling sequence of the ACK burst.
const ACK_CODE: u32 = 127;

impl Level {
    /// Code bits of one frame in one burst.
    pub fn frame_bits(&self) -> usize {
        self.frame.k() * self.inv
    }

    pub fn burst_bits(&self) -> usize {
        self.frames * self.frame_bits()
    }

    /// Payload bits each second while a data burst is on the air (no preamble,
    /// no ACK).
    pub fn net_rate(&self, profile: Profile) -> f64 {
        let coded = profile.chip_rate() * if self.qpsk { 2.0 } else { 1.0 } / self.sf as f64;
        coded * (self.frame.payload_bytes() * 8) as f64 / self.frame_bits() as f64
    }

    fn modem(&self, profile: Profile, code: u32) -> Dsss {
        Dsss { pre: Preamble::connect(profile), sf: self.sf, qpsk: self.qpsk, code }
    }
}

/// Scrambling sequence number of a data burst.
fn code_of(level: usize, seq: u8, rv: u8) -> u32 {
    (level as u32) << 4 | u32::from(seq & 3) << 2 | u32::from(rv & 3)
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

/// Positions in the whole code of a frame that repeat number `rv` sends: the
/// next `count` bits round a ring of `total` bits.
fn ring(rv: u8, count: usize, total: usize) -> impl Iterator<Item = usize> {
    let start = usize::from(rv & 3) * count;
    (0..count).map(move |i| (start + i) % total)
}

/// What the ACK burst carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ack {
    /// Sequence number that the receiver waits for.
    pub expect: u8,
    /// Level that the receiver wants for the next new data.
    pub level: u8,
    pub snr_db: i8,
}

fn ack_modem(profile: Profile) -> (Dsss, Frame) {
    let l = &LEVELS[0];
    (l.modem(profile, ACK_CODE), Frame::new(FrameType::Tiny, FrameType::Tiny.k() * 4))
}

impl Ack {
    pub fn burst(&self, profile: Profile) -> Vec<C32> {
        let (modem, frame) = ack_modem(profile);
        modem.modulate(&frame.encode(&[self.expect, self.level, self.snr_db as u8, 0, 0, 0]))
    }

    pub fn receive(profile: Profile, rx: &[C32]) -> Option<Ack> {
        let (modem, frame) = ack_modem(profile);
        let (mf, s) = acquire(&modem.pre, rx)?;
        let llr = modem.demodulate(&mf, &s, FrameType::Tiny.k() * 4, modem.pilot_window(&s))?;
        let p = frame.decode(&llr)?;
        Some(Ack { expect: p[0], level: p[1], snr_db: p[2] as i8 })
    }
}

/// The sending side: it has data without end (random bytes) and counts what the
/// other side confirmed.
pub struct Sender {
    profile: Profile,
    pub level: usize,
    seq: u8,
    rv: u8,
    misses: u32,
    rng: Rng,
    /// The whole code of each frame of the present sequence number.
    codes: Vec<Vec<u8>>,
    pub payloads: Vec<Vec<u8>>,
    pub delivered_bytes: usize,
    pub bursts: usize,
    pub repeats: usize,
    pub lost_acks: usize,
}

impl Sender {
    pub fn new(profile: Profile, level: usize, seed: u64) -> Sender {
        let mut s = Sender {
            profile,
            level,
            seq: 0,
            rv: 0,
            misses: 0,
            rng: Rng::new(seed),
            codes: Vec::new(),
            payloads: Vec::new(),
            delivered_bytes: 0,
            bursts: 0,
            repeats: 0,
            lost_acks: 0,
        };
        s.load();
        s
    }

    /// New frames at the present level.
    fn load(&mut self) {
        let l = &LEVELS[self.level];
        let frame = Frame::new(l.frame, l.frame_bits());
        self.payloads = (0..l.frames)
            .map(|_| (0..l.frame.payload_bytes()).map(|_| (self.rng.next_u64() >> 30) as u8).collect())
            .collect();
        self.codes = self.payloads.iter().map(|p| frame.encode(p)).collect();
        self.rv = 0;
    }

    /// The next data burst.
    pub fn burst(&mut self) -> Vec<C32> {
        let l = &LEVELS[self.level];
        let mut bits = Vec::with_capacity(l.burst_bits());
        for code in &self.codes {
            bits.extend(ring(self.rv, l.frame_bits(), code.len()).map(|i| code[i]));
        }
        let order = shuffle(bits.len());
        let mixed: Vec<u8> = order.iter().map(|&i| bits[i]).collect();
        self.bursts += 1;
        if self.rv > 0 {
            self.repeats += 1;
        }
        l.modem(self.profile, code_of(self.level, self.seq, self.rv)).modulate(&mixed)
    }

    /// The answer to the last burst, or `None` when no ACK came.
    pub fn on_ack(&mut self, ack: Option<Ack>, fixed_level: bool) {
        match ack {
            Some(a) if a.expect == (self.seq + 1) & 3 => {
                self.delivered_bytes += self.payloads.iter().map(Vec::len).sum::<usize>();
                self.seq = a.expect;
                self.misses = 0;
                if !fixed_level {
                    self.level = usize::from(a.level).min(LEVELS.len() - 1);
                }
                self.load();
            }
            Some(a) => {
                // Not through yet: the next code bits. After four bursts of one
                // sequence number, start it again at the level the receiver wants.
                self.misses = 0;
                self.rv += 1;
                if self.rv >= 4 && !fixed_level && usize::from(a.level) != self.level {
                    self.level = usize::from(a.level).min(LEVELS.len() - 1);
                    self.load();
                }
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
            }
        }
    }
}

/// The receiving side.
pub struct Receiver {
    profile: Profile,
    expect: u8,
    /// Level of the soft bits in `soft`.
    held_level: usize,
    /// Soft bits of the whole code of each frame of the sequence number that the
    /// receiver waits for, and the highest repeat number seen.
    soft: Vec<Vec<f32>>,
    top_rv: u8,
    done: Vec<Option<Vec<u8>>>,
    /// Smoothed SNR, and the margin that the frame results move.
    snr_db: f32,
    margin_db: f32,
    pub delivered: Vec<Vec<u8>>,
    pub not_identified: usize,
}

impl Receiver {
    pub fn new(profile: Profile) -> Receiver {
        Receiver {
            profile,
            expect: 0,
            held_level: usize::MAX,
            soft: Vec::new(),
            top_rv: 0,
            done: Vec::new(),
            snr_db: f32::NAN,
            margin_db: 1.0,
            delivered: Vec::new(),
            not_identified: 0,
        }
    }

    /// The level for the next new data: the highest one that the SNR permits.
    fn want_level(&self) -> u8 {
        let snr = self.snr_db - self.margin_db;
        LEVELS.iter().rposition(|l| l.snr_db <= snr).unwrap_or(0) as u8
    }

    /// Handle what the receiver heard in the data slot. Gives the ACK to send,
    /// or `None` when it found no burst.
    pub fn on_burst(&mut self, rx: &[C32]) -> Option<Ack> {
        let pre = Preamble::connect(self.profile);
        let (mf, s) = acquire(&pre, rx)?;
        self.snr_db = if self.snr_db.is_nan() { s.snr_db } else { 0.7 * self.snr_db + 0.3 * s.snr_db };
        self.take(&pre, &mf, &s);
        Some(Ack { expect: self.expect, level: self.want_level(), snr_db: self.snr_db.clamp(-128.0, 127.0) as i8 })
    }

    fn take(&mut self, pre: &Preamble, mf: &[C32], s: &Sounding) {
        let codes: Vec<u32> = (0..LEVELS.len() as u32 * 16).collect();
        let Some((code, ratio)) = identify(pre, mf, s, &codes, 6000) else { return };
        // Draft limit: the pilot of the right sequence is this much stronger.
        if ratio < 1.25 {
            self.not_identified += 1;
            return;
        }
        let (level, seq, rv) = ((code >> 4) as usize, (code >> 2 & 3) as u8, (code & 3) as u8);
        if seq != self.expect {
            return; // a repeat of data that is already through: the ACK says so
        }
        let l = &LEVELS[level];
        let frame = Frame::new(l.frame, l.frame_bits());
        let total = frame.code_bits().1;
        if level != self.held_level || self.soft.is_empty() {
            self.held_level = level;
            self.soft = vec![vec![0.0; total]; l.frames];
            self.done = vec![None; l.frames];
            self.top_rv = 0;
        }
        let modem = l.modem(self.profile, code);
        let Some(llr) = modem.demodulate(mf, s, l.burst_bits(), modem.pilot_window(s)) else { return };
        let order = shuffle(llr.len());
        let mut plain = vec![0f32; llr.len()];
        order.iter().zip(&llr).for_each(|(&i, &v)| plain[i] = v);
        self.top_rv = self.top_rv.max(rv);
        // How much of the code the bursts so far reach.
        let reach = (usize::from(self.top_rv) + 1) * l.frame_bits();
        let prefix = if reach >= total { total } else { reach.max(frame.code_bits().0) / frame.step() * frame.step() };
        let first_try = rv == 0;
        for (f, soft) in self.soft.iter_mut().enumerate() {
            let part = &plain[f * l.frame_bits()..(f + 1) * l.frame_bits()];
            ring(rv, l.frame_bits(), total).zip(part).for_each(|(i, &v)| soft[i] += v);
            if self.done[f].is_none() {
                self.done[f] = frame.decode(&soft[..prefix.max(frame.code_bits().0)]);
            }
        }
        let all = self.done.iter().all(Option::is_some);
        // The margin moves so that about one first burst in ten fails.
        if first_try {
            self.margin_db = (self.margin_db + if all { -0.05 } else { 0.5 }).clamp(-2.0, 6.0);
        }
        if all {
            self.delivered.extend(self.done.drain(..).flatten());
            self.soft.clear();
            self.expect = (self.expect + 1) & 3;
        }
    }
}
