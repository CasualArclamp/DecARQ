//! The ARQ link (DESIGN.md section 6), on the DSSS levels.
//!
//! One cycle is one data burst and one ACK burst. A data burst holds some frames
//! of one type. The scrambling sequence of the burst tells the receiver the
//! level, the sequence number and the repeat number, so a burst has no header.
//!
//! The fixed parts of a cycle get shorter when the SNR permits it: the upper
//! levels use a short preamble, and the sender asks for a fast ACK when the last
//! ACK came in strong.
//!
//! A repeat sends the next code bits of the same frames. The receiver adds the
//! soft bits of all bursts of a sequence number and decodes again.

pub mod sim;

use decarq_core::{C32, Profile, Rng};
use decarq_fec::frame::{Frame, FrameType};
use decarq_phy::dsss::{Dsss, detect, identify, tone};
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

/// The first level with the short preamble (draft).
const FIRST_SHORT: usize = 3;

/// First scrambling sequence of the ACK bursts: 256 for each class.
const ACK_CODE: u32 = 1024;

/// The sender asks for the fast ACK when the last ACK came in at this SNR or
/// more (draft).
const FAST_ACK_SNR_DB: f32 = 0.0;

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

}

fn preamble(profile: Profile, level: usize) -> Preamble {
    if level >= FIRST_SHORT { Preamble::short(profile) } else { Preamble::connect(profile) }
}

fn modem(profile: Profile, level: usize, code: u32) -> Dsss {
    let l = &LEVELS[level];
    Dsss { pre: preamble(profile, level), sf: l.sf, qpsk: l.qpsk, code }
}

