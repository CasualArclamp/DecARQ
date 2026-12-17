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
use decarq_phy::dsss::{BLOCK_FAST, Dsss, detect, detect_block, identify, tone};
use decarq_phy::mfsk::Mfsk;
use decarq_phy::fast::{self, Guard, Qam};
use decarq_phy::hop;
use decarq_phy::dofdm::{self, Dofdm};
use decarq_phy::sofdm::{self, Sofdm};
use decarq_phy::probe::{Preamble, Sounding, Tap, acquire, longer};

#[derive(Clone, Copy, Debug)]
pub enum Wave {
    Dsss { sf: usize, qpsk: bool },
    /// Clipped OFDM (`decarq_phy::fast`), with the clip level in dB.
    /// `narrow`: the grid of the 500 profile.
    Ofdm { qam: Qam, clip_db: f32, narrow: bool },
    /// Noncoherent MFSK (`decarq_phy::mfsk`), for a channel that changes too
    /// fast for the coherent levels. The guard is in samples.
    /// `narrow`: the tones fill 500 Hz.
    Mfsk { tones: usize, guard: usize, groups: usize, narrow: bool },
    /// Short-symbol OFDM with pilots (`decarq_phy::sofdm`), QPSK, for a
    /// channel that changes fast and has a short delay span. `narrow`: three
    /// carriers, for the 500 profile.
    Sofdm { narrow: bool },
    /// Differential OFDM: for a channel of about 10 Hz with a long delay span.
    Dofdm { narrow: bool },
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
    Level { wave: Wave::Ofdm { qam, clip_db, narrow: false }, frame: FrameType::ExtraLong, frames, bits, snr_db }
}

const fn narrow(qam: Qam, clip_db: f32, frame: FrameType, frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Ofdm { qam, clip_db, narrow: true }, frame, frames, bits, snr_db }
}

const fn mfsk(tones: usize, guard: usize, groups: usize, frame: FrameType, frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Mfsk { tones, guard, groups, narrow: false }, frame, frames, bits, snr_db }
}

const fn narrow_mfsk(guard: usize, groups: usize, frame: FrameType, frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Mfsk { tones: 8, guard, groups, narrow: true }, frame, frames, bits, snr_db }
}

const fn sofdm(frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Sofdm { narrow: false }, frame: FrameType::Long, frames, bits, snr_db }
}

const fn dofdm(narrow: bool, frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Dofdm { narrow }, frame: FrameType::Long, frames, bits, snr_db }
}

const fn narrow_sofdm(frames: usize, bits: usize, snr_db: f32) -> Level {
    Level { wave: Wave::Sofdm { narrow: true }, frame: FrameType::Long, frames, bits, snr_db }
}

/// The levels of the 2400 profile (draft): six DSSS levels, nine OFDM levels
/// with the clip levels of DESIGN.md section 4, then three MFSK levels (the
/// flutter family). The receiver selects the family from the Doppler spread.
pub const LEVELS: [Level; 26] = [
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
    // The figures are 2 dB above the SNR for 10 % frame errors on the
    // flutter channel (measured, DESIGN.md section 4).
    mfsk(32, 64, 1, FrameType::Short, 1, 1024, -99.0),
    mfsk(16, 48, 1, FrameType::Short, 1, 1024, -8.0),
    mfsk(16, 48, 1, FrameType::Long, 1, 2048, -5.0),
    // The fast MFSK levels for a strong flutter path: one tone in each of 2
    // or 4 groups at the same time (Arclamp: "fast MFSK modes for high SNR
    // flutter"). Draft figures, about 2 dB under the SNR for 10 % frame
    // errors on the flutter channel (measured with `decarq mfsk`). More
    // frames in a burst keep the burst near 4 to 6 s, as at level 18.
    mfsk(16, 48, 2, FrameType::Long, 1, 2048, 0.0),
    mfsk(16, 48, 4, FrameType::Long, 2, 2048, 2.0),
    mfsk(16, 48, 4, FrameType::Long, 2, 1536, 4.0),
    mfsk(16, 48, 4, FrameType::Long, 3, 1280, 8.0),
    // Short-symbol OFDM for a flutter path with a short delay span (Arclamp:
    // "Yes, add levels"). SNR for 10 % frame errors on the flutter channel:
    // 5.9 dB at rate 1/2, 9.7 dB at rate 2/3 (measured, `decarq ffofdm`).
    // The figures are about 1.5 dB under these, as for the MFSK levels.
    // The sender uses them only when the delay span is short (`SOFDM_SPAN_MS`).
    sofdm(3, 2048, 4.5),
    sofdm(4, 1536, 8.5),
    // Differential OFDM (Arclamp: "Yes, build D-OFDM"), at the rates 1/4 and
    // 1/2. SNR for 10 % frame errors on the 10 Hz, 3 ms channel `hm`: 5.8
    // and 10.7 dB; with the long guard on the 6 ms channel `ld`: 12.4 dB at
    // the rate 1/2 (measured, `decarq ffofdm`).
    dofdm(false, 3, 4096, 7.0),
    dofdm(false, 7, 2048, 12.5),
];

/// The levels of the 500 profile (Arclamp: "can you add a 500HZ mode too"): six
/// DSSS levels and nine OFDM levels, with the same limits between the families
/// as in [`LEVELS`]. There are no flutter levels yet. The chip rate is 400 chip/s,
/// so the frames are shorter and the spread factors lower: a burst stays below
/// `MAX_BURST_S`. The figures are the SNR (noise in 2400 Hz) at which a level
/// reaches 90 % of its top rate on white noise (measured, `decarq arq
/// --profile 500 --level N`).
pub const NARROW_LEVELS: [Level; 22] = [
    dsss(4, false, FrameType::Tiny, 2, 256, -14.0),
    dsss(2, false, FrameType::Short, 1, 1024, -13.0),
    dsss(2, false, FrameType::Short, 2, 512, -11.0),
    dsss(2, true, FrameType::Long, 1, 2048, -7.0),
    dsss(2, true, FrameType::Long, 1, 1792, -5.5),
    dsss(2, true, FrameType::Long, 2, 1536, -4.0),
    narrow(Qam::Qpsk, 4.0, FrameType::Long, 2, 1536, -2.0),
    narrow(Qam::Psk8, 4.0, FrameType::Long, 3, 2048, -0.5),
    narrow(Qam::Qam16, 4.0, FrameType::ExtraLong, 1, 8192, 1.0),
    narrow(Qam::Qam32, 4.0, FrameType::ExtraLong, 1, 8192, 4.0),
    narrow(Qam::Qam64, 5.0, FrameType::Long, 6, 2048, 6.0),
    narrow(Qam::Qam64, 5.0, FrameType::ExtraLong, 2, 6144, 9.0),
    narrow(Qam::Qam64, 6.0, FrameType::ExtraLong, 2, 5120, 11.5),
    narrow(Qam::Qam256, 7.0, FrameType::ExtraLong, 2, 6144, 13.5),
    narrow(Qam::Qam256, 8.0, FrameType::ExtraLong, 3, 5120, 16.5),
    // The flutter family (Arclamp: "looks like we do need a flutter mode for
    // 500HZ"): 8 tones, 62.5 Hz apart, with a tone period of 16 ms, two tones
    // at a time. A burst must stay below `MAX_BURST_S`, so the frames are
    // short ones. The figures are 0.5 dB under the SNR at which a level has
    // no repeats on the 25 Hz flutter channel (measured, `decarq arq
    // --profile 500 --channel flutter --level N`).
    //
    // Measured and not a level:
    // - One tone at a time (29 bit/s from -6 dB): its tones read 3 to 7 Hz
    //   on a steady path, so they do not tell if the channel is fast.
    // - One long frame at the rate 0.8: no more than level 18 gives.
    narrow_mfsk(64, 2, FrameType::Short, 1, 1024, -99.0),
    narrow_mfsk(48, 2, FrameType::Short, 1, 512, -3.0),
    narrow_mfsk(48, 2, FrameType::Short, 2, 512, -2.5),
    // Short-symbol OFDM with five carriers, at the rates 1/2 and 2/3. No
    // repeats from 2 dB, and 1 repeat in 44 bursts at 8 dB, on the flutter
    // channel (measured). Two frames at the rate 1/2 are longer than
    // `MAX_BURST_S`.
    // The figure of the first level was 1.5 dB. The receiver reads about
    // 1.0 dB on the flutter channel at 2 dB, so the link stayed at level 18
    // there (64 bit/s) while level 19 gave 204 bit/s with no repeats
    // (measured, `decarq arq --level`). With 0.5 dB the link gives 168 to
    // 193 bit/s at 2 dB (measured, 2 runs).
    narrow_sofdm(1, 2048, 0.5),
    narrow_sofdm(2, 1536, 6.5),
    // Differential OFDM at the rates 1/4 and 1/2: -0.2 and 5.8 dB for 10 %
    // frame errors on `hm` (measured, `decarq ffofdm --profile 500`).
    dofdm(true, 1, 4096, 1.0),
    dofdm(true, 2, 2048, 7.0),
];

/// The levels of a profile.
pub fn levels(profile: Profile) -> &'static [Level] {
    if profile == Profile::P500 { &NARROW_LEVELS } else { &LEVELS }
}

/// The first short-symbol OFDM level. It is in the flutter family.
pub const FIRST_SOFDM: usize = 22;

/// The first short-symbol OFDM level of a profile: two levels, then the two
/// differential OFDM levels.
pub fn first_sofdm(profile: Profile) -> usize {
    levels(profile).len() - 4
}

/// The first differential OFDM level of a profile: the last two levels.
pub fn first_dofdm(profile: Profile) -> usize {
    levels(profile).len() - 2
}

/// The net rate of each level, worked out one time: a net rate finds the
/// burst length, which takes about 1.4 ms (measured).
fn rate_of(profile: Profile, level: usize) -> f64 {
    static RATES: [std::sync::OnceLock<Vec<f64>>; 2] = [const { std::sync::OnceLock::new() }; 2];
    RATES[usize::from(profile == Profile::P500)].get_or_init(|| levels(profile).iter().map(|l| l.net_rate(profile)).collect())[level]
}

/// The sender stays off the differential OFDM levels for this many bursts
/// after `DOFDM_MISSES` bursts with no success there, then two times as long
/// each time, up to the limit. On the 25 and 30 Hz channels no differential
/// OFDM burst gets through (measured), and each try costs two bursts.
const DOFDM_OFF_BURSTS: u16 = 40;
const DOFDM_MISSES: u8 = 2;

/// 2400 profile: a channel of about 10 Hz is below the limit of the flutter
/// family, and the coherent levels work there, but with many repeats (30 to
/// 55 % on the 10 Hz channels, measured). Above this Doppler spread the
/// receiver compares what the two families deliver (`Receiver::note_rate`).
/// The receiver has one reading for a link, from the connect. Means of 40
/// soundings at 12 dB: 0.4 Hz on `mm`, 0.8 Hz on `md`, 1.3 Hz on `lm`,
/// 4.5 Hz on `fast` and 8.8 Hz on the 10 Hz channels, where one reading can
/// be as low as 5.9 Hz (measured, `decarq sound`). The limit keeps the rule
/// off the channels up to 1.5 Hz.
const MID_DOPPLER_HZ: f32 = 3.0;
/// The differential OFDM levels stay in use while they deliver this much of
/// the coherent figure, as a ratio (draft).
const MID_GAIN: f32 = 1.15;
/// The weight of a burst in the mean rate of the differential OFDM levels,
/// and how much the figure of the coherent family grows with each burst
/// while it is not in use, so that it gets a new try (draft figures).
const MID_WEIGHT: f32 = 0.2;
/// The weight of a burst in the mean rate of the coherent levels, and the
/// bursts that this mean needs before a try. With the weight 0.2, five lost
/// bursts in sequence on the 5 Hz channel `fast` started a try, and the link
/// then stayed at 1111 bit/s where the coherent levels give 1659 bit/s
/// (measured, seed 1 at 10 dB).
const MID_WEIGHT_COHERENT: f32 = 0.07;
const MID_BURSTS: u16 = 4;
/// A try of the differential OFDM levels starts when the coherent levels
/// lose this part of their bursts. On the 10 Hz channels they lose 23 to
/// 60 % at 10 dB and more; on the 5 Hz channel `fast` 8 to 17 % (measured,
/// `decarq arq`, the repeats column).
const MID_LOST: f32 = 0.2;
/// The start figure for the differential OFDM levels in a try, as a part of
/// the rate of the second level: they deliver 883 to 907 bit/s of 1341 bit/s
/// on `hm` at 10 to 26 dB (measured).
const MID_TRY_PART: f32 = 0.67;
/// A try of the differential OFDM levels starts only from this coherent
/// level (index) or above: level 5, 484 bit/s. Below it the SNR is too low
/// for the first differential OFDM level (at -6 dB the link is at the
/// levels 1 to 4, measured).
const MID_FROM_LEVEL: usize = 4;
const MID_DRIFT: f32 = 0.01;

/// The receiver asks for the second differential OFDM level from this SNR
/// reading of the differential OFDM receiver, and for the first one below the
/// second figure. At a reading of 8.5 to 8.8 dB the second level had 4 %
/// repeats and gave 1.6 to 1.8 times the first one; at 7.6 dB it had 11 %
/// and gave less (measured, `decarq arq --level 26` on `hm` and `ld`). The
/// SNR from the tone pattern is not the measure: it stays at 7.9 dB on the
/// 6 ms channel.
const DOFDM_UP_DB: f32 = 8.2;
const DOFDM_DOWN_DB: f32 = 7.6;
/// Below this reading the differential OFDM levels are not for the channel:
/// the first level had 5 to 6 % repeats at a reading of 6.2 dB (measured,
/// `decarq arq --level 25` on `ld`).
const DOFDM_MIN_DB: f32 = 6.0;

