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
//! After the pattern comes a header word of 12 bits, and then the body of the
//! burst. The word is three symbols of 4 bits in a Reed-Solomon code of 16
//! symbols over GF(16), sent two times with the symbols in a different order:
//! 32 tones, of which two words have 4 or fewer in common. The receiver adds
//! the tone powers of each of the 4096 words and takes the best one.

use crate::fast::fft;
use crate::mfsk::Mfsk;
use decarq_core::{C32, FS, Rng, SNR_BW_HZ};
use std::f64::consts::TAU;

/// The tones of the pattern and of the header: 16 tones, 150 Hz apart, a guard
/// of 5.3 ms and a tone period of 6.7 ms.
pub const HEAD: Mfsk = Mfsk::new(16, 64);
/// Symbols in the pattern: 0.576 s.
pub const SYNC_SYMBOLS: usize = 48;
/// Bits of the header word, and its symbols: 0.384 s.
pub const WORD_BITS: usize = 12;
const WORD_SYMBOLS: usize = 32;
/// The word counts as right when its tone is the strongest of the 16 in this
/// many of its 32 symbols (draft).
const WORD_HITS: usize = 9;
const TONES: usize = 16;
const PERIOD: usize = 80;
const SYMBOL: usize = 144;
const GUARD: usize = SYMBOL - PERIOD;
/// The search looks at a tone period each `STEP` samples (1.3 ms).
const STEP: usize = 16;
/// FFT length of the search: bins of 23.4 Hz.
const NFFT: usize = 512;
/// The search covers this many bins each side: +-117 Hz.
const SHIFTS: isize = 5;
/// The pattern counts as found when its tone is the strongest of the 16 in
/// this many of the 48 symbols. In noise each symbol is right with the
/// probability 1 / 16: 18 or more of 48 has the probability 1.6e-9 (derived,
/// binomial tail), and a search of 10 s has about 1e5 positions and offsets.
/// The CRC of the header word then removes 65535 of 65536 of those.
const MIN_HITS: usize = 18;

/// Samples of the pattern and of the header word.
pub const HEAD_LEN: usize = (SYNC_SYMBOLS + WORD_SYMBOLS) * SYMBOL;

fn tone_hz(k: usize) -> f64 {
    (k as f64 - (TONES - 1) as f64 / 2.0) * 2400.0 / TONES as f64
}

