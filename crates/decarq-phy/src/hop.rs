//! The preamble of the flutter bursts: a fixed pattern of tones, which the
//! receiver finds by tone power only (Arclamp: "an MFSK preamble, some sort of
//! MFSK DSSS").
//!
//! The DSSS preamble marks its end with sign changes between code periods of
//! 31.5 ms. A channel with a Doppler spread of tens of Hz does not hold its
//! phase that long, so the start of the burst was wrong by whole periods. This
//! pattern needs no phase: each symbol is one tone, and the receiver counts in
//! how many symbols the tone of the pattern is the strongest one.
//!
//! After the pattern comes a header word of 13 bits, and then the body of the
//! burst. The word is three symbols of 4 bits in a Reed-Solomon code of 16
//! symbols over GF(16), sent two times with the symbols in a different order:
//! 32 tones, of which two words have 4 or fewer in common. The receiver adds
//! the tone powers of each of the 8192 words and takes the best one. (Bit 12
//! came with the differential OFDM levels: a word with that bit at 0 has the
//! same tones as before, with a fourth coefficient of 0.)

use crate::fast::fft;
use decarq_core::{C32, FS, Rng, SNR_BW_HZ};
use std::f64::consts::TAU;

/// The tones of the pattern and of the header word.
///
/// - 2400 profile: 16 tones, 150 Hz apart, a guard of 5.3 ms and a tone period
///   of 6.7 ms. The pattern has 48 symbols (0.576 s), the word 32 (0.384 s).
/// - 500 profile: 4 tones, 125 Hz apart, the same guard and a tone period of
///   8 ms. The pattern has 64 symbols (0.853 s). Each of the 32 symbols of the
///   word is two tones (0.853 s): the high and the low two bits.
#[derive(Clone, Copy)]
struct Shape {
    tones: usize,
    spacing_hz: f64,
    /// Samples of a tone period and of a symbol.
    period: usize,
    symbol: usize,
    sync_symbols: usize,
    /// The pattern counts as found when its tone is the strongest one in this
    /// many of its symbols. In noise each symbol is right with the
    /// probability 1 / tones. 2400 profile: 18 or more of 48 has the
    /// probability 2.5e-10; 500 profile: 39 or more of 64 has 1.3e-9
    /// (derived, binomial tail). A search of 10 s has about 1e5 positions
    /// and offsets. The CRC of the header word then removes 65535 of 65536
    /// of those.
    min_hits: usize,
    /// Tones of one symbol of the word.
    parts: usize,
    /// The search covers this many bins each side: +-117 Hz and +-94 Hz.
    shifts: isize,
}

const WIDE: Shape = Shape { tones: 16, spacing_hz: 150.0, period: 80, symbol: 144, sync_symbols: 48, min_hits: 18, parts: 1, shifts: 5 };
const NARROW: Shape = Shape { tones: 4, spacing_hz: 125.0, period: 96, symbol: 160, sync_symbols: 64, min_hits: 39, parts: 2, shifts: 4 };

fn shape(narrow: bool) -> Shape {
    if narrow { NARROW } else { WIDE }
}

/// Bits of the header word, and its symbols.
pub const WORD_BITS: usize = 13;
/// Bits of the word of an ACK or a turn burst.
pub const ACK_WORD_BITS: usize = 14;

/// A form of the ACK or turn burst of the 500 profile: its pattern and how
/// much of the word it sends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AckForm {
    seed: u64,
    /// Symbols of the pattern, and how many of them must have the tone of the
    /// pattern as the strongest one.
    sync: usize,
    min_hits: usize,
    /// Symbols of the word that go out (of the 32), and how many of them must
    /// be the strongest value of their symbol.
    word: usize,
    word_hits: usize,
}

/// The long form, 1.71 s. In noise a word has 11 or more of 32 symbols with
/// the probability 1.9e-6 (derived, binomial tail): 0.03 for all 16384 words,
/// after a pattern that noise does not give.
pub const ACK_LONG: AckForm = AckForm { seed: 0xACC_7031, sync: 64, min_hits: 39, word: 32, word_hits: 11 };
/// The short form, 0.85 s: half the pattern and the first half of the word
/// (two words have 3 or fewer of its 16 symbols in common). In noise the
/// pattern has 25 or more of 32 with the probability 5e-10, and a word has 9
/// or more of 16 with 1.7e-7: 0.003 for all words (derived, binomial tail).
pub const ACK_SHORT: AckForm = AckForm { seed: 0x5A0_27AC, sync: 32, min_hits: 25, word: 16, word_hits: 9 };