/// 2400 profile: the sender uses differential OFDM only when its soundings
/// read a Doppler spread at or below this. They read 8 to 12.6 Hz on the
/// 10 Hz channels and 11 to 19 Hz on the 25 Hz channel (measured), and no
/// differential OFDM burst gets through at 25 Hz.
const DOFDM_MAX_HZ: f32 = 13.0;
const DOFDM_OFF_MAX: u16 = 640;

/// The sender uses the short-symbol OFDM levels only below this delay span
/// (ms). Its guard is 1.3 ms; each candidate failed on the ITU channels with
/// 3 to 7 ms delay span (measured). Draft figure.
const SOFDM_SPAN_MS: f32 = 1.0;
/// The same for the 500 profile, on the delay span from the tones. That
/// reads 0 ms on one path and 2.6 to 3.9 ms on the 7 ms, 30 Hz channel
/// (measured, `the_narrow_pattern_is_found_on_flutter_channels`).
const NARROW_SOFDM_SPAN_MS: f32 = 1.5;
/// Draft figures.
const SOFDM_MISSES: u8 = 3;
const SOFDM_OFF_BURSTS: u16 = 40;

/// The long MFSK guard, samples: 8 ms. On the 7 ms, 30 Hz channel the 4 ms
/// guard fails at each level with more than one tone group (measured).
const MFSK_LONG_GUARD: usize = 96;
/// The same in the 500 profile: 6 ms. With 8 ms, a burst of one long frame is
/// longer than `MAX_BURST_S`. The tone period is 16 ms, so the 7 ms path of
/// the 30 Hz channel puts 1 ms of the last tone in it (derived).
const NARROW_MFSK_LONG_GUARD: usize = 72;

/// The first MFSK level. The levels below it are the coherent ladder.
pub const FIRST_MFSK: usize = 15;

/// The receiver goes to the MFSK levels when the smoothed Doppler spread of
/// the long preambles is above the first figure, and back below the second
/// (draft: the sounding reads about 14 Hz on the 25 Hz flutter channel and
/// about 9 Hz on the 10 Hz high-latitude channel, where DSSS still works).
const FLUTTER_ON_HZ: f32 = 12.0;
const FLUTTER_OFF_HZ: f32 = 10.0;
const FLUTTER_MISS_HZ: f32 = 10.0;

/// The same limits for the 500 profile: on, off and after misses.
///
/// - Its code periods are 77 ms, so the coherent levels fail at a lower
///   spread: about 10 bit/s on the 10 Hz channels and about 110 bit/s on
///   two paths with 5 Hz (measured, `decarq arq --profile 500`).
/// - Its sounding reads low. Medians of 12 readings at 8 dB: 0.4 Hz for
///   0.5 Hz, 1.4 Hz for 1.5 Hz, 3.5 Hz for 5 Hz, 2.3 to 3.7 Hz for 10 Hz
///   and 2.2 to 3.3 Hz for 25 to 30 Hz (measured, `decarq sound --profile
///   500`).
/// - At an MFSK level the figure comes from the tones, with two tones at a
///   time and a symbol of 20 ms. In 12 bursts at 10 dB they read 0 to 5.4 Hz
///   for the channels up to 1.5 Hz, 4.0 to 6.6 Hz for 5 Hz and 6.3 Hz or more
///   for 10 Hz; on the 25 and 30 Hz channels, 9 of 12 are above 5.5 Hz
///   (measured, `the_narrow_tones_tell_a_fast_channel`). The off limit is
///   for these readings, so it is above the on limit.
fn flutter_limits(profile: Profile) -> (f32, f32, f32) {
    if profile == Profile::P500 { (3.5, 5.5, 3.0) } else { (FLUTTER_ON_HZ, FLUTTER_OFF_HZ.min(FLUTTER_MISS_HZ), FLUTTER_MISS_HZ) }
}
/// Data bursts for which a forced MFSK family stays (draft).
const FLUTTER_HOLD: u8 = 4;
/// The sender goes to MFSK after three bursts with no answer when its level is
/// this one or above. The levels below work at a lower SNR than MFSK does:
/// there it goes one level down.
const MFSK_FROM_LEVEL: usize = 3;

/// The limit that is no limit: the fastest level (15, OFDM 256QAM). A limit
/// past the last level means this one.
pub const NO_LIMIT: usize = FIRST_MFSK - 1;

/// A limit from the operator, as a level index.
pub fn limit_level(max: usize) -> usize {
    if max < LEVELS.len() { max } else { NO_LIMIT }
}

/// The operator's limit is a level; it stands for its net rate.
///
/// - A coherent limit (levels 1 to 15): each family goes up to its highest level at or below that rate.
/// - A flutter limit (MFSK or OFDM-S, levels 16 to 24) also selects the flutter family: a coherent level becomes the flutter level that works at the same SNR or lower. Arclamp: with the limit at level 24 the link stayed on OFDM ("doesn't choose OFDM S").
fn cap(level: usize, max: usize, profile: Profile) -> usize {
    let set = levels(profile);
    let max = if max < set.len() { max } else { NO_LIMIT };
    let top = set[max].net_rate(profile);
    let mut level = level.min(set.len() - 1);
    if max >= FIRST_MFSK && level < FIRST_MFSK {
        let snr = set[level].snr_db;
        level = (FIRST_MFSK..set.len()).rev().find(|&l| set[l].snr_db <= snr).unwrap_or(FIRST_MFSK);
    }
    // The fastest level of the family that is not above `level` in index or
    // in SNR, and not above the limit in rate. The flutter levels do not go
    // up in SNR with the index (OFDM-S is after MFSK).
    let family = if level < FIRST_MFSK { 0 } else { FIRST_MFSK };
    let snr = set[level].snr_db;
    // In the flutter family the level stands for an SNR: the sender selects
    // the waveform (`Sender::fit`). So the answer is the level at or below
    // the limit in rate that needs the most SNR.
    if family == FIRST_MFSK {
        if set[level].net_rate(profile) <= top {
            return level;
        }
        return (FIRST_MFSK..set.len())
            .filter(|&l| set[l].net_rate(profile) <= top && set[l].snr_db <= snr)
            .max_by(|&a, &b| set[a].snr_db.total_cmp(&set[b].snr_db))
            .unwrap_or(FIRST_MFSK);
    }
    (family..=level)
        .filter(|&l| set[l].net_rate(profile) <= top && set[l].snr_db <= snr)
        .max_by(|&a, &b| set[a].net_rate(profile).total_cmp(&set[b].net_rate(profile)))
        .unwrap_or(family)
}

/// The operator's limit selects the flutter family.
fn flutter_limit(max: usize, profile: Profile) -> bool {
    (FIRST_MFSK..levels(profile).len()).contains(&max)
}

/// The preamble class of a level: true = short.
fn short_pre(level: usize) -> bool {
    (FIRST_SHORT..FIRST_MFSK).contains(&level)
}

/// The first OFDM level.
const FIRST_OFDM: usize = 6;

/// Chips of the pilot-only header of an OFDM burst: 0.26 s in the 2400 profile,
/// 0.32 s in the 500 profile.
pub(crate) fn header_chips(profile: Profile) -> usize {
    if profile == Profile::P500 { 128 } else { 512 }
}

/// Chips in which a DSSS burst must show its sequence number: 3 s in the 2400
/// profile, 2.5 s in the 500 profile. Each DSSS burst is longer than that.
pub(crate) fn name_chips(profile: Profile) -> usize {
    if profile == Profile::P500 { 1000 } else { 6000 }
}

/// Probability that one header sequence number passes with no header there.
/// The list has more than 1000 numbers. With 1e-4, about one DSSS burst in ten
/// gave a false OFDM header and was lost (measured: 213 bit/s at -4 dB on
/// AWGN, 259 bit/s with a list of 224 numbers).
pub(crate) const HEADER_P_FALSE: f64 = 1e-8;

/// The first level with the short preamble (draft).
const FIRST_SHORT: usize = 3;

/// First scrambling sequence of the ACK bursts: 2048 for each class.
const ACK_CODE: u32 = 16384;

/// Sequence numbers of one ACK class.
const ACK_SPAN: u32 = 8192;

/// The sender asks for the fast ACK when the last ACK came in at this SNR or
/// more (draft).
const FAST_ACK_SNR_DB: f32 = 0.0;

/// Frames in a burst of a size class. Class 0 is a full burst. A burst of the
/// classes 1 to 3 is not full: its first two bytes are the byte count. On an
/// OFDM level it then has one frame, half of the frames or all frames. A DSSS
/// burst always has all frames: the receiver finds its sequence number in a
/// fixed count of chips. There the classes 2 and 3 are full bursts of two and
/// three times the frames (Arclamp: "for consecutive good decodes there
/// should be extra longe fromaes"), and class 1 is the burst that is not full.
/// The short-symbol OFDM levels do the same (Arclamp: "do same with OFDM-S"),
/// and so do the MFSK and the differential OFDM levels (Arclamp: "add MFSK
/// and D-OFDM").
fn frames_of(l: &Level, class: u8) -> usize {
    match (l.wave, class) {
        (Wave::Ofdm { .. }, 1) => 1,
        (Wave::Ofdm { .. }, 2) => l.frames.div_ceil(2),
        (w, 2 | 3) if long_wave(w) => usize::from(class) * l.frames,
        _ => l.frames,
    }
}

/// True: the levels of this modulation have long bursts. The coherent OFDM
/// levels have none: their size classes are the short bursts.
fn long_wave(wave: Wave) -> bool {
    !matches!(wave, Wave::Ofdm { .. })
}

/// True: the burst starts with a 16-bit byte count.
fn counted(l: &Level, class: u8) -> bool {
    class != 0 && !(long_wave(l.wave) && class >= 2)
}

/// The data part of a long burst is not longer than this, s (draft). The
/// 2400 profile then has DSSS bursts of 3.1, 6.1 and 9.2 s at the levels 1
/// to 3 and of 4.1, 8.2 and 12.3 s at the levels 4 to 6 (derived). The 500
/// profile has 5.1 and 10.2 s at the levels 1 to 4, 4.5 and 9.0 s at level
/// 5, and 7.7 s only at level 6. The test `the_long_bursts_have_their_lengths`
/// prints the lengths of all levels.
const LONG_BODY_S: f64 = 12.5;

/// A long burst of an MFSK or a differential OFDM level is not longer than
/// this with its tone pattern, s: `MAX_LONG_S` (13.5 s) less the allowance
/// for the path (0.2 s) and 0.1 s for the end of the band filter (derived).
/// The limit is on the full burst because the tone pattern of the 500
/// profile is 1.7 s (measured).
const LONG_TONE_S: f64 = 13.2;

/// How many times the frames of a level a burst can have: 1 to 3. For an
/// MFSK or a differential OFDM level this is the figure with the long guard,
/// which is the smallest one.
pub fn long_factor(profile: Profile, level: usize) -> usize {
    long_factor_guard(profile, level, Guard::Long)
}

/// `long_factor` with the guard of the burst. Only the MFSK levels and the
/// differential OFDM levels of the 2400 profile have a guard option.
pub fn long_factor_guard(profile: Profile, level: usize, guard: Guard) -> usize {
    let l = &levels(profile)[level];
    let tone = |body: usize| {
        let (head, body) = (hop::head_len(profile == Profile::P500) as f64 / decarq_core::FS, body as f64 / decarq_core::FS);
        (((LONG_TONE_S - head) / body) as usize).clamp(1, 3)
    };
    let body = match l.wave {
        Wave::Dsss { sf, qpsk } => (l.burst_bits() * sf) as f64 / (profile.chip_rate() * if qpsk { 2.0 } else { 1.0 }),
        Wave::Sofdm { .. } => l.sofdm().unwrap().burst_len(l.burst_bits()) as f64 / decarq_core::FS,
        Wave::Mfsk { .. } => return tone(l.mfsk_guard(guard).unwrap().burst_len(l.burst_bits())),
        Wave::Dofdm { .. } => return tone(l.dofdm_guard(guard).unwrap().burst_len(l.burst_bits())),
        Wave::Ofdm { .. } => return 1,
    };
    ((LONG_BODY_S / body) as usize).clamp(1, 3)
}

/// First bursts that must be right in sequence before the next burst is one
/// step longer. A burst that is not right makes the next one a step shorter
/// (Arclamp: "on a fail its should step down a mode then if that good wait
/// one cycle then step back up").
const LONG_AFTER: u8 = 2;

impl Level {
    /// Code bits of one frame in one burst.
    pub fn frame_bits(&self) -> usize {
        self.bits
    }

    pub fn burst_bits(&self) -> usize {
        self.frames * self.bits
    }

    pub fn sofdm(&self) -> Option<Sofdm> {
        match self.wave {
            Wave::Sofdm { narrow } => Some(if narrow { Sofdm::narrow() } else { Sofdm::default() }),
            _ => None,
        }
    }

    /// The differential OFDM modem of this level. The 2400 profile has a
    /// long guard option; the 500 profile has one guard.
    pub fn dofdm_guard(&self, guard: Guard) -> Option<Dofdm> {
        match self.wave {
            Wave::Dofdm { narrow: true } => Some(Dofdm::narrow()),
            Wave::Dofdm { narrow: false } => Some(Dofdm::wide(guard == Guard::Long)),
            _ => None,
        }
    }

    pub fn mfsk(&self) -> Option<Mfsk> {
        match self.wave {
            Wave::Mfsk { tones, guard, groups, narrow } => Some(Mfsk { tones, guard, groups, narrow, sets: 1 }),
            _ => None,
        }
    }

    /// The MFSK modem of this level with a guard option: the long guard is
    /// 8 ms, the others are the guard of the level (4 ms).
    pub fn mfsk_guard(&self, guard: Guard) -> Option<Mfsk> {
        self.mfsk().map(|m| if guard == Guard::Long { Mfsk { guard: if m.narrow { NARROW_MFSK_LONG_GUARD } else { MFSK_LONG_GUARD }, ..m } } else { m })
    }