/// The tone of each symbol: a fixed random sequence in which a tone and the
/// next one are 3 or more tones apart.
fn pattern() -> [usize; SYNC_SYMBOLS] {
    let mut rng = Rng::new(0x5C0_57A5);
    let mut out = [0usize; SYNC_SYMBOLS];
    let mut last = usize::MAX;
    for v in out.iter_mut() {
        loop {
            let k = (rng.next_u64() >> 32) as usize % TONES;
            if last == usize::MAX || k.abs_diff(last) >= 3 {
                *v = k;
                last = k;
                break;
            }
        }
    }
    out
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

/// The 32 tones of a header word. Symbols 0 to 15: the polynomial with the
/// three parts of the word as its coefficients, at each element of GF(16).
/// Symbols 16 to 31: the same with the coefficients in a different order. Two
/// polynomials of degree 2 agree at 2 points or fewer. A fixed tone is added
/// to each symbol, so no word is one steady tone.
fn word_tones(word: u16) -> [usize; WORD_SYMBOLS] {
    let a = [usize::from(word >> 8 & 15), usize::from(word >> 4 & 15), usize::from(word & 15)];
    let mask = pattern();
    let mut out = [0usize; WORD_SYMBOLS];
    for (j, v) in out.iter_mut().enumerate() {
        let x = j % 16;
        let c = if j < 16 { [a[0], a[1], a[2]] } else { [a[2], a[0], a[1]] };
        *v = c[0] ^ gf_mul(c[1], x) ^ gf_mul(c[2], gf_mul(x, x)) ^ mask[j];
    }
    out
}

/// The pattern and the header word, at unit amplitude. The body of the burst
/// comes directly after it.
pub fn head(word: u16) -> Vec<C32> {
    let mut out = Vec::with_capacity(HEAD_LEN);
    let mut phase = 0f64;
    for k in pattern().into_iter().chain(word_tones(word)) {
        let step = TAU * tone_hz(k) / FS;
        for _ in 0..SYMBOL {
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

/// Looks for the pattern in `rx`. `Err(n)`: the pattern is there, but the
/// header word needs `n` samples; `Err(0)`: no pattern, or the header word
/// does not decode.
pub fn find(rx: &[C32]) -> Result<Found, usize> {
    let positions = if rx.len() < PERIOD { 0 } else { (rx.len() - PERIOD) / STEP + 1 };
    let per_symbol = SYMBOL / STEP;
    if positions < SYNC_SYMBOLS * per_symbol {
        return Err(0);
    }
    // Bin of each tone at shift 0, and the bins of the band for the noise.
    let bin = |hz: f64, shift: isize| -> usize { ((hz * NFFT as f64 / FS).round() as isize + shift).rem_euclid(NFFT as isize) as usize };
    let shifts = (2 * SHIFTS + 1) as usize;
    // At each position and shift: the strongest of the 16 tones and its power.
    let mut best = vec![(0u8, 0f32); positions * shifts];
    let mut floor = vec![0f32; positions];
    let band: Vec<usize> = (-51isize..=51).map(|k| k.rem_euclid(NFFT as isize) as usize).collect();
    let mut x = vec![C32::ZERO; NFFT];
    let mut sorted = vec![0f32; band.len()];
    for p in 0..positions {
        x.iter_mut().for_each(|v| *v = C32::ZERO);
        x[..PERIOD].copy_from_slice(&rx[p * STEP..p * STEP + PERIOD]);
        fft(&mut x, false);
        for (d, slot) in best[p * shifts..(p + 1) * shifts].iter_mut().enumerate() {
            let shift = d as isize - SHIFTS;
            *slot = (0..TONES).map(|k| (k as u8, x[bin(tone_hz(k), shift)].norm_sqr())).fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        }
        // The median of the bins of the band is the noise, with a tone or not:
        // a tone fills about 7 of the 103 bins. The median of an exponential
        // variable is ln 2 times its mean.
        for (s, &b) in sorted.iter_mut().zip(&band) {
            *s = x[b].norm_sqr();
        }
        sorted.sort_by(f32::total_cmp);
        floor[p] = sorted[sorted.len() / 2] / std::f32::consts::LN_2;
    }
    // Each start position and shift: hits, and the power of the pattern tones.
    let pat = pattern();
    let starts = positions - (SYNC_SYMBOLS - 1) * per_symbol - GUARD / STEP;
    let score = |t: usize, d: usize| -> (usize, f32) {
        let (mut hits, mut sum) = (0, 0f32);
        for (m, &k) in pat.iter().enumerate() {
            let (tone, power) = best[(t + GUARD / STEP + m * per_symbol) * shifts + d];
            if usize::from(tone) == k {
                hits += 1;
                sum += power;
            }
        }
        (hits, sum)
    };
    let mut top = (0usize, 0f32, 0usize, 0usize);
    for t in 0..starts {
        for d in 0..shifts {
            let (hits, sum) = score(t, d);
            if hits >= MIN_HITS && sum > top.1 {
                top = (hits, sum, t, d);
            }
        }
    }
    let (hits, sum, t, d) = top;
    if hits < MIN_HITS {
        return Err(0);
    }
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
    let coarse = ((d as isize - SHIFTS) as f32 + fine) * (FS / NFFT as f64) as f32;
    // A finer search on the tones of the pattern, 2 Hz apart.
    let tone_power = |hz: f64| -> f32 {
        pat.iter()
            .enumerate()
            .filter_map(|(m, &k)| {
                let at = start + m * SYMBOL + GUARD;
                let step = -TAU * (tone_hz(k) + hz) / FS;
                Some(rx.get(at..at + PERIOD)?.iter().enumerate().map(|(n, s)| s * C32::new((step * n as f64).cos() as f32, (step * n as f64).sin() as f32)).sum::<C32>().norm_sqr())
            })
            .sum()
    };
    let offset_hz = (-8..=8).map(|i| coarse + 2.0 * i as f32).max_by(|&a, &b| tone_power(f64::from(a)).total_cmp(&tone_power(f64::from(b)))).unwrap();
    // The SNR. A tone of power Ps gives PERIOD^2 * Ps in its bin, and noise of
    // variance v a sample gives PERIOD * v. The noise in 2400 Hz is v / 5.
    let noise = (0..SYNC_SYMBOLS).map(|m| floor[t + GUARD / STEP + m * per_symbol]).sum::<f32>() / SYNC_SYMBOLS as f32;
    let tone = (sum / hits as f32 - noise).max(1e-3 * noise);
    let snr_db = 10.0 * (tone / PERIOD as f32 / noise.max(1e-30) * (FS / SNR_BW_HZ) as f32).log10();
    // The header word.
    let word_at = start + SYNC_SYMBOLS * SYMBOL;
    let body = start + HEAD_LEN;
    if body > rx.len() {
        return Err(body);
    }
    let part = derotate(rx, word_at, body - word_at, offset_hz);
    // The power of each tone in each symbol of the word.
    let power: Vec<[f32; TONES]> = (0..WORD_SYMBOLS)
        .map(|m| {
            let x = &part[m * SYMBOL + GUARD..(m + 1) * SYMBOL];
            let mut p = [0f32; TONES];
            for (k, v) in p.iter_mut().enumerate() {
                let step = -TAU * tone_hz(k) / FS;
                *v = x.iter().enumerate().map(|(n, s)| s * C32::new((step * n as f64).cos() as f32, (step * n as f64).sin() as f32)).sum::<C32>().norm_sqr();
            }
            p
        })
        .collect();
    let strongest: Vec<usize> = power.iter().map(|p| (0..TONES).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap()).collect();
    let (word, tones) = (0..1u16 << WORD_BITS)
        .map(|w| (w, word_tones(w)))
        .max_by(|a, b| {
            let sum = |t: &[usize; WORD_SYMBOLS]| t.iter().zip(&power).map(|(&k, p)| p[k]).sum::<f32>();
            sum(&a.1).total_cmp(&sum(&b.1))
        })
        .unwrap();
    if tones.iter().zip(&strongest).filter(|(a, b)| a == b).count() < WORD_HITS {
        return Err(0);
    }
    Ok(Found { word, body, offset_hz, snr_db, hits })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fast::band_filter;
    use decarq_chan::pass;

    const BODY: Mfsk = Mfsk::new(16, 48);

    fn body_bits() -> Vec<u8> {
        let mut rng = Rng::new(9);
        (0..400).map(|_| rng.bit()).collect()
    }

    fn burst(word: u16) -> Vec<C32> {
        let mut tx = head(word);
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
                if let Ok(f) = find(&rx) {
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

    /// The Doppler reading from the tones: low on a steady path, high on the
    /// flutter channels. The link uses 10 and 12 Hz as its limits.
    #[test]
    fn the_tones_tell_a_steady_path_from_a_fast_one() {
        let mut rng = Rng::new(4);
        let bits: Vec<u8> = (0..2048).map(|_| rng.bit()).collect();
        // The plain level, and four tone groups with the long guard.
        for body in [BODY, Mfsk { tones: 16, guard: 96, groups: 4 }] {
            let mut tx = head(1);
            tx.extend(body.modulate(&bits));
            let tx = band_filter(&tx);
            for (key, snr, fast) in [("awgn", -4.0, false), ("awgn", 2.0, false), ("awgn", 12.0, false), ("mm", 6.0, false), ("flutter", 0.0, true), ("flutter", 12.0, true), ("hd", 6.0, true), ("hd", 12.0, true)] {
                let model = decarq_chan::model(key).unwrap();
                let mut readings = Vec::new();
                for seed in 0..8 {
                    let rx = pass(&tx, &model, snr, 0.0, 300 + seed);
                    if let Ok(f) = find(&rx) {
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
        assert!(find(&noise).is_err());
        // A long MFSK body: tones, but not in the order of the pattern.
        let bits: Vec<u8> = (0..16_000).map(|_| rng.bit()).collect();
        let body = Mfsk::new(16, 64).modulate(&bits);
        assert!(find(&body).is_err());
    }
}