impl AckForm {
    /// Samples of the burst.
    pub fn samples(&self) -> usize {
        (self.sync + self.word * NARROW.parts) * NARROW.symbol
    }
}
const WORD_SYMBOLS: usize = 32;
/// The word counts as right when its symbol is the strongest of the 16 in this
/// many of its 32 symbols (draft).
const WORD_HITS: usize = 9;
/// The search looks at a tone period each `STEP` samples (1.3 ms).
const STEP: usize = 16;
/// FFT length of the search: bins of 23.4 Hz.
const NFFT: usize = 512;

/// The delay span measurement: the step of the start position, samples; the
/// part of the top power that counts as full; and how much wider than the
/// guard the range is on one path. A tone period that starts n samples
/// outside the symbol has the power (1 - n / 96)^2: 0.85 at 7.5 samples, on
/// each side (derived).
const SPAN_STEP: usize = 4;
const SPAN_LEVEL: f32 = 0.85;
const SPAN_EDGES: usize = 15;

/// Symbols of the pattern of a data or control burst.
pub fn sync_symbols(narrow: bool) -> usize {
    shape(narrow).sync_symbols
}

/// Samples of the pattern and of the header word.
pub fn head_len(narrow: bool) -> usize {
    let s = shape(narrow);
    (s.sync_symbols + WORD_SYMBOLS * s.parts) * s.symbol
}

impl Shape {
    fn guard(&self) -> usize {
        self.symbol - self.period
    }

    fn tone_hz(&self, k: usize) -> f64 {
        (k as f64 - (self.tones - 1) as f64 / 2.0) * self.spacing_hz
    }

    /// The tone of each symbol: a fixed random sequence. With 16 tones, a tone
    /// and the next one are 3 or more tones apart; with 4 tones they are not
    /// the same.
    fn pattern(&self) -> Vec<usize> {
        self.pattern_of(0x5C0_57A5)
    }

    fn pattern_of(&self, seed: u64) -> Vec<usize> {
        self.pattern_len(seed, self.sync_symbols)
    }

    fn pattern_len(&self, seed: u64, len: usize) -> Vec<usize> {
        let mut rng = Rng::new(seed);
        let apart = if self.tones >= 16 { 3 } else { 1 };
        let mut out = vec![0usize; len];
        let mut last = usize::MAX;
        for v in out.iter_mut() {
            loop {
                let k = (rng.next_u64() >> 32) as usize % self.tones;
                if last == usize::MAX || k.abs_diff(last) >= apart {
                    *v = k;
                    last = k;
                    break;
                }
            }
        }
        out
    }

    /// A fixed value for each symbol of the word, so no word is one steady tone.
    fn mask(&self) -> Vec<usize> {
        if self.parts == 1 {
            return self.pattern()[..WORD_SYMBOLS].to_vec();
        }
        let mut rng = Rng::new(0x3A5_C0DE);
        (0..WORD_SYMBOLS).map(|_| (rng.next_u64() >> 32) as usize % 16).collect()
    }

    /// The 32 symbols of a header word, each 0 to 15. Symbols 0 to 15: the
    /// polynomial with the three parts of the word as its coefficients, at each
    /// element of GF(16). Symbols 16 to 31: the same with the coefficients in a
    /// different order. Two polynomials of degree 2 agree at 2 points or fewer.
    ///
    /// The word of an ACK or a turn burst has 14 bits: a fourth coefficient
    /// with the two bits above bit 11. Its polynomials have degree 3.
    fn word_symbols(&self, word: u16, mask: &[usize]) -> [usize; WORD_SYMBOLS] {
        let a = [usize::from(word >> 8 & 15), usize::from(word >> 4 & 15), usize::from(word & 15), usize::from(word >> 12 & 15)];
        let mut out = [0usize; WORD_SYMBOLS];
        for (j, v) in out.iter_mut().enumerate() {
            let x = j % 16;
            let c = if j < 16 { [a[0], a[1], a[2], a[3]] } else { [a[2], a[0], a[1], a[3]] };
            let x2 = gf_mul(x, x);
            *v = c[0] ^ gf_mul(c[1], x) ^ gf_mul(c[2], x2) ^ gf_mul(c[3], gf_mul(x2, x)) ^ mask[j];
        }
        out
    }

    /// The tones of a symbol of the word.
    fn tones_of(&self, v: usize) -> [usize; 2] {
        if self.parts == 1 { [v, 0] } else { [v >> 2, v & 3] }
    }
}