    /// The OFDM modem of this level with the guard that the sender uses first.
    pub fn fast_wave(&self) -> Option<fast::Wave> {
        self.fast_wave_guard(if matches!(self.wave, Wave::Ofdm { narrow: true, .. }) { Guard::Long } else { Guard::Medium })
    }

    /// The OFDM modem of this level with a guard option.
    pub fn fast_wave_guard(&self, guard: Guard) -> Option<fast::Wave> {
        match self.wave {
            Wave::Ofdm { qam, clip_db, narrow } => Some(fast::Wave::ofdm_grid(qam, Some(clip_db), guard, narrow)),
            Wave::Dsss { .. } | Wave::Mfsk { .. } | Wave::Sofdm { .. } | Wave::Dofdm { .. } => None,
        }
    }

    /// Payload bits each second while the data part of a burst is on the air
    /// (no preamble, no header, no ACK).
    pub fn net_rate(&self, profile: Profile) -> f64 {
        let seconds = match self.wave {
            Wave::Dsss { sf, qpsk } => (self.burst_bits() * sf) as f64 / (profile.chip_rate() * if qpsk { 2.0 } else { 1.0 }),
            Wave::Ofdm { .. } => self.fast_wave().unwrap().ofdm_len(self.burst_bits()) as f64 / decarq_core::FS,
            Wave::Mfsk { .. } => self.mfsk().unwrap().burst_len(self.burst_bits()) as f64 / decarq_core::FS,
            Wave::Sofdm { .. } => self.sofdm().unwrap().burst_len(self.burst_bits()) as f64 / decarq_core::FS,
            Wave::Dofdm { .. } => self.dofdm_guard(Guard::Medium).unwrap().burst_len(self.burst_bits()) as f64 / decarq_core::FS,
        };
        (self.frames * self.frame.payload_bytes() * 8) as f64 / seconds
    }
}

fn preamble(profile: Profile, level: usize) -> Preamble {
    if short_pre(level) { Preamble::short(profile) } else { Preamble::connect(profile) }
}

fn modem(profile: Profile, level: usize, code: u32) -> Dsss {
    let (sf, qpsk) = match levels(profile)[level].wave {
        Wave::Dsss { sf, qpsk } => (sf, qpsk),
        Wave::Ofdm { .. } | Wave::Mfsk { .. } | Wave::Sofdm { .. } | Wave::Dofdm { .. } => (1, false),
    };
    Dsss { pre: preamble(profile, level), sf, qpsk, code }
}

/// Scrambling sequence number of a data burst: 2 bits size class, 1 bit for the
/// ACK that the sender asks for, 5 bits level, 2 bits sequence number, 2 bits
/// repeat number.
/// An OFDM burst also has 2 bits for its guard option (0 = medium, 1 = short,
/// 2 = long).
fn code_of(guard: Guard, class: u8, fast_ack: bool, level: usize, seq: u8, rv: u8) -> u32 {
    guard_field(guard) << 12 | u32::from(class & 3) << 10 | u32::from(fast_ack) << 9 | (level as u32 & 31) << 4 | u32::from(seq & 3) << 2 | u32::from(rv & 3)
}

/// A flutter burst: the tone pattern, the header word and a body of MFSK
/// tones, through the band filter, at the mean power of the other bursts.
pub(crate) fn flutter_burst(profile: Profile, word: u16, body: &[C32]) -> Vec<C32> {
    let narrow = profile == Profile::P500;
    let mut tx = hop::head(narrow, word);
    tx.extend_from_slice(body);
    let scale = 1.0 / (profile.sps() as f32).sqrt();
    let filtered = if narrow { fast::band_filter_narrow(&tx) } else { fast::band_filter(&tx) };
    filtered.iter().map(|v| v * scale).collect()
}

/// An ACK or a turn burst in the tone form (500 profile), through the band
/// filter, at the mean power of the other bursts.
///
/// `short`: the short form (0.85 s in place of 1.71 s).
pub(crate) fn tone_ack_burst(word: u16, short: bool) -> Vec<C32> {
    let scale = 1.0 / (Profile::P500.sps() as f32).sqrt();
    let form = if short { hop::ACK_SHORT } else { hop::ACK_LONG };
    fast::band_filter_narrow(&hop::ack_head(form, word)).iter().map(|v| v * scale).collect()
}

/// The short tone ACK needs this part of the 64 pattern symbols of the data
/// bursts as hits (the mean of the last bursts). Measured in 40 tries each
/// (the test `the_short_ack_is_found`):
///
/// - Hits of 0.93 to 0.96 (4 dB on the fading channels): the short form was found 40 times, as the long one.
/// - Hits of 0.88 to 0.92 (0 dB): 34 to 40 times.
///
/// The SNR reading is not the measure: on a path with a delay of 7 ms it
/// stays at 2.9 dB when the SNR is 10 dB (measured).
const SHORT_ACK_HITS: f32 = 0.93;

/// The receiver saw a repeat of data that it has: its ACK did not get
/// through. It sends the long form for this many good bursts.
const LONG_ACK_BURSTS: u8 = 8;

/// The word of a turn burst in the tone form: bit 13 and the level.
pub(crate) fn turn_word(level: u8) -> u16 {
    1 << 13 | u16::from(level & 31)
}

/// Seconds of an ACK or a turn burst in the tone form.
pub(crate) fn tone_ack_seconds(short: bool) -> f64 {
    if short { hop::ACK_SHORT } else { hop::ACK_LONG }.samples() as f64 / decarq_core::FS
}

/// The header word of a flutter data burst: bit 11 is 0, bit 10 is the long
/// guard, then 3 bits level (from the first MFSK level), 2 bits size class,
/// 1 bit for the ACK that the sender asks for, 2 bits sequence number and 2
/// bits repeat number. Level code 7 is short-symbol OFDM, which has no long
/// guard: there bit 10 tells which of its two levels. Bit 12 is differential
/// OFDM: then the level code is 0 or 1, and bit 10 is the long guard.
fn flutter_word(profile: Profile, long: bool, class: u8, fast_ack: bool, level: usize, seq: u8, rv: u8) -> u16 {
    let (first, diff) = (first_sofdm(profile), first_dofdm(profile));
    let (long, code) = if level >= diff {
        (long, level - diff)
    } else if level >= first {
        (level > first, 7)
    } else {
        (long, level - FIRST_MFSK)
    };
    u16::from(level >= diff) << 12 | u16::from(long) << 10 | (code as u16 & 7) << 7 | u16::from(class & 3) << 5 | u16::from(fast_ack) << 4 | u16::from(seq & 3) << 2 | u16::from(rv & 3)
}

/// A sounding for a burst with the tone pattern, which gives no path profile.
pub(crate) fn hop_sounding(f: &hop::Found, doppler_hz: f32) -> Sounding {
    Sounding {
        origin: f.body,
        offset_hz: 0.0,
        carrier_hz: f.offset_hz,
        snr_db: f.snr_db,
        delay_span_ms: 0.0,
        delay_rms_ms: 0.0,
        doppler_hz,
        quality: f.hits as f32,
        taps: vec![Tap { delay: 0, power: 1.0 }],
        profile: Vec::new(),
        profile_start: 0,
    }
}

fn guard_field(guard: Guard) -> u32 {
    match guard {
        Guard::Medium => 0,
        Guard::Short => 1,
        Guard::Long => 2,
    }
}

fn guard_of(code: u32) -> Guard {
    match code >> 12 & 3 {
        1 => Guard::Short,
        2 => Guard::Long,
        _ => Guard::Medium,
    }
}

/// The delay from the first to the last path within 10 dB of the strongest
/// one, ms. A weaker tap can be a product of the short preamble.
pub fn strong_span_ms(s: &Sounding) -> f32 {
    let top = s.taps.iter().map(|t| t.power).fold(0.0, f32::max);
    let strong = || s.taps.iter().filter(|t| t.power >= 0.1 * top).map(|t| t.delay);
    (strong().max().unwrap_or(0) - strong().min().unwrap_or(0)) as f32 / decarq_core::FS as f32 * 1e3
}

/// The sender goes to the long guard above this delay span, and back to the
/// medium guard below the second figure (draft; the medium guard holds 3.5 ms).
const LONG_ON_MS: f32 = 3.0;
const LONG_OFF_MS: f32 = 2.5;
/// The sender goes to the short guard above this Doppler spread when the delay
/// span is below `SHORT_SPAN_MS` and the SNR is above `SHORT_SNR_DB` (draft).
/// Measured on two paths, 0.5 ms, 5 Hz: the short guard gives 25 % more at
/// 20 and 26 dB, and 10 to 20 % less at 8 and 14 dB.
/// The figures are those of the sounding, which reads low on that channel
/// (measured medians: 3.0 Hz for 5 Hz, and 17 dB at 20 dB). It reads 0.4 Hz on
/// the mid-latitude moderate channel and 1.2 Hz on the low-latitude moderate one.
const SHORT_ON_HZ: f32 = 2.2;
const SHORT_OFF_HZ: f32 = 1.7;
const SHORT_SPAN_MS: f32 = 1.0;
const SHORT_SNR_DB: f32 = 15.0;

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

/// What the ACK burst carries: 13 bits.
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

/// Chips of the pilot in the robust ACK (1.0 s) and in the fast ACK (0.26 s; in
/// the 500 profile 0.32 s).
/// Measured on the fading channels: 4096 chips for the robust ACK gave less
/// throughput than 2048 (DESIGN.md section 6).
fn ack_chips(profile: Profile, fast: bool) -> usize {
    match (profile == Profile::P500, fast) {
        (false, true) => 512,
        (false, false) => 2048,
        (true, true) => 128,
        (true, false) => 384,
    }
}

/// Probability that noise gives an ACK (draft).
const ACK_P_FALSE: f64 = 1e-9;

fn ack_preamble(profile: Profile, fast: bool) -> Preamble {
    if fast { Preamble::short(profile) } else { Preamble::connect(profile) }
}

/// Which of `codes` an ACK or a turn burst has. On a channel that changes
/// fast the long blocks find nothing: the short blocks then get a try.
pub fn ack_code(pre: &Preamble, mf: &[C32], s: &Sounding, codes: &[u32], fast: bool, flutter: bool) -> Option<u32> {
    detect(pre, mf, s, codes, ack_chips(pre.profile, fast), ACK_P_FALSE)
        .or_else(|| if flutter { detect_moved(pre, mf, s, codes, ack_chips(pre.profile, fast), ACK_P_FALSE).map(|x| x.0) } else { None })
}

/// As `detect` with the short blocks, for a channel that changes fast. There
/// the sounding can have the start of the burst wrong by some periods of the
/// preamble code: it finds the end of the preamble from the sign changes
/// between periods of 31.5 ms, and the channel does not hold still that long
/// (measured on the 25 Hz flutter channel: about half of the bursts). So this
/// tries the periods near the start: the first 512 chips find the period, then
/// all chips make the decision. Gives the sounding with the start that fits.
/// A burst of another kind in the window (MFSK tones) is not noise, and the
/// false-alarm limit of `detect_block` does not hold for it (measured: false
/// turn bursts on the 7 ms, 30 Hz channel). All sequence numbers then score
/// alike, so the best one must also be `MOVED_RATIO` above the second one.
pub(crate) fn detect_moved(pre: &Preamble, mf: &[C32], s: &Sounding, codes: &[u32], chips: usize, p_false: f64) -> Option<(u32, Sounding)> {
    let period = (pre.code_len() * pre.profile.sps()) as isize;
    let reach = (pre.periods() / 2).min(12) as isize;
    let moved = |k: isize| -> Option<Sounding> {
        let mut m = s.clone();
        m.origin = usize::try_from(s.origin as isize + k * period).ok()?;
        Some(m)
    };
    // How far the best sequence number is above the second best, at each period.
    let best = (-reach..=reach)
        .filter_map(|k| {
            let m = moved(k)?;
            let (scores, _) = decarq_phy::dsss::scores_block(pre, mf, &m, codes, chips.min(512), BLOCK_FAST)?;
            Some((scores[0].0 / scores.get(1).map_or(1e-30, |x| x.0.max(1e-30)), m))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))?;
    let code = detect_block(pre, mf, &best.1, codes, chips, p_false, BLOCK_FAST)?;
    let (scores, _) = decarq_phy::dsss::scores_block(pre, mf, &best.1, codes, chips, BLOCK_FAST)?;
    let clear = scores.get(1).is_none_or(|second| scores[0].0 >= MOVED_RATIO * second.0);
    clear.then_some((code, best.1))
}

/// Draft. A pilot at 0 dB in a block of 16 chips gives a ratio of about 2.
const MOVED_RATIO: f32 = 1.5;

/// The ACK has no coded frame. It is a preamble and a pilot at full power, and
/// the number of the scrambling sequence is the message: one of 2048 for each
/// class. A fade or a fast channel hurts it less than a frame, because the
/// receiver adds block powers and needs no channel estimate.
impl Ack {
    fn code(&self, fast: bool) -> u32 {
        ACK_CODE
            + (u32::from(fast) << 13 | u32::from(self.turn) << 12 | u32::from(self.expect & 3) << 10 | u32::from(self.got_level & 31) << 5 | u32::from(self.level & 31))
    }

    /// All sequence numbers of one ACK class.
    pub fn codes(profile: Profile, fast: bool) -> Vec<u32> {
        // Only the numbers with levels that exist: a shorter list is less work
        // and gives fewer false ACKs.
        let base = ACK_CODE + u32::from(fast) * ACK_SPAN;
        let n = levels(profile).len() as u32;
        (base..base + ACK_SPAN).filter(|c| (c & 31) < n && (c >> 5 & 31) < n).collect()
    }

    pub fn from_code(code: u32) -> Ack {
        Ack { turn: code >> 12 & 1 != 0, expect: (code >> 10 & 3) as u8, got_level: (code >> 5 & 31) as u8, level: (code & 31) as u8 }
    }