/// Scrambling sequence number of a data burst: 1 bit for the ACK that the
/// sender asks for, 3 bits level, 2 bits sequence number, 2 bits repeat number.
fn code_of(fast_ack: bool, level: usize, seq: u8, rv: u8) -> u32 {
    u32::from(fast_ack) << 7 | (level as u32) << 4 | u32::from(seq & 3) << 2 | u32::from(rv & 3)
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

/// What the ACK burst carries: 8 bits.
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
/// the number of the scrambling sequence is the message: one of 256 for each
/// class. A fade or a fast channel hurts it less than a frame, because the
/// receiver adds block powers and needs no channel estimate.
impl Ack {
    fn code(&self, fast: bool) -> u32 {
        ACK_CODE + (u32::from(fast) << 8 | u32::from(self.expect & 3) << 6 | u32::from(self.got_level & 7) << 3 | u32::from(self.level & 7))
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
        let base = ACK_CODE + (u32::from(fast) << 8);
        let codes: Vec<u32> = (base..base + 256).collect();
        let word = detect(&pre, &mf, &s, &codes, ack_chips(fast), ACK_P_FALSE)? - base;
        Some((Ack { expect: (word >> 6 & 3) as u8, got_level: (word >> 3 & 7) as u8, level: (word & 7) as u8 }, s.snr_db))
    }
}

/// Byte `i` of the test stream of a seed.
pub fn stream_byte(seed: u64, i: usize) -> u8 {
    let mut x = (seed ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_add(0x1234_5678_9ABC_DEF1);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    (x >> 40) as u8
}

/// The sending side: it has a stream without end (test bytes) and counts what
/// the other side confirmed.
pub struct Sender {
    profile: Profile,
    pub level: usize,
    seq: u8,
    rv: u8,
    misses: u32,
    /// The ACK class that the next burst asks for.
    pub fast_ack: bool,
    seed: u64,
    /// The whole code of each frame of the present sequence number.
    codes: Vec<Vec<u8>>,
    /// Stream position that the receiver confirmed.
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
            fast_ack: false,
            seed,
            codes: Vec::new(),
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
        let size = l.frame.payload_bytes();
        self.codes = (0..l.frames)
            .map(|f| {
                let from = self.delivered_bytes + f * size;
                frame.encode(&(from..from + size).map(|i| stream_byte(self.seed, i)).collect::<Vec<u8>>())
            })
            .collect();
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
        modem(self.profile, self.level, code_of(self.fast_ack, self.level, self.seq, self.rv)).modulate(&mixed)
    }

    /// The answer to the last burst with the SNR at which it came in, or `None`
    /// when no ACK came.
    pub fn on_ack(&mut self, ack: Option<(Ack, f32)>, fixed_level: bool) {
        // A strong ACK: ask for the fast one. No ACK: back to the robust one.
        self.fast_ack = ack.is_some_and(|(_, snr)| snr >= FAST_ACK_SNR_DB);
        match ack.map(|a| a.0) {
            Some(a) if a.expect == (self.seq + 1) & 3 => {
                // The bytes of the burst at the level that got through.
                let got = &LEVELS[usize::from(a.got_level).min(LEVELS.len() - 1)];
                self.delivered_bytes += got.frames * got.frame.payload_bytes();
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
    got_level: u8,
    pub delivered: Vec<u8>,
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
            got_level: 0,
            delivered: Vec::new(),
            not_identified: 0,
        }
    }

    /// The level for the next new data: the highest one that the SNR permits.
    fn want_level(&self) -> u8 {
        let snr = self.snr_db - self.margin_db;
        LEVELS.iter().rposition(|l| l.snr_db <= snr).unwrap_or(0) as u8
    }

    /// Handle what the receiver heard in the data slot. Gives the ACK to send and
    /// its class (true = fast), or `None` when it found no burst.
    pub fn on_burst(&mut self, rx: &[C32]) -> Option<(Ack, bool)> {
        // The receiver does not know which preamble the burst has. It tries the
        // one of the level that it asked for first. A burst counts as found with
        // the wrong preamble too; the scrambling sequence then does not show.
        let want_short = usize::from(self.want_level()) >= FIRST_SHORT && !self.snr_db.is_nan();
        let mut heard = false;
        let mut fast = false;
        let mut taken = false;
        for short in [want_short, !want_short] {
            let pre = if short { Preamble::short(self.profile) } else { Preamble::connect(self.profile) };
            let Some((mf, s)) = acquire(&pre, rx) else { continue };
            heard = true;
            let levels = if short { FIRST_SHORT..LEVELS.len() } else { 0..FIRST_SHORT };
            let codes: Vec<u32> = [0u32, 128].iter().flat_map(|f| levels.clone().flat_map(move |l| (0..16).map(move |x| f | (l as u32) << 4 | x))).collect();
            let Some((code, ratio)) = identify(&pre, &mf, &s, &codes, 6000) else { continue };
            // Draft limit: the pilot of the right sequence is this much stronger.
            if ratio < 1.25 {
                continue;
            }
            self.snr_db = if self.snr_db.is_nan() { s.snr_db } else { 0.7 * self.snr_db + 0.3 * s.snr_db };
            fast = code & 128 != 0;
            self.take(&mf, &s, code);
            taken = true;
            break;
        }
        if !heard {
            return None;
        }
        if !taken {
            self.not_identified += 1;
        }
        if self.snr_db.is_nan() {
            return Some((Ack { expect: self.expect, level: 0, got_level: self.got_level }, false));
        }
        Some((Ack { expect: self.expect, level: self.want_level(), got_level: self.got_level }, fast))
    }

    fn take(&mut self, mf: &[C32], s: &Sounding, code: u32) {
        let (level, seq, rv) = ((code >> 4 & 7) as usize, (code >> 2 & 3) as u8, (code & 3) as u8);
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
        // The scrambling sequence of the burst has the ACK bit too.
        let modem = modem(self.profile, level, code);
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
            self.delivered.extend(self.done.drain(..).flatten().flatten());
            self.soft.clear();
            self.got_level = level as u8;
            self.expect = (self.expect + 1) & 3;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_chan::pass;

    #[test]
    fn the_ack_carries_its_three_fields_at_minus_12_db() {
        let model = decarq_chan::model("awgn").unwrap();
        for (n, ack) in [Ack { expect: 3, level: 5, got_level: 2 }, Ack { expect: 0, level: 0, got_level: 0 }, Ack { expect: 1, level: 2, got_level: 4 }].iter().enumerate() {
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