/// Product in GF(16) with the polynomial x^4 + x + 1.
fn gf_mul(a: usize, b: usize) -> usize {
    let mut r = 0;
    for i in 0..4 {
        if b >> i & 1 == 1 {
            r ^= a << i;
        }
    }
    for i in (4..7).rev() {
        if r >> i & 1 == 1 {
            r ^= 0b10011 << (i - 4);
        }
    }
    r
}

/// The pattern and the header word, at unit amplitude. The body of the burst
/// comes directly after it.
pub fn head(narrow: bool, word: u16) -> Vec<C32> {
    head_of(narrow, word & ((1 << WORD_BITS) - 1), None)
}

/// The burst of an ACK or a turn offer on a channel that changes fast, in the
/// 500 profile: a pattern of its own and a word of [`ACK_WORD_BITS`] bits.
/// There the coherent ACK has code periods of 77 ms, and a Doppler spread of
/// 25 Hz does not hold its phase that long.
///
/// The receiver of the data selects the form. The short form is for an SNR
/// at which it is as sure as the long one (see the test
/// `the_short_ack_is_found`).
pub fn ack_head(form: AckForm, word: u16) -> Vec<C32> {
    head_of(true, word & ((1 << ACK_WORD_BITS) - 1), Some(form))
}

fn head_of(narrow: bool, word: u16, ack: Option<AckForm>) -> Vec<C32> {
    let sh = shape(narrow);
    let mut out = Vec::with_capacity(head_len(narrow));
    let mut phase = 0f64;
    let word_tones = sh.word_symbols(word, &sh.mask()).into_iter().take(ack.map_or(WORD_SYMBOLS, |f| f.word)).flat_map(|v| sh.tones_of(v).into_iter().take(sh.parts));
    let pattern = ack.map_or_else(|| sh.pattern(), |f| sh.pattern_len(f.seed, f.sync));
    for k in pattern.into_iter().chain(word_tones) {
        let step = TAU * sh.tone_hz(k) / FS;
        for _ in 0..sh.symbol {
            out.push(C32::new(phase.cos() as f32, phase.sin() as f32));
            phase = (phase + step) % TAU;
        }
    }
    out
}

/// What the search found.
#[derive(Clone, Debug)]
pub struct Found {
    /// The header word.
    pub word: u16,
    /// Index in the received samples of the first sample of the body.
    pub body: usize,
    /// Offset of the received signal, Hz.
    pub offset_hz: f32,
    /// SNR with the noise in 2400 Hz, from the tones of the pattern.
    pub snr_db: f32,
    /// Symbols of the pattern in which its tone was the strongest one.
    pub hits: usize,
    /// The burst has the pattern of an ACK or a turn burst: the word has
    /// [`ACK_WORD_BITS`] bits and there is no body.
    pub ack: bool,
    /// The ACK or turn burst has the short form.
    pub short: bool,
    /// 500 profile: the delay span, ms, from the width of the range of start
    /// positions at which the tones of the pattern keep their power. 0 in the
    /// 2400 profile, where the coherent ACK gives the delay span.
    pub span_ms: f32,
}

/// The samples from `start` with the offset taken off.
pub fn derotate(rx: &[C32], start: usize, len: usize, offset_hz: f32) -> Vec<C32> {
    let step = -TAU * f64::from(offset_hz) / FS;
    rx[start..start + len]
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let ph = step * i as f64;
            v * C32::new(ph.cos() as f32, ph.sin() as f32)
        })
        .collect()
}

/// The power of the tone at `hz` in the tone period that starts at `at`.
fn tone_power(rx: &[C32], at: usize, period: usize, hz: f64) -> Option<f32> {
    let step = -TAU * hz / FS;
    Some(rx.get(at..at + period)?.iter().enumerate().map(|(n, s)| s * C32::new((step * n as f64).cos() as f32, (step * n as f64).sin() as f32)).sum::<C32>().norm_sqr())
}

/// Looks for the pattern in `rx`. `Err(n)`: the pattern is there, but the
/// header word needs `n` samples; `Err(0)`: no pattern, or the header word
/// does not decode.
pub fn find(narrow: bool, rx: &[C32]) -> Result<Found, usize> {
    find_forms(narrow, rx, if narrow { &[ACK_LONG, ACK_SHORT] } else { &[] })
}