    pub fn burst(&self, profile: Profile, fast: bool) -> Vec<C32> {
        tone(&ack_preamble(profile, fast), self.code(fast), ack_chips(profile, fast))
    }

    /// The ACK for a channel that changes fast, in the 500 profile: a tone
    /// pattern and a word (`hop::ack_head`). The word is the low 13 bits of
    /// the sequence number of the coherent ACK; bit 13 is 0.
    pub fn tone_burst(&self, short: bool) -> Vec<C32> {
        tone_ack_burst((self.code(false) & 0x1FFF) as u16, short)
    }

    /// The ACK of a word that `hop::find` gave with `ack` set.
    pub fn from_tone_word(word: u16) -> Option<Ack> {
        let a = Ack::from_code(u32::from(word));
        let n = NARROW_LEVELS.len() as u8;
        (word >> 13 == 0 && a.level < n && a.got_level < n).then_some(a)
    }

    /// As [`Ack::receive`], for the tone form.
    pub fn receive_tone(rx: &[C32]) -> Option<(Ack, hop::Found)> {
        let f = hop::find(true, rx).ok().filter(|f| f.ack)?;
        Some((Ack::from_tone_word(f.word)?, f))
    }

    /// The ACK and the SNR at which it came in. `found` tells if the preamble
    /// was there.
    pub fn receive(profile: Profile, rx: &[C32], fast: bool, flutter: bool, found: &mut Option<Sounding>) -> Option<(Ack, f32)> {
        let pre = ack_preamble(profile, fast);
        let (mf, s) = acquire(&pre, rx)?;
        *found = Some(s.clone());
        let code = ack_code(&pre, &mf, &s, &Ack::codes(profile, fast), fast, flutter)?;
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
    /// The length step of the DSSS and OFDM-S bursts: 0 to 2 for one to three times the
    /// frames of the level. `good` counts the first bursts that were right
    /// in sequence since the last step.
    long: u8,
    good: u8,
    /// How many times the frames of its level the last confirmed burst had.
    pub units: u32,
    /// A burst of the present sequence number went out.
    sent: bool,
    /// The whole code of each frame of the present sequence number.
    codes: Vec<Vec<u8>>,
    /// Bytes that the receiver confirmed.
    pub delivered_bytes: usize,
    pub bursts: usize,
    pub repeats: usize,
    pub lost_acks: usize,
    /// The guard option of the OFDM bursts.
    pub guard: Guard,
    /// `Some`: the guard option stays (for measurements).
    pub fixed_guard: Option<Guard>,
    /// Smoothed delay span (ms) and Doppler spread (Hz) of the bursts from
    /// the other station. The path is the same in the two directions.
    span_ms: f32,
    doppler_hz: f32,
    heard_snr_db: f32,
    /// 500 profile: the delay span from the tone ACKs, ms.
    tone_span_ms: f32,
    /// 500 profile: bursts in sequence at a short-symbol OFDM level that did
    /// not get through, and the bursts for which those levels stay off.
    sofdm_misses: u8,
    sofdm_off: u16,
    /// The same for the differential OFDM levels, and the length of the next
    /// time off.
    dofdm_misses: u8,
    dofdm_off: u16,
    dofdm_ban: u16,
    /// The level of the last burst that was not differential OFDM.
    before_dofdm: usize,
}

impl Sender {
    pub fn new(profile: Profile, level: usize) -> Sender {
        Sender {
            profile,
            level,
            max_level: NO_LIMIT,
            guard: if profile == Profile::P500 { Guard::Long } else { Guard::Medium },
            fixed_guard: None,
            span_ms: f32::NAN,
            doppler_hz: f32::NAN,
            heard_snr_db: f32::NAN,
            tone_span_ms: f32::NAN,
            sofdm_misses: 0,
            sofdm_off: 0,
            dofdm_misses: 0,
            dofdm_off: 0,
            dofdm_ban: DOFDM_OFF_BURSTS,
            before_dofdm: FIRST_MFSK,
            seq: 0,
            rv: 0,
            misses: 0,
            fast_ack: false,
            queue: Vec::new(),
            framed: [None; LEVELS.len()],
            class: 0,
            long: 0,
            good: 0,
            units: 1,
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

    /// The sounding of a burst from the other station. It selects the guard
    /// option of the OFDM bursts. The Doppler figure of one preamble has a
    /// large scatter, so the smoothing is slow.
    pub fn note_channel(&mut self, s: &Sounding, short: bool) {
        let mix = |old: f32, new: f32| if old.is_nan() { new } else { 0.5 * old + 0.5 * new };
        self.span_ms = mix(self.span_ms, strong_span_ms(s));
        self.heard_snr_db = mix(self.heard_snr_db, s.snr_db);
        let _ = short;
        self.doppler_hz = if self.doppler_hz.is_nan() { s.doppler_hz } else { 0.75 * self.doppler_hz + 0.25 * s.doppler_hz };
        self.select_guard();
    }

    /// The guard option for the channel figures that the sender has.
    fn select_guard(&mut self) {
        let fast = self.span_ms < SHORT_SPAN_MS && self.heard_snr_db > SHORT_SNR_DB;
        self.guard = match self.guard {
            _ if self.fixed_guard.is_some() => self.fixed_guard.unwrap(),
            // The 500 profile: the long guard has the most carriers (21 x 23.4
            // Hz). It was better than the medium guard on each channel tried
            // (measured, `mm`, `md`, `nvis` and `lm` at 12 and 24 dB).
            _ if self.profile == Profile::P500 => Guard::Long,
            Guard::Long if self.span_ms > LONG_OFF_MS => Guard::Long,
            _ if self.span_ms > LONG_ON_MS => Guard::Long,
            Guard::Short if self.doppler_hz > SHORT_OFF_HZ && fast => Guard::Short,
            _ if self.doppler_hz > SHORT_ON_HZ && fast => Guard::Short,
            _ => Guard::Medium,
        };
    }

    /// 500 profile: the delay span that a tone ACK or a tone turn burst gave.
    pub fn note_tone_span(&mut self, span_ms: f32) {
        self.tone_span_ms = if self.tone_span_ms.is_nan() { span_ms } else { 0.5 * self.tone_span_ms + 0.5 * span_ms };
    }

    /// 500 profile: a burst at a short-symbol OFDM level got through or not.
    /// The delay span from the tones reads 0 ms for a second path at 2 ms
    /// (measured), and three carriers cannot use such a channel. So after
    /// `SOFDM_MISSES` bursts with no success, the sender stays at MFSK for
    /// `SOFDM_OFF_BURSTS` bursts. Gives true when the level changed.
    ///
    /// A differential OFDM level has the same rule in the two profiles, with
    /// a time off that grows (`DOFDM_OFF_BURSTS`).
    fn note_sofdm(&mut self, through: bool) -> bool {
        if self.level >= first_dofdm(self.profile) {
            if through {
                (self.dofdm_misses, self.dofdm_ban) = (0, DOFDM_OFF_BURSTS);
                return false;
            }
            self.dofdm_misses += 1;
            if self.dofdm_misses < DOFDM_MISSES {
                return false;
            }
            (self.dofdm_misses, self.dofdm_off) = (0, self.dofdm_ban);
            self.dofdm_ban = (2 * self.dofdm_ban).min(DOFDM_OFF_MAX);
            // A link that came from a coherent level goes back there: an
            // MFSK burst tells the receiver to stay with the flutter levels.
            self.level = if self.before_dofdm < FIRST_MFSK { self.before_dofdm } else { self.fit(self.level) };
            return true;
        }
        if self.profile != Profile::P500 || self.level < first_sofdm(self.profile) {
            return false;
        }
        self.sofdm_misses = if through { 0 } else { self.sofdm_misses + 1 };
        if self.sofdm_misses < SOFDM_MISSES {
            return false;
        }
        self.sofdm_misses = 0;
        self.sofdm_off = SOFDM_OFF_BURSTS;
        self.level = self.fit(self.level);
        true
    }

    /// The channel figures of an earlier sender (a connect starts a new one).
    pub fn keep_channel(&mut self, old: &Sender) {
        if old.span_ms.is_nan() {
            self.fixed_guard = old.fixed_guard;
            return;
        }
        (self.guard, self.fixed_guard, self.span_ms, self.doppler_hz, self.heard_snr_db) = (old.guard, old.fixed_guard, old.span_ms, old.doppler_hz, old.heard_snr_db);
        // The earlier sender can be of the other width, and the guard rule
        // is not the same there. A link of the 500 profile with tone ACKs
        // gets no sounding, so the medium guard of a 2400 Hz link stayed for
        // the full link (seen by Arclamp in the test window: 500 Hz, OFDM
        // 64QAM, "guard medium, 4 ms").
        self.select_guard();
    }

    /// The level of the flutter family for a level that the receiver asked
    /// for. The receiver asks by SNR; the sender knows which waveforms the
    /// channel permits. So the answer is the fastest level that needs no more
    /// SNR than the level asked for, from these:
    ///
    /// - The MFSK levels.
    /// - The short-symbol OFDM levels, if the delay span is short.
    /// - The differential OFDM levels, if they are not off after lost bursts.
    fn fit(&self, level: usize) -> usize {
        if level < FIRST_MFSK {
            return level;
        }
        let sofdm_ok = if self.profile == Profile::P500 {
            // The 500 profile has the long guard at all times, and a tone ACK
            // gives no path profile.
            self.tone_span_ms <= NARROW_SOFDM_SPAN_MS && self.sofdm_off == 0
        } else {
            self.span_ms <= SOFDM_SPAN_MS && self.fixed_guard.unwrap_or(self.guard) != Guard::Long
        };
        // NaN: no sounding yet, or the 500 profile, where a tone ACK gives none.
        let (first, diff) = (first_sofdm(self.profile), first_dofdm(self.profile));
        // 2400 profile: only when the receiver asks for such a level. It
        // asks on a channel of about 10 Hz; on the 25 Hz channel a try at
        // each chance cost 10 % of the throughput (measured).
        let dofdm_ok = self.dofdm_off == 0 && (self.profile == Profile::P500 || (level >= diff && (self.doppler_hz.is_nan() || self.doppler_hz <= DOFDM_MAX_HZ)));
        let set = levels(self.profile);
        // The operator's limit is a rate.
        let top = rate_of(self.profile, if self.max_level < set.len() { self.max_level } else { NO_LIMIT });
        let rate = |l: usize| rate_of(self.profile, l);
        (FIRST_MFSK..set.len())
            .filter(|&l| set[l].snr_db <= set[level].snr_db && rate(l) <= top)
            .filter(|&l| l < first || if l < diff { sofdm_ok } else { dofdm_ok })
            .max_by(|&a, &b| rate(a).total_cmp(&rate(b)))
            .unwrap_or(FIRST_MFSK)
    }

    /// The sender is at an MFSK level: the channel changes fast.
    pub fn flutter(&self) -> bool {
        self.level >= FIRST_MFSK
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
            self.level = self.fit(cap(level, self.max_level, self.profile));
        }
    }

    /// A burst was not right: the next sequence number is a step shorter
    /// than the burst that went out.
    fn shorter(&mut self) {
        let step = (long_factor_guard(self.profile, self.level, self.tone_guard()) - 1) as u8;
        self.long = self.long.min(step).saturating_sub(1);
        self.good = 0;
    }

    pub fn repeat(&self) -> u8 {
        self.rv
    }

    /// The guard of the next burst at the present level.
    fn tone_guard(&self) -> Guard {
        match levels(self.profile)[self.level].wave {
            Wave::Ofdm { .. } => self.fixed_guard.unwrap_or(self.guard),
            // MFSK has the medium and the long guard only.
            Wave::Mfsk { .. } | Wave::Dofdm { narrow: false } if self.fixed_guard.unwrap_or(self.guard) == Guard::Long => Guard::Long,
            _ => Guard::Medium,
        }
    }

    /// Frames at the present level, from the front of the queue. A burst that
    /// the queue cannot fill starts with a 16-bit byte count, and it is as short
    /// as its size class permits. The sender frames a sequence number the same
    /// way each time at one level: the receiver adds the soft bits of all bursts
    /// of one level.
    fn load(&mut self) {
        let l = &levels(self.profile)[self.level];
        let size = l.frame.payload_bytes();
        let waiting = self.queue.len();
        let most = (usize::from(self.long) + 1).min(long_factor_guard(self.profile, self.level, self.tone_guard()));
        let (count, class) = *self.framed[self.level].get_or_insert_with(|| {
            // A long burst is always full.
            if let Some(x) = (2..=most).rev().find(|&x| waiting >= x * l.frames * size) {
                return (x * l.frames * size, x as u8);
            }
            if waiting >= l.frames * size {
                return (l.frames * size, 0);
            }
            if long_wave(l.wave) {
                return (waiting.min(l.frames * size - 2), 1);
            }
            let class = (1..=3).find(|&c| waiting + 2 <= frames_of(l, c) * size).unwrap_or(3);
            (waiting.min(frames_of(l, class) * size - 2), class)
        });
        let room = frames_of(l, class) * size;
        let mut bytes = Vec::with_capacity(room);
        if counted(l, class) {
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
        if self.level < first_dofdm(self.profile) {
            self.before_dofdm = self.level;
        }
        if !self.sent {
            self.framed = [None; LEVELS.len()];
            self.load();
            self.sent = true;
        }
        let l = &levels(self.profile)[self.level];
        // The waits before a new try of a short-symbol or a differential
        // level are counts of usual bursts: a long burst counts as two or
        // three. With one count for each burst, the long MFSK bursts made
        // the wait two times as long (measured: 144 to 107 bit/s on the
        // 500 Hz `flutter` channel at 2 dB, mean of 3 runs).
        let units = (self.codes.len() / l.frames).max(1) as u16;
        self.sofdm_off = self.sofdm_off.saturating_sub(units);
        self.dofdm_off = self.dofdm_off.saturating_sub(units);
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
        let mut guard = self.tone_guard();
        // A long burst that the sender framed for the medium guard keeps that
        // guard: with the long guard it would be longer than `MAX_LONG_S`.
        if long_wave(l.wave) && self.class >= 2 && long_factor_guard(self.profile, self.level, guard) < usize::from(self.class) {
            guard = Guard::Medium;
        }
        let code = code_of(guard, self.class, self.fast_ack, self.level, self.seq, self.rv);
        if let Some(m) = l.mfsk_guard(guard) {
            let word = flutter_word(self.profile, guard == Guard::Long, self.class, self.fast_ack, self.level, self.seq, self.rv);
            return flutter_burst(self.profile, word, &m.modulate(&mixed));
        }
        if let Some(m) = l.sofdm() {
            let word = flutter_word(self.profile, false, self.class, self.fast_ack, self.level, self.seq, self.rv);
            return flutter_burst(self.profile, word, &m.modulate(&mixed));
        }
        if let Some(m) = l.dofdm_guard(guard) {
            let word = flutter_word(self.profile, guard == Guard::Long, self.class, self.fast_ack, self.level, self.seq, self.rv);
            return flutter_burst(self.profile, word, &m.modulate(&mixed));
        }
        match l.fast_wave_guard(guard) {
            None => modem(self.profile, self.level, code).modulate(&mixed),
            Some(wave) => {
                // Preamble and header, then the OFDM symbols at the same mean power.
                let mut tx = tone(&preamble(self.profile, self.level), code, header_chips(self.profile));
                let scale = 1.0 / (self.profile.sps() as f32).sqrt();
                tx.extend(wave.modulate(&mixed).iter().map(|v| v * scale));
                tx
            }
        }
    }

    /// The answer to the last burst with the SNR at which it came in, or `None`
    /// when no ACK came. Gives true when the ACK confirmed the burst.
    pub fn on_ack(&mut self, ack: Option<(Ack, f32)>, fixed_level: bool) -> bool {
        // An ACK that confirms the burst at a level where the sender did not
        // frame it is a decode error: it is no ACK. Before, the sender went
        // to the next sequence number with no bytes taken from the queue,
        // and the receiver got those bytes two times (measured: 2 of 18
        // sessions on the 30 Hz channel `hd` at 8 dB had 124 or 248 bytes
        // more than the sender gave).
        let ack = ack.filter(|(a, _)| !(self.sent && a.expect == (self.seq + 1) & 3 && self.framed[usize::from(a.got_level).min(LEVELS.len() - 1)].is_none()));
        // A strong ACK: ask for the fast one. No ACK: back to the robust one.
        self.fast_ack = ack.is_some_and(|(_, snr)| snr >= FAST_ACK_SNR_DB);
        match ack.map(|a| a.0) {
            Some(a) if self.sent && a.expect == (self.seq + 1) & 3 => {
                // The bytes of the burst at the level that got through.
                let count = self.framed[usize::from(a.got_level).min(LEVELS.len() - 1)].map_or(0, |x| x.0);
                self.queue.drain(..count);
                self.delivered_bytes += count;
                let l = &levels(self.profile)[usize::from(a.got_level).min(levels(self.profile).len() - 1)];
                self.units = self.framed[usize::from(a.got_level).min(LEVELS.len() - 1)].map_or(1, |x| (frames_of(l, x.1) / l.frames).max(1) as u32);
                if self.rv == 0 {
                    self.good += 1;
                    if self.good >= LONG_AFTER {
                        self.long = (self.long + 1).min(2);
                        self.good = 0;
                    }
                }
                self.note_sofdm(true);
                self.seq = a.expect;
                self.misses = 0;
                self.sent = false;
                self.rv = 0;
                self.codes.clear();
                if !fixed_level {
                    self.level = self.fit(cap(usize::from(a.level), self.max_level, self.profile));
                }
                true
            }
            Some(a) => {
                // Not through yet: the next code bits. After four bursts of one
                // sequence number, start it again at the level the receiver wants.
                self.misses = 0;
                self.rv += 1;
                self.shorter();
                if !fixed_level && self.note_sofdm(false) {
                    self.load();
                    return false;
                }
                // A change of family goes at once: more bursts of the wrong
                // family add nothing.
                let family = (usize::from(a.level) >= FIRST_MFSK) != (self.level >= FIRST_MFSK);
                let want = self.fit(cap(usize::from(a.level), self.max_level, self.profile));
                if (self.rv >= 4 || family) && !fixed_level && want != self.level {
                    self.level = want;
                    self.load();
                }
                false
            }
            None => {
                self.lost_acks += 1;
                self.misses += 1;
                self.rv += 1;
                self.shorter();
                if !fixed_level && self.note_sofdm(false) {
                    self.misses = 0;
                    self.load();
                    return false;
                }
                // Three cycles with no answer (Arclamp: then go to MFSK). A
                // coherent level in the SNR range of MFSK goes to the lowest
                // MFSK level. A level below that range goes one level down.
                // The lowest MFSK level goes to the lowest level of all.
                let narrow = self.profile == Profile::P500;
                if self.misses >= 3 && !fixed_level && (self.level > 0 || narrow) {
                    self.level = match self.level {
                        // 500 profile: the lowest level has code periods of
                        // 77 ms, and a flutter path gives it no burst at all.
                        0 => FIRST_MFSK,
                        FIRST_MFSK => 0,
                        // 500 profile: lost ACKs are no sign of a fast channel
                        // there, and the way back up from MFSK is long (15 to
                        // 20 % less on the 1 Hz channels, measured). Go to
                        // the fastest level with the robust preamble.
                        l if narrow && (FIRST_SHORT..FIRST_MFSK).contains(&l) => FIRST_SHORT - 1,
                        l if (MFSK_FROM_LEVEL..FIRST_MFSK).contains(&l) => FIRST_MFSK,
                        l => l - 1,
                    };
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
    // The delay span of the same taps, with a margin, inside the guard.
    let span_ms = (strong_span_ms(s) + 0.5).min(wave.guard.guard_ms() - 0.5);
    let head = (pre.chip_count() + header_chips(pre.profile)) * sps + 2 * decarq_phy::pulse::SPAN * sps;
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

/// The scrambling sequences of the data bursts after a preamble of one class.
/// `kind`: 0 = DSSS, 1 = OFDM, 2 = MFSK.
fn data_codes(profile: Profile, short: bool, kind: u8) -> Vec<u32> {
    let set = (0..levels(profile).len()).filter(move |&l| {
        short_pre(l) == short
            && kind
                == match levels(profile)[l].wave {
                    Wave::Dsss { .. } => 0,
                    Wave::Ofdm { .. } => 1,
                    Wave::Mfsk { .. } | Wave::Sofdm { .. } | Wave::Dofdm { .. } => 2,
                }
    });
    // Only an OFDM burst has a guard field.
    let guards = if kind == 1 { 3u32 } else { 1 };
    (0..guards).flat_map(|g| (0u32..8).flat_map(move |f| (0..16).map(move |x| g << 12 | f << 9 | x))).flat_map(|c| set.clone().map(move |l| c | (l as u32) << 4)).collect()
}

/// The most code bits, up to `total`, whose samples `len` gives are not more
/// than `have`. `len` grows with the bits.
fn bits_in(total: usize, have: usize, len: impl Fn(usize) -> usize) -> usize {
    let (mut lo, mut hi) = (0, total);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if len(mid) <= have { lo = mid } else { hi = mid - 1 }
    }
    lo
}

/// A data burst that is still coming in, for a display: its mode from the
/// header, and the equalised symbols of the part that is in.
#[derive(Clone, Debug)]
pub struct Live {
    pub profile: Profile,
    pub level: usize,
    pub guard: Guard,
    pub frames: usize,
    pub repeat: u8,
    pub points: Vec<C32>,
    /// Code bits that are in, and code bits in the burst.
    pub bits: (usize, usize),
}

/// What the receiver measured on the last data burst, for a display.
#[derive(Clone, Debug, Default)]
pub struct DataReport {
    /// The level counts in the table of this profile.
    pub profile: Profile,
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
    /// The guard option of an OFDM or MFSK burst.
    pub guard: Option<Guard>,
    /// DSSS: chips in each point, when the points are blocks with the data
    /// removed (see [`dsss_blocks`]); 0 for one point per symbol.
    pub block_chips: usize,
}

/// Chips in a block of the DSSS data view (Arclamp picked this view: "add the
/// 64-chip block view for DSSS data").
pub const DSSS_BLOCK_CHIPS: usize = 64;

/// The DSSS data view: each despread symbol times the conjugate of the symbol
/// that was sent (from the frames that decoded), then the mean of `per`
/// symbols. All points then sit near +1, with the despread gain of the whole
/// block. `sign` gives the sent sign of each soft bit; `None` for a frame that
/// did not decode, whose symbols stay out.
fn dsss_blocks(points: &[C32], sign: &[Option<f32>], qpsk: bool, per: usize) -> Vec<C32> {
    let mut out = Vec::new();
    let (mut acc, mut n) = (C32::ZERO, 0usize);
    for (m, z) in points.iter().enumerate() {
        let sent = if qpsk {
            match (sign.get(2 * m).copied().flatten(), sign.get(2 * m + 1).copied().flatten()) {
                (Some(a), Some(b)) => C32::new(a, b) * std::f32::consts::FRAC_1_SQRT_2,
                _ => continue,
            }
        } else {
            match sign.get(m).copied().flatten() {
                Some(a) => C32::new(a, 0.0),
                None => continue,
            }
        };
        acc += z * sent.conj() / sent.norm_sqr();
        n += 1;
        if n == per {
            out.push(acc / n as f32);
            (acc, n) = (C32::ZERO, 0);
        }
    }
    out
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
    /// The channel changes too fast for the coherent levels.
    flutter: bool,
    /// Smoothed Doppler spread of the long preambles, Hz.
    doppler_hz: f32,
    /// Coherent bursts in sequence that the receiver could not read.
    misses: u8,
    /// Data bursts for which the MFSK family stays, whatever the Doppler
    /// reading is.
    hold: u8,
    /// Good bursts to go before the tone ACK can have the short form again.
    long_acks: u8,
    /// 2400 profile, about 10 Hz: the mean delivered rate of the coherent
    /// levels and of the flutter levels (bit/s while the data is on the
    /// air), and the family in use: true = the flutter levels.
    coh_rate: f32,
    coh_n: u16,
    /// The part of the coherent bursts that did not get through.
    coh_lost: f32,
    alt_rate: f32,
    mid: bool,
    /// A differential OFDM burst came through in this try; bursts to the
    /// next try; the wait after a try with no success.
    mid_good: bool,
    mid_wait: u16,
    mid_next: u16,
    /// The SNR that the differential OFDM receiver read in the last bursts.
    d_snr: f32,
    /// The part of the pattern symbols of the last flutter bursts that were hits.
    tone_hits: f32,
    /// Doppler spread from the tones of the last MFSK burst, Hz.
    fade_hz: f32,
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
    /// 500 profile: the level of the last coherent burst, and if the tones of
    /// an MFSK burst showed a fast channel since the flutter family came on.
    coherent_level: usize,
    tones_fast: bool,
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
            max_level: NO_LIMIT,
            flutter: false,
            doppler_hz: f32::NAN,
            misses: 0,
            hold: 0,
            long_acks: 0,
            coh_rate: f32::NAN,
            coh_n: 0,
            coh_lost: 0.0,
            alt_rate: f32::NAN,
            mid: false,
            mid_good: false,
            mid_wait: 0,
            mid_next: DOFDM_OFF_BURSTS / 2,
            d_snr: f32::NAN,
            tone_hits: 0.0,
            fade_hz: 0.0,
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
            coherent_level: 0,
            tones_fast: false,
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
        let narrow = self.profile == Profile::P500;
        if self.flutter || self.mid || flutter_limit(self.max_level, self.profile) {
            let set = levels(self.profile);
            // 500 profile: the sounding of a coherent burst can read a fast
            // channel where there is none (measured on the 1.5 Hz channel
            // `lm`: median 1.4 Hz, but some readings above the limit). So
            // the short-symbol OFDM levels wait for an MFSK burst whose tones
            // show a fast channel. The operator's limit needs no such proof.
            let top = if narrow && !self.tones_fast && !flutter_limit(self.max_level, self.profile) { first_sofdm(self.profile) } else { set.len() };
            // The level that needs the most SNR, of those that the SNR
            // permits: it tells the sender the SNR, and the sender selects
            // the waveform.
            // 2400 profile: not a differential OFDM level here. The sender
            // takes such a request as the wish for these levels, and on the
            // 30 Hz channel they fail.
            let top_snr = if narrow { top } else { top.min(first_dofdm(self.profile)) };
            let by_snr = (FIRST_MFSK..top_snr).filter(|&l| set[l].snr_db <= snr).max_by(|&a, &b| set[a].snr_db.total_cmp(&set[b].snr_db)).unwrap_or(FIRST_MFSK);
            // Differential OFDM in use, or wanted on a channel of about
            // 10 Hz: its own receiver gives the SNR for the level.
            let diff = self.last_level >= first_dofdm(self.profile) && !self.d_snr.is_nan() && top == set.len();
            let by_snr = if (self.mid && !self.flutter) || diff { self.dofdm_level() } else { by_snr };
            return cap(by_snr, self.max_level, self.profile) as u8;
        }
        let by_snr = levels(self.profile)[..FIRST_MFSK].iter().rposition(|l| l.snr_db <= snr).unwrap_or(0);
        // Among the OFDM levels, go up one level at a time: the SNR figure of a
        // burst with a hard clip does not reach far up. From an MFSK level, start
        // not above the first OFDM level.
        // 500 profile: a link that leaves the MFSK levels goes back to its last
        // coherent level. The way up from the first OFDM level cost 15 to 20 %
        // on the 1 Hz channels (measured).
        let from_mfsk = if narrow { self.coherent_level.max(FIRST_OFDM - 1) } else { FIRST_OFDM - 1 };
        let last = if self.last_level >= FIRST_MFSK { from_mfsk } else { self.last_level };
        cap(if last + 1 >= FIRST_OFDM { by_snr.min(last + 1) } else { by_snr }, self.max_level, self.profile) as u8
    }

    /// The burst that it waits for has the short preamble.
    pub fn expects_short(&self) -> bool {
        short_pre(usize::from(self.want_level())) && !self.snr_db.is_nan()
    }

    /// The ACK for the present state.
    pub fn reply(&self) -> Ack {
        // 500 profile, before the first burst that it can read: on a channel
        // that changes fast, the lowest coherent level gives no burst at all.
        let first = if self.profile == Profile::P500 && self.flutter { FIRST_MFSK as u8 } else { 0 };
        let level = if self.snr_db.is_nan() { first } else { self.want_level() };
        Ack { expect: self.expect, level, got_level: self.got_level, turn: false }
    }

    /// The smoothed SNR of the other station, and the level of its last burst.
    pub fn snr_db(&self) -> f32 {
        self.snr_db
    }

    pub fn last_level(&self) -> usize {
        self.last_level
    }

    /// The Doppler spread that a long preamble of the other station shows.
    /// A short preamble does not measure it.
    pub fn note_doppler(&mut self, doppler_hz: f32) {
        self.doppler_hz = if self.doppler_hz.is_nan() { doppler_hz } else { 0.5 * self.doppler_hz + 0.5 * doppler_hz };
        // A link that went to MFSK after misses stays there while the spread
        // is above the lower figure.
        let (on, off, _) = flutter_limits(self.profile);
        let was = self.flutter;
        self.flutter = self.hold > 0 || self.doppler_hz > if self.flutter { off } else { on };
        // 500 profile: the off limit is above the on limit, so the family
        // must stay until the tones of an MFSK burst give their reading.
        if self.profile == Profile::P500 && self.flutter && !was {
            self.hold = 1;
        }
        if !self.flutter {
            self.tones_fast = false;
        }
    }

    /// A burst that the receiver found but could not read. Two of them in
    /// sequence on a channel with some Doppler spread: go to the MFSK levels
    /// (draft). One sounding can read the spread too low (measured on the
    /// 25 Hz flutter channel: 11 to 19 Hz), and the link then stays at a
    /// coherent level that cannot work.
    pub fn note_miss(&mut self) {
        self.not_identified += 1;
        self.miss();
    }

    /// As `note_miss`, for a burst that the receiver read but did not decode.
    fn miss(&mut self) {
        self.misses = self.misses.saturating_add(1);
        if self.misses >= 2 && self.doppler_hz > flutter_limits(self.profile).2 {
            self.flutter = true;
        }
    }

    /// The other station went to MFSK: its coherent bursts got no answer, or
    /// the connect needed the MFSK control burst. The receiver asks for the
    /// MFSK levels for the next `FLUTTER_HOLD` data bursts at least.
    pub fn force_flutter(&mut self) {
        self.flutter = true;
        // 500 profile: a burst is about two times as long, so half the count.
        self.hold = if self.profile == Profile::P500 { FLUTTER_HOLD / 2 } else { FLUTTER_HOLD };
    }

    /// Doppler spread from the tones of the last MFSK burst, Hz.
    pub fn fade_hz(&self) -> f32 {
        self.fade_hz
    }

    /// The receiver asks for the MFSK levels.
    pub fn flutter(&self) -> bool {
        self.flutter
    }

    /// The differential OFDM level to ask for, from the reading of its own
    /// receiver. Before the first burst: the first level.
    fn dofdm_level(&self) -> usize {
        let first = first_dofdm(self.profile);
        let limit = if self.last_level > first { DOFDM_DOWN_DB } else { DOFDM_UP_DB };
        first + usize::from(self.d_snr >= limit)
    }

    /// A data burst at `level` came in; `through`: all of its frames are
    /// right now. Keeps the mean delivered rate of each family, and selects
    /// the family on a channel of about 10 Hz (`MID_DOPPLER_HZ`).
    ///
    /// The SNR of the coherent preamble is no measure for the differential
    /// OFDM levels: on the 10 Hz, 6 ms channel at 18 dB it reads 2 to 7 dB
    /// (measured). So the receiver tries them. A try with no burst through
    /// makes the time to the next try two times as long.
    fn note_rate(&mut self, level: usize, through: bool) {
        if self.profile == Profile::P500 {
            return;
        }
        let sample = if through { rate_of(self.profile, level) as f32 } else { 0.0 };
        let top = rate_of(self.profile, levels(self.profile).len() - 1) as f32;
        self.mid_wait = self.mid_wait.saturating_sub(1);
        if level < FIRST_MFSK {
            // The first levels of a link are below the level for the
            // channel: they tell nothing. The figures are the plain mean of
            // the first bursts, then a slow mean.
            if level >= MID_FROM_LEVEL {
                self.coh_n = self.coh_n.saturating_add(1);
                let w = (1.0 / f32::from(self.coh_n)).max(MID_WEIGHT_COHERENT);
                let lost = if through { 0.0 } else { 1.0 };
                self.coh_rate = if self.coh_rate.is_nan() { sample } else { self.coh_rate + w * (sample - self.coh_rate) };
                self.coh_lost += w * (lost - self.coh_lost);
            }
        } else {
            self.alt_rate = if self.alt_rate.is_nan() { sample } else { self.alt_rate + MID_WEIGHT * (sample - self.alt_rate) };
            // The coherent family gets a new try: its figure grows. Half of
            // the other figure is its floor, so a new try comes after 84
            // bursts at the most (derived: 2.3 = 1.01^84).
            self.coh_rate = self.coh_rate.max(0.5 * self.alt_rate) * (1.0 + MID_DRIFT);
            self.mid_good |= through && level >= first_dofdm(self.profile);
        }
        let enough = level < first_dofdm(self.profile) || self.d_snr.is_nan() || self.d_snr >= DOFDM_MIN_DB;
        let was = self.mid;
        self.mid = self.doppler_hz >= MID_DOPPLER_HZ
            && enough
            && if was {
                self.alt_rate > self.coh_rate / MID_GAIN
            } else {
                // A try: the coherent levels lose many bursts, and they do
                // not deliver more than the top differential OFDM level.
                self.mid_wait == 0 && level >= MID_FROM_LEVEL && self.coh_n >= MID_BURSTS && self.coh_lost >= MID_LOST && self.coh_rate < top
            };
        if self.mid && !was {
            // The mean of the coherent levels reads high: a lost burst also
            // costs repeats of its ACK. On `hm` it is about 1150 bit/s where
            // the link delivers 700 bit/s (measured). So the figure to beat
            // gets a discount by the part of the bursts that were lost.
            self.coh_rate *= 1.0 - self.coh_lost;
            (self.alt_rate, self.mid_good) = (MID_TRY_PART * top, false);
        }
        if was && !self.mid {
            // After a try with success the coherent family gets its try, and
            // its own figures then tell.
            self.mid_next = if self.mid_good { DOFDM_OFF_BURSTS / 2 } else { (2 * self.mid_next).min(DOFDM_OFF_MAX) };
            self.mid_wait = if self.mid_good { 0 } else { self.mid_next };
        }
    }

    /// 500 profile: the tone ACK for the last burst can have the short form.
    pub fn short_ack(&self) -> bool {
        self.long_acks == 0 && self.tone_hits >= SHORT_ACK_HITS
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
        // An MFSK burst has the tone pattern, not a preamble.
        if let Ok(f) = hop::find(self.profile == Profile::P500, rx)
            && !f.ack
            && let Tried::Data { fast } = self.try_flutter(rx, &f)
        {
            return Some((self.reply(), fast));
        }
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
            let tried = self.try_data(rx, short, &pre, &mf, &s, &[]);
            if let Tried::Data { fast } = tried {
                return Some((self.reply(), fast));
            }
        }
        if !heard {
            return None;
        }
        self.note_miss();
        Some((self.reply(), false))
    }

    /// Looks at a data burst that is still coming in, for a display only: it
    /// changes nothing. Gives `None` before the header is in.
    pub fn peek(&self, rx: &[C32]) -> Option<Live> {
        self.looker().look(rx)
    }

    /// What [`Receiver::peek`] needs, as a value that another thread can own.
    pub fn looker(&self) -> Looker {
        Looker { profile: self.profile, short: self.expects_short() }
    }

    /// Takes in an MFSK data burst that starts with the tone pattern.
    pub fn try_flutter(&mut self, rx: &[C32], f: &hop::Found) -> Tried {
        let w = u32::from(f.word);
        let (level, guard) = match w >> 7 & 7 {
            c if w >> 12 & 1 == 1 => (first_dofdm(self.profile) + c as usize, if w >> 10 & 1 == 1 { Guard::Long } else { Guard::Medium }),
            7 => (first_sofdm(self.profile) + (w >> 10 & 1) as usize, Guard::Medium),
            c => (FIRST_MFSK + c as usize, if w >> 10 & 1 == 1 { Guard::Long } else { Guard::Medium }),
        };
        if w >> 11 & 1 != 0 || level >= levels(self.profile).len() {
            return Tried::No;
        }
        let fast = w >> 4 & 1 != 0;
        let code = code_of(guard, (w >> 5 & 3) as u8, fast, level, (w >> 2 & 3) as u8, (w & 3) as u8);
        self.cut_short = false;
        self.need = 0;
        let s = hop_sounding(f, 0.0);
        // The receiver asked for this family itself on a channel of about
        // 10 Hz: that is not the rule of the sender.
        let asked = self.mid;
        self.take(rx, &Preamble::connect(self.profile), &[], &s, code, Some(f));
        if self.cut_short {
            return if self.stream { Tried::Wait } else { Tried::No };
        }
        // The sender went to MFSK by its own rule.
        if !self.flutter && !asked {
            self.force_flutter();
        }
        // A long burst counts as two or three: the smoothed SNR then follows
        // the channel as fast in time as with the usual bursts.
        let units = levels(self.profile).get(level).map_or(1, |l| frames_of(l, (w >> 5 & 3) as u8) / l.frames).max(1);
        for _ in 0..units {
            self.note_snr(f.snr_db);
        }
        let hits = f.hits as f32 / hop::sync_symbols(self.profile == Profile::P500) as f32;
        self.tone_hits = if self.tone_hits == 0.0 { hits } else { 0.7 * self.tone_hits + 0.3 * hits };
        // 500 profile: the first reading from the tones takes the place of
        // the readings from the soundings, which have a different scale.
        let mfsk = level < first_sofdm(self.profile);
        if self.profile == Profile::P500 && mfsk && !self.tones_fast {
            self.doppler_hz = self.fade_hz;
        }
        // A differential OFDM burst gives no Doppler figure: the last one stays.
        if level < first_dofdm(self.profile) {
            self.note_doppler(self.fade_hz);
        }
        if self.flutter && mfsk && self.doppler_hz > flutter_limits(self.profile).1 {
            self.tones_fast = true;
        }
        Tried::Data { fast }
    }

    /// Looks for a data burst after a preamble of one class, and takes it in.
    /// `extra` holds other sequence numbers that a DSSS burst can have here.
    pub fn try_data(&mut self, rx: &[C32], short: bool, pre: &Preamble, mf: &[C32], s: &Sounding, extra: &[u32]) -> Tried {
        // On a stream, the look can be at a burst whose class is not known
        // yet. The long preamble on a burst with the short one gives a false
        // spread, and a clean link went to the flutter levels (measured on
        // 56 dB SNR). The spread counts when the burst is read, one time.
        if !short && !self.stream {
            self.note_doppler(s.doppler_hz);
        }
        let codes_of = |kind: u8| data_codes(self.profile, short, kind);
        // An OFDM burst has a pilot-only header. A DSSS burst has its pilot
        // under the data, through the burst.
        let at = s.clone();
        let header = codes_of(1);
        let mut code = if header.is_empty() { None } else { detect(pre, mf, s, &header, header_chips(self.profile), HEADER_P_FALSE) };
        let s = &at;
        if code.is_none() {
            let mut list = codes_of(0);
            list.extend_from_slice(extra);
            code = identify(pre, mf, s, &list, name_chips(self.profile)).filter(|x| x.1 >= 1.25).map(|x| x.0);
        }
        let Some(code) = code else { return Tried::No };
        if extra.contains(&code) {
            if !short && self.stream {
                self.note_doppler(s.doppler_hz);
            }
            return Tried::Other(code);
        }
        // An OFDM burst gives a better SNR figure than its short preamble.
        self.cut_short = false;
        self.need = 0;
        let snr = self.take(rx, pre, mf, s, code, None);
        if self.cut_short && self.stream {
            return Tried::Wait;
        }
        if !short && self.stream {
            self.note_doppler(s.doppler_hz);
        }
        let snr = snr.unwrap_or(s.snr_db);
        self.note_snr(snr);
        Tried::Data { fast: code & 512 != 0 }
    }

    /// Takes a burst in. Gives the SNR from the pilots of an OFDM burst.
    fn take(&mut self, rx: &[C32], pre: &Preamble, mf: &[C32], s: &Sounding, code: u32, hop: Option<&hop::Found>) -> Option<f32> {
        let (level, seq, rv) = ((code >> 4 & 31) as usize, (code >> 2 & 3) as u8, (code & 3) as u8);
        let l = levels(self.profile).get(level)?;
        self.last_level = level;
        if level < FIRST_MFSK {
            self.coherent_level = level;
        }
        let frame = Frame::new(l.frame, l.frame_bits());
        let total = frame.code_bits().1;
        let class = (code >> 10 & 3) as u8;
        let frames = frames_of(l, class);
        let nbits = frames * l.frame_bits();
        if seq != self.expect {
            self.long_acks = LONG_ACK_BURSTS;
            // A repeat of data that is already through: the ACK says so. On a
            // stream, the answer must wait for the end of the burst, or it
            // goes out while the other station still sends.
            let sps = pre.profile.sps();
            let head = (pre.chip_count() + header_chips(self.profile) + decarq_phy::pulse::SPAN) * sps;
            let end = s.origin
                // The MFSK modem with the guard of this burst. With the 4 ms
                // guard for a burst with the 8 ms one, the end was 23 % early
                // (measured: 6.7 s of 8.7 s), and the ACK went out
                // while the sender still sent. The sender then lost each ACK
                // of that sequence number (measured: 10 in sequence on `hd`).
                + match (l.fast_wave_guard(guard_of(code)), l.mfsk_guard(guard_of(code))) {
                    (Some(wave), _) => head + wave.ofdm_len(nbits),
                    // The sounding of a tone-pattern burst has its origin at the body.
                    (_, Some(m)) => m.burst_len(nbits),
                    _ if l.sofdm().is_some() => l.sofdm().unwrap().burst_len(nbits) + sofdm::SEARCH,
                    _ if l.dofdm_guard(guard_of(code)).is_some() => l.dofdm_guard(guard_of(code)).unwrap().burst_len(nbits) + dofdm::SEARCH,
                    _ => modem(self.profile, level, code).burst_len(nbits),
                };
            if self.stream && rx.len() < end {
                self.need = end;
                self.cut_short = true;
            }
            return None;
        }
        let key = level | usize::from(class) << 5;
        if key != self.held_level || self.soft.is_empty() {
            self.held_level = key;
            self.soft = vec![vec![0.0; total]; frames];
            self.done = vec![None; frames];
            self.top_rv = 0;
            self.bursts_added = 0;
        }
        let (llr, snr, points) = match l.fast_wave_guard(guard_of(code)) {
            None if l.mfsk().is_some() => {
                let m = l.mfsk_guard(guard_of(code)).unwrap();
                // The tones start after the header word of the tone pattern.
                let h = hop?;
                let len = m.burst_len(nbits);
                if h.body + len > rx.len() {
                    self.need = h.body + len;
                    self.cut_short = true;
                    return None;
                }
                let part = hop::derotate(rx, h.body, len, h.offset_hz);
                self.fade_hz = m.fade_hz(&part, nbits);
                (m.demodulate(&part, nbits), None, m.points(&part, nbits, nbits))
            }
            None if l.sofdm().is_some() => {
                let m = l.sofdm().unwrap();
                let h = hop?;
                // The timing search needs SEARCH samples on each side.
                let len = m.burst_len(nbits) + 2 * sofdm::SEARCH;
                let from = h.body.saturating_sub(sofdm::SEARCH);
                if from + len > rx.len() {
                    self.need = from + len;
                    self.cut_short = true;
                    return None;
                }
                let r = m.receive(&hop::derotate(rx, from, len, h.offset_hz), nbits);
                self.fade_hz = r.doppler_hz;
                (r.llr, Some(r.snr_db), r.points)
            }
            None if l.dofdm_guard(guard_of(code)).is_some() => {
                let m = l.dofdm_guard(guard_of(code)).unwrap();
                let h = hop?;
                let len = m.burst_len(nbits) + 2 * dofdm::SEARCH;
                let from = h.body.saturating_sub(dofdm::SEARCH);
                if from + len > rx.len() {
                    self.need = from + len;
                    self.cut_short = true;
                    return None;
                }
                // It gives no Doppler spread: the last figure stays.
                let r = m.receive(&hop::derotate(rx, from, len, h.offset_hz), nbits);
                self.d_snr = if self.d_snr.is_nan() { r.snr_db } else { 0.5 * self.d_snr + 0.5 * r.snr_db };
                (r.llr, Some(r.snr_db), r.points)
            }
            None => {
                // The scrambling sequence of the burst has the ACK bit too.
                let modem = modem(self.profile, level, code);
                let Some((llr, points)) = modem.demodulate_points(mf, s, nbits, modem.pilot_window(s), nbits) else {
                    self.need = s.origin + modem.burst_len(nbits);
                    self.cut_short = true;
                    return None;
                };
                (llr, None, points)
            }
            Some(wave) => {
                let Some((llr, snr, points)) = ofdm_part(&wave, rx, pre, s, nbits) else {
                    let sps = pre.profile.sps();
                    self.need = s.origin + (pre.chip_count() + header_chips(self.profile) + decarq_phy::pulse::SPAN) * sps + wave.ofdm_len(nbits);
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
        self.note_rate(level, all);
        if !all && level < FIRST_MFSK {
            self.miss();
        }
        // For a display: the wrong code bits of this burst, in the frames that
        // decoded.
        let mut report = DataReport {
            profile: self.profile,
            level,
            repeat: rv,
            frames,
            frames_ok: self.done.iter().flatten().count(),
            bursts_added: self.bursts_added,
            points,
            pilot_snr_db: snr,
            guard: (!matches!(l.wave, Wave::Dsss { .. })).then(|| guard_of(code)),
            ..Default::default()
        };
        for (f, payload) in self.done.iter().enumerate() {
            let Some(payload) = payload else { continue };
            let sent = frame.encode(payload);
            let part = &plain[f * l.frame_bits()..(f + 1) * l.frame_bits()];
            report.bits += part.len();
            report.bit_errors += ring(rv, l.frame_bits(), total).zip(part).filter(|&(i, &v)| (sent[i] == 0) != (v > 0.0)).count();
        }
        // DSSS: the block view, when a frame decoded.
        if let Wave::Dsss { sf, qpsk } = l.wave
            && report.frames_ok > 0
            && report.points.len() * if qpsk { 2 } else { 1 } == llr.len()
        {
            let fb = l.frame_bits();
            let at: Vec<usize> = ring(rv, fb, total).collect();
            let sent: Vec<Option<Vec<u8>>> = self.done.iter().map(|p| p.as_ref().map(|p| frame.encode(p))).collect();
            let sign: Vec<Option<f32>> = order
                .iter()
                .zip(whiten(llr.len()))
                .map(|(&p, w)| {
                    let bit = sent.get(p / fb)?.as_ref()?[at[p % fb]];
                    Some(if (bit == 0) == (w == 0) { 1.0 } else { -1.0 })
                })
                .collect();
            // A quarter of the chips in the 500 profile, for enough points.
            let per = (if self.profile == Profile::P500 { DSSS_BLOCK_CHIPS / 4 } else { DSSS_BLOCK_CHIPS } / sf).max(1);
            report.points = dsss_blocks(&report.points, &sign, qpsk, per);
            report.block_chips = per * sf;
        }
        self.last = Some(report);
        // The margin moves so that about one first burst in ten fails.
        if first_try {
            self.margin_db = (self.margin_db + if all { -0.05 } else { 0.5 }).clamp(-2.0, 6.0);
        }
        if all {
            let bytes: Vec<u8> = self.done.drain(..).flatten().flatten().collect();
            if counted(l, class) {
                // A burst that is not full: the byte count, then the bytes.
                let count = usize::from(u16::from_le_bytes([bytes[0], bytes[1]]));
                self.delivered.extend_from_slice(bytes.get(2..2 + count).unwrap_or(&[]));
            } else {
                self.delivered.extend(bytes);
            }
            self.soft.clear();
            self.got_level = level as u8;
            self.expect = (self.expect + 1) & 3;
            self.misses = 0;
            self.hold = self.hold.saturating_sub(1);
            self.long_acks = self.long_acks.saturating_sub(1);
        }
        snr
    }
}


/// The live look at a burst that is still coming in (see [`Receiver::peek`]).
/// The look takes up to about 130 ms at the end of a long burst (measured on
/// level 15, long guard), so the window does it on a thread of its own.
#[derive(Clone, Copy, Debug)]
pub struct Looker {
    profile: Profile,
    /// The receiver expects the short preamble first.
    short: bool,
}

impl Looker {
    pub fn look(self, rx: &[C32]) -> Option<Live> {
        if let Ok(f) = hop::find(self.profile == Profile::P500, rx)
            && !f.ack
        {
            let w = u32::from(f.word);
            if w >> 11 & 1 != 0 {
                return None;
            }
            let (level, guard) = match w >> 7 & 7 {
                c if w >> 12 & 1 == 1 => (first_dofdm(self.profile) + c as usize, if w >> 10 & 1 == 1 { Guard::Long } else { Guard::Medium }),
                7 => (first_sofdm(self.profile) + (w >> 10 & 1) as usize, Guard::Medium),
                c => (FIRST_MFSK + c as usize, if w >> 10 & 1 == 1 { Guard::Long } else { Guard::Medium }),
            };
            let l = levels(self.profile).get(level)?;
            let frames = frames_of(l, (w >> 5 & 3) as u8);
            let total = frames * l.frame_bits();
            let have = rx.len().saturating_sub(f.body);
            let mut live = Live { profile: self.profile, level, guard, frames, repeat: (w & 3) as u8, points: Vec::new(), bits: (0, total) };
            if let Some(m) = l.mfsk_guard(guard) {
                let nb = bits_in(total, have, |b| m.burst_len(b));
                if nb > 0 {
                    let part = hop::derotate(rx, f.body, m.burst_len(nb), f.offset_hz);
                    live.points = m.points(&part, nb, nb);
                }
                live.bits.0 = nb;
            } else if let Some(m) = l.sofdm() {
                let from = f.body.saturating_sub(sofdm::SEARCH);
                let nb = bits_in(total, rx.len() - from, |b| m.burst_len(b) + 2 * sofdm::SEARCH);
                if nb > 0 {
                    live.points = m.receive(&hop::derotate(rx, from, m.burst_len(nb) + 2 * sofdm::SEARCH, f.offset_hz), nb).points;
                }
                live.bits.0 = nb;
            } else if let Some(m) = l.dofdm_guard(guard) {
                let from = f.body.saturating_sub(dofdm::SEARCH);
                let nb = bits_in(total, rx.len() - from, |b| m.burst_len(b) + 2 * dofdm::SEARCH);
                if nb > 0 {
                    live.points = m.receive(&hop::derotate(rx, from, m.burst_len(nb) + 2 * dofdm::SEARCH, f.offset_hz), nb).points;
                }
                live.bits.0 = nb;
            }
            return Some(live);
        }
        for short in [self.short, !self.short] {
            let pre = ack_preamble(self.profile, short);
            let Some((mf, s)) = acquire(&pre, rx) else { continue };
            if short && longer(&pre, &mf, &s) {
                continue;
            }
            let ofdm = data_codes(self.profile, short, 1);
            let code = if ofdm.is_empty() { None } else { detect(&pre, &mf, &s, &ofdm, header_chips(self.profile), HEADER_P_FALSE) }
                .or_else(|| identify(&pre, &mf, &s, &data_codes(self.profile, short, 0), name_chips(self.profile)).filter(|x| x.1 >= 1.25).map(|x| x.0))?;
            let level = (code >> 4 & 31) as usize;
            let l = levels(self.profile).get(level)?;
            let frames = frames_of(l, (code >> 10 & 3) as u8);
            let total = frames * l.frame_bits();
            let guard = guard_of(code);
            let mut live = Live { profile: self.profile, level, guard, frames, repeat: (code & 3) as u8, points: Vec::new(), bits: (0, total) };
            let sps = pre.profile.sps();
            if let Some(wave) = l.fast_wave_guard(guard) {
                let head = (pre.chip_count() + header_chips(self.profile) + 2 * decarq_phy::pulse::SPAN) * sps;
                let have = rx.len().saturating_sub(s.origin + head);
                let nb = bits_in(total, have, |b| wave.ofdm_len(b));
                if nb > 0
                    && let Some((_, _, points)) = ofdm_part(&wave, rx, &pre, &s, nb)
                {
                    live.points = points;
                }
                live.bits.0 = nb;
            } else {
                let modem = modem(self.profile, level, code);
                let have = mf.len().saturating_sub(s.origin);
                let nb = bits_in(total, have, |b| modem.burst_len(b));
                if nb > 0
                    && let Some((_, points)) = modem.demodulate_points(&mf, &s, nb, modem.pilot_window(&s), nb)
                {
                    live.points = points;
                }
                live.bits.0 = nb;
            }
            return Some(live);
        }
        None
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
            for profile in [Profile::P2400, Profile::P500] {
                let rx = pass(&ack.burst(profile, false), &model, -12.0, 20.0, 40 + n as u64);
                let mut found = None;
                assert_eq!(Ack::receive(profile, &rx, false, false, &mut found).map(|x| x.0), Some(*ack));
            }
        }
    }

    /// The DSSS data view: blocks of about 64 chips with the data removed sit
    /// near +1, much closer than the symbols one by one.
    #[test]
    fn the_dsss_blocks_sit_near_plus_one() {
        let model = decarq_chan::model("awgn").unwrap();
        for (level, l) in LEVELS.iter().enumerate().take(FIRST_OFDM) {
            let mut tx = Sender::new(Profile::P2400, level);
            tx.push(&vec![0x5Au8; 4000]);
            let burst = tx.burst();
            // 1 dB above the level's SNR figure.
            let rx = pass(&burst, &model, l.snr_db + 1.0, 20.0, 3 + level as u64);
            let mut r = Receiver::new(Profile::P2400);
            r.on_burst(&rx);
            let rep = r.last.clone().unwrap();
            let Wave::Dsss { sf, .. } = l.wave else { unreachable!() };
            assert!(rep.frames_ok > 0, "level {}", level + 1);
            assert_eq!(rep.block_chips, (DSSS_BLOCK_CHIPS / sf) * sf);
            let n = rep.points.len() as f32;
            let mean = rep.points.iter().sum::<C32>() / n;
            let spread = (rep.points.iter().map(|z| (z - mean).norm_sqr()).sum::<f32>() / n).sqrt();
            // Theory: SNR of a block = chip SNR x chips, with the chip SNR the
            // SNR in 2400 Hz times 2400 / chip rate. The spread (rms distance
            // from the mean) is 1 / sqrt of that.
            let snr = 10f32.powf((l.snr_db + 1.0) / 10.0) * 2400.0 / Profile::P2400.chip_rate() as f32;
            let theory = (1.0 / (snr * rep.block_chips as f32)).sqrt();
            println!("level {} SF{sf}: {} blocks of {} chips, mean {:.2}{:+.2}i, spread {spread:.2} (theory {theory:.2})", level + 1, rep.points.len(), rep.block_chips, mean.re, mean.im);
            assert!((mean - C32::new(1.0, 0.0)).norm() < 0.25 && spread < 1.4 * theory, "level {}: mean {mean} spread {spread} theory {theory}", level + 1);
        }
    }

    /// Each burst of the 500 profile stays in its band, the rate goes up with
    /// each level, and a flutter level as the limit is no limit there.
    #[test]
    fn the_narrow_bursts_stay_in_500_hz() {
        let p = Profile::P500;
        let rates: Vec<f64> = levels(p).iter().map(|l| l.net_rate(p)).collect();
        // The coherent levels go up in rate, and so do the flutter levels
        // that have the same waveform.
        assert!(rates[..FIRST_MFSK].windows(2).all(|w| w[1] > w[0]), "{rates:?}");
        assert!(rates[first_sofdm(p)..first_dofdm(p)].windows(2).all(|w| w[1] > w[0]), "{rates:?}");
        assert!(rates[first_dofdm(p)..].windows(2).all(|w| w[1] > w[0]), "{rates:?}");
        assert_eq!(cap(NO_LIMIT, LEVELS.len() - 1, p), NO_LIMIT);
        for level in 0..levels(p).len() {
            let mut tx = Sender::new(p, level);
            tx.push(&(0..4000).map(|i| stream_byte(3, i)).collect::<Vec<u8>>());
            let burst = tx.burst();
            // Blocks of 4096 samples with a window, so the cut does not add
            // side lobes: 2.9 Hz for each bin.
            let mut bins = vec![0f64; 4096];
            for part in burst.as_chunks::<4096>().0 {
                let mut x: Vec<C32> = part.iter().enumerate().map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / 4096.0).cos())).collect();
                fast::fft(&mut x, false);
                bins.iter_mut().zip(&x).for_each(|(b, v)| *b += f64::from(v.norm_sqr()));
            }
            let outside = |hz: f64| {
                let out: f64 = bins.iter().enumerate().filter(|&(i, _)| (if i < 2048 { i as f64 } else { i as f64 - 4096.0 } * decarq_core::FS / 4096.0).abs() > hz).map(|x| x.1).sum();
                10.0 * (out / bins.iter().sum::<f64>()).log10()
            };
            println!("level {}: {:.2} s, outside 500 Hz {:.1} dB, outside 660 Hz {:.1} dB", level + 1, burst.len() as f64 / decarq_core::FS, outside(250.0), outside(330.0));
            assert!(outside(250.0) < -20.0 && outside(330.0) < -45.0, "level {}", level + 1);
        }
    }

    /// An ACK with a level at which the sender did not send is a decode
    /// error: the sender keeps its bytes and its sequence number.
    #[test]
    fn an_ack_for_a_level_that_was_not_sent_is_no_ack() {
        let mut tx = Sender::new(Profile::P2400, 4);
        tx.push(&[0x5Au8; 2000]);
        tx.burst();
        let wrong = Ack { expect: 1, level: 4, got_level: 9, turn: false };
        assert!(!tx.on_ack(Some((wrong, 20.0)), false));
        assert_eq!((tx.delivered_bytes, tx.seq), (0, 0));
        tx.burst();
        let right = Ack { expect: 1, level: 4, got_level: 4, turn: false };
        assert!(tx.on_ack(Some((right, 20.0)), false));
        assert!(tx.delivered_bytes > 0 && tx.seq == 1);
    }

    /// A repeat of an MFSK burst that the receiver has: on a stream, the
    /// receiver waits for the end of the burst with the guard of the burst.
    #[test]
    fn the_answer_to_a_repeat_waits_for_the_end_of_a_long_guard_burst() {
        for (profile, level) in [(Profile::P2400, FIRST_MFSK + 4), (Profile::P500, FIRST_MFSK + 1)] {
            let mut tx = Sender::new(profile, level);
            tx.fixed_guard = Some(Guard::Long);
            tx.push(&[0x5Au8; 4000]);
            let mut rx = Receiver::new(profile);
            let pad = |b: Vec<C32>| [vec![C32::ZERO; 1200], b, vec![C32::ZERO; 1200]].concat();
            assert!(rx.on_burst(&pad(tx.burst())).is_some());
            assert_eq!(rx.reply().expect, 1);
            // The ACK did not get through: the sender sends the burst again.
            tx.on_ack(None, true);
            let again = tx.burst();
            let end = 1200 + again.len();
            let again = pad(again);
            rx.stream = true;
            // All but the last 5 % of the burst: no answer yet, and the
            // receiver tells where the burst ends (within 20 ms).
            let part = end - again.len() / 20;
            let f = hop::find(profile == Profile::P500, &again[..part]).unwrap();
            assert!(matches!(rx.try_flutter(&again[..part], &f), Tried::Wait), "{profile:?}");
            assert!(rx.need > part && rx.need.abs_diff(end) < 240, "{profile:?}: need {} end {end}", rx.need);
        }
    }

    /// The long bursts: two first bursts that are right make the next burst
    /// a step longer, a burst that is not right makes it a step shorter, and
    /// the receiver gives the bytes of each length out.
    #[test]
    fn good_bursts_make_the_next_bursts_longer() {
        for (profile, level) in [(Profile::P2400, 2), (Profile::P2400, 4), (Profile::P500, 1), (Profile::P2400, first_sofdm(Profile::P2400)), (Profile::P500, first_sofdm(Profile::P500)), (Profile::P2400, FIRST_MFSK + 1), (Profile::P500, FIRST_MFSK + 1), (Profile::P2400, first_dofdm(Profile::P2400)), (Profile::P2400, first_dofdm(Profile::P2400) + 1)] {
            let most = long_factor_guard(profile, level, Guard::Medium);
            assert!(most >= 2, "{profile:?} level {level}");
            let l = &levels(profile)[level];
            let full = l.frames * l.frame.payload_bytes();
            let mut tx = Sender::new(profile, level);
            let mut rx = Receiver::new(profile);
            let data: Vec<u8> = (0..40 * full).map(|i| stream_byte(3, i)).collect();
            tx.push(&data);
            let pad = |b: Vec<C32>| [vec![C32::ZERO; 1200], b, vec![C32::ZERO; 1200]].concat();
            // The factor of each burst: 1, 1, 2, 2, 3, 3 with three steps.
            let mut factors = Vec::new();
            for n in 0..7 {
                let before = tx.delivered_bytes;
                let burst = tx.burst();
                if n == 6 {
                    // The ACK of this burst does not get through: the sender
                    // sends it again, and the burst after it is a step shorter.
                    rx.on_burst(&pad(burst)).unwrap();
                    assert!(!tx.on_ack(None, true));
                    let again = tx.burst();
                    let (ack, _) = rx.on_burst(&pad(again)).unwrap();
                    assert!(tx.on_ack(Some((ack, 20.0)), true));
                } else {
                    let (ack, _) = rx.on_burst(&pad(burst)).unwrap();
                    assert!(tx.on_ack(Some((ack, 20.0)), true), "{profile:?} level {level} burst {n}");
                }
                factors.push((tx.delivered_bytes - before) / full);
            }
            let want: Vec<usize> = [1, 1, 2, 2, 3, 3, 3].iter().map(|&x: &usize| x.min(most)).collect();
            assert_eq!(factors, want, "{profile:?} level {level}");
            tx.burst();
            assert_eq!(tx.framed[level].unwrap().0 / full, (most - 1).max(1), "{profile:?} level {level}");
            assert_eq!(rx.delivered[..], data[..rx.delivered.len()]);
            assert_eq!(rx.delivered.len(), tx.delivered_bytes);
        }
    }

    /// A sender of the 500 profile that takes the channel figures of a
    /// 2400 Hz sender has the long guard, and the other way it has the
    /// medium guard on a channel with a short delay span.
    #[test]
    fn the_guard_of_the_other_width_does_not_stay() {
        let mut wide = Sender::new(Profile::P2400, 0);
        (wide.span_ms, wide.doppler_hz, wide.heard_snr_db) = (0.2, 0.3, 20.0);
        wide.select_guard();
        assert_eq!(wide.guard, Guard::Medium);
        let mut narrow = Sender::new(Profile::P500, 0);
        narrow.keep_channel(&wide);
        assert_eq!(narrow.guard, Guard::Long);
        let mut again = Sender::new(Profile::P2400, 0);
        again.keep_channel(&narrow);
        assert_eq!(again.guard, Guard::Medium);
        // An option that the operator fixed stays.
        wide.fixed_guard = Some(Guard::Short);
        let mut fixed = Sender::new(Profile::P500, 0);
        fixed.keep_channel(&wide);
        assert_eq!(fixed.fixed_guard, Some(Guard::Short));
    }

    /// A queue that does not fill a long burst gives the usual bursts.
    #[test]
    fn a_long_burst_is_always_full() {
        let (profile, level) = (Profile::P2400, 2);
        let l = &levels(profile)[level];
        let full = l.frames * l.frame.payload_bytes();
        let mut tx = Sender::new(profile, level);
        tx.long = 2;
        tx.push(&vec![1u8; 2 * full + 5]);
        let good = |tx: &mut Sender| {
            tx.burst();
            let before = tx.delivered_bytes;
            assert!(tx.on_ack(Some((Ack { expect: (tx.seq + 1) & 3, level: level as u8, got_level: level as u8, turn: false }, 20.0)), true));
            tx.delivered_bytes - before
        };
        assert_eq!([good(&mut tx), good(&mut tx)], [2 * full, 5]);
    }

    /// A limit at any level is a rate limit for the two families.
    #[test]
    fn a_limit_is_a_rate_for_each_family() {
        let p = Profile::P2400;
        let rate = |l: usize| LEVELS[l].net_rate(p);
        // The coherent ladder goes up in rate, so a coherent limit is the
        // same as before: the level itself.
        assert!((1..FIRST_MFSK).all(|l| rate(l) > rate(l - 1)));
        for max in 0..FIRST_MFSK {
            assert_eq!(cap(FIRST_MFSK - 1, max, p), max);
        }
        // No limit is the fastest level, and a limit past the last level is
        // no limit (the window gives usize::MAX when none is set).
        assert!((0..LEVELS.len()).all(|l| rate(l) <= rate(NO_LIMIT)));
        assert_eq!(limit_level(usize::MAX), NO_LIMIT);
        assert_eq!(limit_level(LEVELS.len()), NO_LIMIT);
        assert_eq!(limit_level(18), 18);
        // No limit (level 15) leaves each level as it is.
        assert!((0..LEVELS.len()).all(|l| cap(l, FIRST_MFSK - 1, p) == l));
        // A flutter level as the limit: the flutter family only, at or below
        // its rate, and a coherent level goes to the flutter level that works
        // at its SNR or lower.
        for max in FIRST_MFSK..LEVELS.len() {
            for (level, l) in LEVELS.iter().enumerate() {
                let got = cap(level, max, p);
                assert!(got >= FIRST_MFSK, "level {level} max {max} got {got}");
                assert!(rate(got) <= rate(max) || got == FIRST_MFSK, "level {level} max {max} got {got}");
                if level < FIRST_MFSK && got > FIRST_MFSK {
                    assert!(LEVELS[got].snr_db <= l.snr_db, "level {level} max {max} got {got}");
                }
            }
        }
        // Level 24 as the limit, and a receiver that asks for OFDM 256QAM: the
        // sender takes the fastest flutter level.
        assert_eq!(cap(NO_LIMIT, LEVELS.len() - 1, p), LEVELS.len() - 1);
    }

    /// The display of an ACK: despread symbols of the preamble periods and
    /// of the pilot. On a clean channel each sits at +1 or -1. At -12 dB the
    /// mean distance to the nearest of the two stays small.
    #[test]
    fn the_despread_ack_symbols_sit_at_plus_or_minus_one() {
        let ack = Ack { expect: 1, level: 3, got_level: 2, turn: false };
        for (key, snr, worst) in [("awgn", 40.0, 0.05), ("awgn", -12.0, 0.45), ("mm", 10.0, 0.35)] {
            for fast in [false, true] {
                let model = decarq_chan::model(key).unwrap();
                let rx = pass(&ack.burst(Profile::P2400, fast), &model, snr, 20.0, 7);
                let pre = ack_preamble(Profile::P2400, fast);
                let (mf, s) = acquire(&pre, &rx).unwrap();
                let mut points = decarq_phy::probe::period_points(&pre, &mf, &s);
                assert_eq!(points.len(), pre.periods());
                let pilot = decarq_phy::dsss::pilot_points(&pre, &mf, &s, ack.code(fast), ack_chips(Profile::P2400, fast), 64).unwrap();
                assert_eq!(pilot.len(), ack_chips(Profile::P2400, fast) / 64);
                points.extend(pilot);
                let far = points.iter().map(|z| (C32::new(z.re.signum(), 0.0) - z).norm()).sum::<f32>() / points.len() as f32;
                println!("{key} {snr} dB fast {fast}: {} points, mean distance {far:.3}", points.len());
                assert!(far < worst, "{key} {snr} {fast}: {far}");
            }
        }
    }

    #[test]
    fn a_burst_that_is_not_an_ack_gives_no_ack() {
        // The preamble is right, but the sequence is one of a data burst.
        let model = decarq_chan::model("awgn").unwrap();
        let burst = tone(&Preamble::connect(Profile::P2400), 37, 2048);
        for seed in 0..10 {
            let rx = pass(&burst, &model, 0.0, 0.0, seed);
            let mut found = None;
            assert!(Ack::receive(Profile::P2400, &rx, false, false, &mut found).is_none());
            assert!(found.is_some());
        }
    }
}