/// As `find`, with the ACK forms to look for.
fn find_forms(narrow: bool, rx: &[C32], forms: &[AckForm]) -> Result<Found, usize> {
    let sh = shape(narrow);
    let (period, symbol, guard, tones) = (sh.period, sh.symbol, sh.guard(), sh.tones);
    let positions = if rx.len() < period { 0 } else { (rx.len() - period) / STEP + 1 };
    let per_symbol = symbol / STEP;
    // Each pattern: its tones, its least hits and its ACK form.
    let mut patterns = vec![(sh.pattern(), sh.min_hits, None)];
    patterns.extend(forms.iter().map(|&f| (sh.pattern_len(f.seed, f.sync), f.min_hits, Some(f))));
    if positions < patterns.iter().map(|p| p.0.len()).min().unwrap_or(0) * per_symbol {
        return Err(0);
    }
    // Bin of each tone at shift 0, and the bins of the band for the noise.
    let bin = |hz: f64, shift: isize| -> usize { ((hz * NFFT as f64 / FS).round() as isize + shift).rem_euclid(NFFT as isize) as usize };
    let shifts = (2 * sh.shifts + 1) as usize;
    // At each position and shift: the strongest of the tones and its power.
    let mut best = vec![(0u8, 0f32); positions * shifts];
    let mut floor = vec![0f32; positions];
    let band: Vec<usize> = (-51isize..=51).map(|k| k.rem_euclid(NFFT as isize) as usize).collect();
    let mut x = vec![C32::ZERO; NFFT];
    let mut sorted = vec![0f32; band.len()];
    for p in 0..positions {
        x.iter_mut().for_each(|v| *v = C32::ZERO);
        x[..period].copy_from_slice(&rx[p * STEP..p * STEP + period]);
        fft(&mut x, false);
        for (d, slot) in best[p * shifts..(p + 1) * shifts].iter_mut().enumerate() {
            let shift = d as isize - sh.shifts;
            *slot = (0..tones).map(|k| (k as u8, x[bin(sh.tone_hz(k), shift)].norm_sqr())).fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        }
        // 2400 profile: the median of the bins of the band is the noise, with
        // a tone or not: a tone fills about 7 of the 103 bins. The median of
        // an exponential variable is ln 2 times its mean.
        if !narrow {
            for (s, &b) in sorted.iter_mut().zip(&band) {
                *s = x[b].norm_sqr();
            }
            sorted.sort_by(f32::total_cmp);
            floor[p] = sorted[sorted.len() / 2] / std::f32::consts::LN_2;
        }
    }
    // Each start position and shift: hits, and the power of the pattern tones.
    let starts_of = |len: usize| (positions + per_symbol).saturating_sub(len * per_symbol + guard / STEP);
    let score_of = |pat: &[usize], t: usize, d: usize| -> (usize, f32) {
        let (mut hits, mut sum) = (0, 0f32);
        for (m, &k) in pat.iter().enumerate() {
            let (tone, power) = best[(t + guard / STEP + m * per_symbol) * shifts + d];
            if usize::from(tone) == k {
                hits += 1;
                sum += power;
            }
        }
        (hits, sum)
    };
    let mut top: Option<(usize, f32, usize, usize, usize)> = None;
    for (which, (pat, min_hits, _)) in patterns.iter().enumerate() {
        for t in 0..starts_of(pat.len()) {
            for d in 0..shifts {
                let (hits, sum) = score_of(pat, t, d);
                if hits >= *min_hits && top.is_none_or(|top| sum > top.1) {
                    top = Some((hits, sum, t, d, which));
                }
            }
        }
    }
    let Some((hits, sum, t, d, which)) = top else { return Err(0) };
    let (pat, form) = (&patterns[which].0, patterns[which].2);
    let (ack, sync, starts) = (form.is_some(), pat.len(), starts_of(pat.len()));
    let word_symbols = form.map_or(WORD_SYMBOLS, |f| f.word);
    let score = |t: usize, d: usize| score_of(pat, t, d);
    // With a guard, some positions in sequence are good. The last one is the
    // start on the first path; one step before it is safe.
    let mut last = t;
    while last + 1 < starts && score(last + 1, d).1 >= 0.85 * sum {
        last += 1;
    }
    let start = (last.max(1) - 1) * STEP;
    // The offset: a parabola through the power at the shifts next to the best.
    let at = |d: usize| score(t, d).1.max(1e-30);
    let fine = if d > 0 && d + 1 < shifts {
        let (a, b, c) = (at(d - 1), at(d), at(d + 1));
        (0.5 * (a - c) / (a - 2.0 * b + c).min(-1e-30)).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let coarse = ((d as isize - sh.shifts) as f32 + fine) * (FS / NFFT as f64) as f32;
    // A finer search on the tones of the pattern, 2 Hz apart.
    let pattern_power = |hz: f64| -> f32 { pat.iter().enumerate().filter_map(|(m, &k)| tone_power(rx, start + m * symbol + guard, period, sh.tone_hz(k) + hz)).sum() };
    let offset_hz = (-8..=8).map(|i| coarse + 2.0 * i as f32).max_by(|&a, &b| pattern_power(f64::from(a)).total_cmp(&pattern_power(f64::from(b)))).unwrap();
    // The SNR. A tone of power Ps gives PERIOD^2 * Ps in its bin, and noise of
    // variance v a sample gives PERIOD * v. The noise in 2400 Hz is v / 5.
    let (tone, noise) = if narrow {
        // 500 profile: the band has no room for a median. The noise is the
        // power of the three tones that the pattern does not send; they are
        // orthogonal to its tone.
        let (mut on, mut off, mut n) = (0f32, 0f32, 0usize);
        for (m, &k) in pat.iter().enumerate() {
            let at = start + m * symbol + guard;
            let Some(p) = tone_power(rx, at, period, sh.tone_hz(k) + f64::from(offset_hz)) else { continue };
            on += p;
            off += (0..tones).filter(|&j| j != k).filter_map(|j| tone_power(rx, at, period, sh.tone_hz(j) + f64::from(offset_hz))).sum::<f32>() / (tones - 1) as f32;
            n += 1;
        }
        let noise = off / n.max(1) as f32;
        ((on / n.max(1) as f32 - noise).max(1e-3 * noise), noise)
    } else {
        let noise = (0..sync).map(|m| floor[t + guard / STEP + m * per_symbol]).sum::<f32>() / sync as f32;
        ((sum / hits as f32 - noise).max(1e-3 * noise), noise)
    };
    let snr_db = 10.0 * (tone / period as f32 / noise.max(1e-30) * (FS / SNR_BW_HZ) as f32).log10();
    // The delay span. On one path, a tone period keeps all of its power while
    // it is inside the symbol: a range of start positions as long as the
    // guard. A second path makes the range shorter by its delay.
    let span_ms = if narrow {
        let power_at = |shift: isize| -> f32 {
            pat.iter()
                .enumerate()
                .filter_map(|(m, &k)| {
                    let at = usize::try_from((start + m * symbol + guard) as isize + shift).ok()?;
                    tone_power(rx, at, period, sh.tone_hz(k) + f64::from(offset_hz))
                })
                .sum::<f32>()
                - sync as f32 * noise
        };
        let curve: Vec<f32> = (-(guard as isize) - 48..=64).step_by(SPAN_STEP).map(power_at).collect();
        let peak = curve.iter().copied().fold(0.0, f32::max);
        let wide = curve.iter().filter(|&&v| v >= SPAN_LEVEL * peak).count() * SPAN_STEP;
        (guard + SPAN_EDGES).saturating_sub(wide) as f32 / FS as f32 * 1e3
    } else {
        0.0
    };
    // The header word.
    let word_at = start + sync * symbol;
    let body = start + (sync + word_symbols * sh.parts) * symbol;
    if body > rx.len() {
        return Err(body);
    }
    let part = derotate(rx, word_at, body - word_at, offset_hz);
    // The power of each of the 16 values in each symbol of the word.
    let power: Vec<[f32; 16]> = (0..word_symbols)
        .map(|m| {
            let tones_at = |part_no: usize| -> Vec<f32> { (0..tones).map(|k| tone_power(&part, (m * sh.parts + part_no) * symbol + guard, period, sh.tone_hz(k)).unwrap_or(0.0)).collect() };
            let first = tones_at(0);
            let mut p = [0f32; 16];
            if sh.parts == 1 {
                p.copy_from_slice(&first);
            } else {
                let second = tones_at(1);
                for (v, slot) in p.iter_mut().enumerate() {
                    let [a, b] = sh.tones_of(v);
                    *slot = first[a] + second[b];
                }
            }
            p
        })
        .collect();
    let strongest: Vec<usize> = power.iter().map(|p| (0..16).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap()).collect();
    let mask = sh.mask();
    let (word, symbols) = (0..1u16 << if ack { ACK_WORD_BITS } else { WORD_BITS })
        .map(|w| (w, sh.word_symbols(w, &mask)))
        .max_by(|a, b| {
            let sum = |t: &[usize; WORD_SYMBOLS]| t.iter().zip(&power).map(|(&k, p)| p[k]).sum::<f32>();
            sum(&a.1).total_cmp(&sum(&b.1))
        })
        .unwrap();
    if symbols.iter().zip(&strongest).filter(|(a, b)| a == b).count() < form.map_or(WORD_HITS, |f| f.word_hits) {
        return Err(0);
    }
    Ok(Found { word, body, offset_hz, snr_db, hits, ack, short: form == Some(ACK_SHORT), span_ms })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fast::band_filter;
    use crate::mfsk::Mfsk;
    use decarq_chan::pass;

    const BODY: Mfsk = Mfsk::new(16, 48);

    fn body_bits() -> Vec<u8> {
        let mut rng = Rng::new(9);
        (0..400).map(|_| rng.bit()).collect()
    }

    fn burst(word: u16) -> Vec<C32> {
        let mut tx = head(false, word);
        tx.extend(BODY.modulate(&body_bits()));
        band_filter(&tx)
    }

    /// The pattern and the word at a low SNR on the flutter channels, with an
    /// offset of 37 Hz. At 10 dB the body after it gives its bits back.
    #[test]
    fn the_pattern_is_found_on_flutter_channels() {
        let tx = burst(0xA53);
        for (key, snr, least) in [("awgn", -8.0, 9), ("flutter", -6.0, 7), ("hd", -4.0, 6), ("flutter", 10.0, 10), ("awgn", 10.0, 10)] {
            let model = decarq_chan::model(key).unwrap();
            let mut good = 0;
            for seed in 0..10 {
                let rx = pass(&tx, &model, snr, 37.0, 100 + seed);
                if let Ok(f) = find(false, &rx) {
                    assert_eq!(f.word, 0xA53, "{key}");
                    // A Doppler spread of 25 Hz moves the tones of a short burst.
                    assert!((f.offset_hz - 37.0).abs() < if key == "awgn" { 15.0 } else { 25.0 }, "{key} {}", f.offset_hz);
                    if snr > 0.0 {
                        let bits = body_bits();
                        let part = derotate(&rx, f.body, BODY.burst_len(bits.len()), f.offset_hz);
                        let wrong = bits.iter().zip(BODY.demodulate(&part, bits.len())).filter(|&(&b, l)| (b == 0) != (l > 0.0)).count();
                        assert!(wrong <= if key == "awgn" { 0 } else { 40 }, "{key}: {wrong} wrong bits");
                    }
                    good += 1;
                }
            }
            println!("{key} {snr} dB: found {good} of 10");
            assert!(good >= least, "{key} {snr}: {good}");
        }
    }

    /// The 500 Hz pattern and word at a low SNR, with an offset of 37 Hz, and
    /// the SNR that the search reads on white noise.
    #[test]
    fn the_narrow_pattern_is_found_on_flutter_channels() {
        use crate::fast::band_filter_narrow;
        let body = Mfsk::narrow(8, 48);
        let mut tx = head(true, 0xA53);
        tx.extend(body.modulate(&body_bits()));
        let tx = band_filter_narrow(&tx);
        for (key, snr, least) in [("awgn", -8.0, 9), ("flutter", -6.0, 7), ("hd", -4.0, 6), ("flutter", 10.0, 10), ("awgn", 10.0, 10), ("awgn", 0.0, 10)] {
            let model = decarq_chan::model(key).unwrap();
            let (mut good, mut read) = (0, Vec::new());
            for seed in 0..10 {
                let rx = pass(&tx, &model, snr, 37.0, 100 + seed);
                if let Ok(f) = find(true, &rx) {
                    assert_eq!(f.word, 0xA53, "{key}");
                    assert!((f.offset_hz - 37.0).abs() < if key == "awgn" { 15.0 } else { 25.0 }, "{key} {}", f.offset_hz);
                    if snr > 0.0 {
                        let bits = body_bits();
                        let part = derotate(&rx, f.body, body.burst_len(bits.len()), f.offset_hz);
                        let wrong = bits.iter().zip(body.demodulate(&part, bits.len())).filter(|&(&b, l)| (b == 0) != (l > 0.0)).count();
                        assert!(wrong <= if key == "awgn" { 0 } else { 40 }, "{key}: {wrong} wrong bits");
                    }
                    read.push(f.snr_db);
                    good += 1;
                }
            }
            let mean = read.iter().sum::<f32>() / read.len().max(1) as f32;
            println!("{key} {snr} dB: found {good} of 10, reads {mean:.1} dB");
            assert!(good >= least, "{key} {snr}: {good}");
            if key == "awgn" {
                assert!((mean - snr).abs() < 2.0, "{key} {snr}: reads {mean}");
            }
        }
        // The ACK burst: its own pattern and a word of 14 bits.
        let ack = band_filter_narrow(&ack_head(ACK_LONG, 0x2B6D));
        for (key, snr, least) in [("awgn", -8.0, 9), ("flutter", -6.0, 8), ("hd", -4.0, 7), ("flutter", 10.0, 10)] {
            let model = decarq_chan::model(key).unwrap();
            let mut good = 0;
            for seed in 0..10 {
                if let Ok(f) = find(true, &pass(&ack, &model, snr, -20.0, 200 + seed)) {
                    assert!(f.ack && f.word == 0x2B6D, "{key}: {f:?}");
                    good += 1;
                }
            }
            println!("ACK {key} {snr} dB: found {good} of 10");
            assert!(good >= least, "{key} {snr}: {good}");
        }
        assert!(!find(true, &pass(&tx, &decarq_chan::model("awgn").unwrap(), 10.0, 0.0, 1)).unwrap().ack);
        // The delay span from the ACK burst.
        for (key, snr) in [("awgn", 0.0), ("awgn", 12.0), ("flutter", 0.0), ("flutter", 12.0), ("fast", 6.0), ("mq", 6.0), ("mm", 6.0), ("md", 6.0), ("hm", 6.0), ("hd", 0.0), ("hd", 12.0)] {
            let model = decarq_chan::model(key).unwrap();
            let mut spans: Vec<f32> = (0..12).filter_map(|seed| find(true, &pass(&ack, &model, snr, 10.0, 400 + seed)).ok()).map(|f| f.span_ms).collect();
            spans.sort_by(f32::total_cmp);
            println!("span {key} {snr} dB: {spans:.1?}");
        }
        // Noise, a wide head and a narrow MFSK body do not give the pattern.
        let mut rng = Rng::new(3);
        let noise: Vec<C32> = (0..120_000).map(|_| rng.gauss()).collect();
        assert!(find(true, &noise).is_err());
        assert!(find(true, &head(false, 5)).is_err());
        assert!(find(false, &head(true, 5)).is_err());
        let bits: Vec<u8> = (0..4000).map(|_| rng.bit()).collect();
        assert!(find(true, &body.modulate(&bits)).is_err());
        // The burst has less than -50 dB of its power outside +-330 Hz.
        let n = 4096;
        let (mut out, mut all) = (0f64, 0f64);
        for block in tx.chunks_exact(n) {
            let mut y: Vec<C32> = block.iter().enumerate().map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())).collect();
            fft(&mut y, false);
            for (k, v) in y.iter().enumerate() {
                let hz = (if k < n / 2 { k as f32 } else { k as f32 - n as f32 }) * 12_000.0 / n as f32;
                all += f64::from(v.norm_sqr());
                if hz.abs() > 330.0 {
                    out += f64::from(v.norm_sqr());
                }
            }
        }
        let db = 10.0 * (out / all).log10();
        let crest = 10.0 * (tx.iter().map(|v| v.norm_sqr()).fold(0.0, f32::max) / decarq_core::power(&tx)).log10();
        println!("outside {db:.1} dB, crest {crest:.1} dB");
        assert!(db < -50.0, "{db}");
    }

    /// The short ACK form against the long one, and what the pattern of a
    /// data burst reads at the same SNR.
    ///
    /// Candidates that are not forms (measured, found of 40 at -4, 0, 4 and
    /// 10 dB on `hd`; the short form has 29, 38, 40, 40):
    ///
    /// - A pattern of 24 symbols (0.75 s): 12, 34, 39, 40.
    /// - A pattern of 48 symbols (1.07 s): 27, 40, 40, 40.
    /// - The full word after a pattern of 32 symbols (1.28 s): 34, 39, 40, 40.
    #[test]
    fn the_short_ack_is_found() {
        use crate::fast::band_filter_narrow;
        let cases = [("awgn", -8.0), ("awgn", -6.0), ("flutter", 0.0), ("flutter", 4.0), ("hd", 0.0), ("hd", 4.0), ("hd", 10.0), ("hm", 4.0), ("mm", 4.0)];
        let data = band_filter_narrow(&head(true, 0xA53));
        let long = band_filter_narrow(&ack_head(ACK_LONG, 0x2B6D));
        let short = band_filter_narrow(&ack_head(ACK_SHORT, 0x2B6D));
        assert_eq!(ACK_SHORT.samples() * 2, ACK_LONG.samples());
        for (key, snr) in cases {
            let model = decarq_chan::model(key).unwrap();
            let found: Vec<Found> = (0..40).filter_map(|seed| find(true, &pass(&data, &model, snr, -20.0, 900 + seed)).ok()).collect();
            let n = found.len().max(1) as f32;
            let hits = found.iter().map(|f| f.hits as f32 / 64.0).sum::<f32>() / n;
            let reads = found.iter().map(|f| f.snr_db).sum::<f32>() / n;
            let count = |tx: &[C32], is_short: bool| (0..40).filter(|seed| find(true, &pass(tx, &model, snr, -20.0, 500 + seed)).is_ok_and(|f| f.ack && f.short == is_short && f.word == 0x2B6D)).count();
            let (l, s) = (count(&long, false), count(&short, true));
            println!("{key} {snr} dB: data pattern hits {hits:.2}, reads {reads:.1} dB; long ACK {l} of 40, short ACK {s} of 40");
            // The link sends the short form from hits of 0.93.
            if hits >= 0.93 {
                assert!(s >= 39, "{key} {snr}: {s}");
            }
            assert!(l >= 39, "{key} {snr}: {l}");
        }
    }

    /// The Doppler reading from the tones: low on a steady path, high on the
    /// flutter channels. The link uses 10 and 12 Hz as its limits.
    #[test]
    fn the_tones_tell_a_steady_path_from_a_fast_one() {
        let mut rng = Rng::new(4);
        let bits: Vec<u8> = (0..2048).map(|_| rng.bit()).collect();
        // The plain level, and four tone groups with the long guard.
        for body in [BODY, Mfsk { tones: 16, guard: 96, groups: 4, narrow: false, sets: 1 }] {
            let mut tx = head(false, 1);
            tx.extend(body.modulate(&bits));
            let tx = band_filter(&tx);
            for (key, snr, fast) in [("awgn", -4.0, false), ("awgn", 2.0, false), ("awgn", 12.0, false), ("mm", 6.0, false), ("flutter", 0.0, true), ("flutter", 12.0, true), ("hd", 6.0, true), ("hd", 12.0, true)] {
                let model = decarq_chan::model(key).unwrap();
                let mut readings = Vec::new();
                for seed in 0..8 {
                    let rx = pass(&tx, &model, snr, 0.0, 300 + seed);
                    if let Ok(f) = find(false, &rx) {
                        let part = derotate(&rx, f.body, body.burst_len(bits.len()), f.offset_hz);
                        readings.push(body.fade_hz(&part, bits.len()));
                    }
                }
                readings.sort_by(f32::total_cmp);
                println!("{} groups, {key} {snr} dB: {readings:.1?}", body.groups);
                let median = readings[readings.len() / 2];
                assert_eq!(median > 11.0, fast, "{key} {snr}: {median}");
            }
        }
    }

    /// The burst has less than -50 dB of its power outside +-1500 Hz.
    #[test]
    fn the_burst_stays_in_its_band() {
        let tx = burst(0x123);
        let n = 4096;
        let (mut out, mut all) = (0f64, 0f64);
        for block in tx.chunks_exact(n) {
            let mut y: Vec<C32> = block.iter().enumerate().map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())).collect();
            fft(&mut y, false);
            for (k, v) in y.iter().enumerate() {
                let hz = (if k < n / 2 { k as f32 } else { k as f32 - n as f32 }) * 12_000.0 / n as f32;
                all += f64::from(v.norm_sqr());
                if hz.abs() > 1500.0 {
                    out += f64::from(v.norm_sqr());
                }
            }
        }
        let db = 10.0 * (out / all).log10();
        let crest = 10.0 * (tx.iter().map(|v| v.norm_sqr()).fold(0.0, f32::max) / decarq_core::power(&tx)).log10();
        println!("outside {db:.1} dB, crest {crest:.1} dB");
        assert!(db < -50.0, "{db}");
    }

    /// Noise, and bursts of other kinds, do not give the pattern.
    #[test]
    fn noise_and_other_bursts_do_not_give_the_pattern() {
        let mut rng = Rng::new(3);
        let noise: Vec<C32> = (0..120_000).map(|_| rng.gauss()).collect();
        assert!(find(false, &noise).is_err());
        // A long MFSK body: tones, but not in the order of the pattern.
        let bits: Vec<u8> = (0..16_000).map(|_| rng.bit()).collect();
        let body = Mfsk::new(16, 64).modulate(&bits);
        assert!(find(false, &body).is_err());
    }
}
