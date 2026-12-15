//! The preamble of a burst, and the sounding that the receiver gets from it
//! (DESIGN.md section 3).
//!
//! A preamble is one m-sequence, sent some periods in sequence. The first periods
//! all have the sign +1: there the periodic autocorrelation is ideal, so the
//! channel impulse response is clean. The last 8 periods have the signs of
//! [`TAIL`]: they mark the end of the preamble.

use crate::codes::m_sequence;
use crate::pulse;
use decarq_core::{C32, FS, Profile, SNR_BW_HZ};
use std::f64::consts::TAU;

/// Signs of the last 8 periods. An exhaustive search found this as the pattern
/// with the lowest off-peak correlation of the period-to-period sign changes
/// (19 against a peak of 31 for 24 leading periods; 2 against 7 for the tail alone).
pub const TAIL: [f32; 8] = [-1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0];

/// Largest frequency offset that the search covers, Hz (DESIGN.md: ±100 Hz).
pub const MAX_OFFSET_HZ: f64 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preamble {
    pub profile: Profile,
    /// Periods with the sign +1 before the tail.
    pub plus: usize,
}

impl Preamble {
    /// The preamble of a connect burst (draft): about 1 s.
    pub fn connect(profile: Profile) -> Self {
        Self { profile, plus: if profile == Profile::P500 { 8 } else { 24 } }
    }

    /// The preamble of a burst inside a link, at a good SNR (draft): 4 periods
    /// and the tail, 0.38 s in the 2400 profile.
    pub fn short(profile: Profile) -> Self {
        Self { profile, plus: 4 }
    }

    /// Chips in one period.
    pub fn code_len(&self) -> usize {
        if self.profile == Profile::P500 { 31 } else { 63 }
    }

    pub fn periods(&self) -> usize {
        self.plus + TAIL.len()
    }

    /// Samples in one period.
    pub fn period(&self) -> usize {
        self.code_len() * self.profile.sps()
    }

    pub fn chip_count(&self) -> usize {
        self.periods() * self.code_len()
    }

    pub fn seconds(&self) -> f64 {
        (self.periods() * self.period()) as f64 / FS
    }

    fn signs(&self) -> Vec<f32> {
        let mut s = vec![1.0; self.plus];
        s.extend(TAIL);
        s
    }

    pub fn chips(&self) -> Vec<C32> {
        let code = m_sequence(self.code_len());
        self.signs().iter().flat_map(|&s| code.iter().map(move |&c| C32::new(c * s, 0.0))).collect()
    }
}

/// One sample of the measured channel impulse response.
#[derive(Clone, Copy, Debug)]
pub struct Tap {
    /// Delay in samples, from the strongest path of the search.
    pub delay: isize,
    /// Mean power, noise removed. A single steady path of amplitude 1 gives 1.
    pub power: f32,
}

/// The chips of the preamble as equalised symbols, for a display: BPSK, at
/// +1 and -1 on a clean channel. At most `max` points, spread evenly.
///
/// The preamble repeats one m-sequence, so each period is cyclic. The
/// correlation of a period with the sequence gives the channel with all its
/// paths (the sequence has the ideal periodic autocorrelation). An MMSE
/// equaliser in the frequency domain then removes the echoes. With the
/// strongest path only, a second path showed as four groups of points.
pub fn chip_points(pre: &Preamble, mf: &[C32], s: &Sounding, max: usize) -> Vec<C32> {
    equalised(pre, mf, s, max, false)
}

/// As [`chip_points`], despread: one symbol for each period of the
/// preamble, at +1 or -1 (the signs of the tail) on a clean channel.
pub fn period_points(pre: &Preamble, mf: &[C32], s: &Sounding) -> Vec<C32> {
    equalised(pre, mf, s, usize::MAX, true)
}

fn equalised(pre: &Preamble, mf: &[C32], s: &Sounding, max: usize, despread: bool) -> Vec<C32> {
    let sps = pre.profile.sps();
    let chips = pre.chips();
    let n = pre.code_len();
    let code = m_sequence(n);
    // Start a little before the first path, so all paths are causal.
    let early = s.taps.iter().map(|t| t.delay).min().unwrap_or(0).min(0);
    let step = -TAU * f64::from(s.offset_hz) / FS;
    let at = |j: usize| -> Option<C32> {
        let i = s.origin as isize + (j * sps) as isize + early;
        (i >= 0).then(|| mf.get(i as usize)).flatten().map(|v| v * rot(step * i as f64))
    };
    // The DFT of n points; n is 31 or 63, so the direct sum is cheap.
    let table: Vec<C32> = (0..n).map(|k| rot(-TAU * k as f64 / n as f64)).collect();
    let dft = |x: &[C32], inverse: bool| -> Vec<C32> {
        (0..n)
            .map(|k| {
                let sum: C32 = x.iter().enumerate().map(|(i, v)| v * if inverse { table[(i * k) % n].conj() } else { table[(i * k) % n] }).sum();
                if inverse { sum / n as f32 } else { sum }
            })
            .collect()
    };
    let code_f = dft(&code.iter().map(|&c| C32::new(c, 0.0)).collect::<Vec<_>>(), false);
    let noise = 10f32.powf(-s.snr_db.clamp(-10.0, 40.0) / 10.0);
    let stride = chips.len().div_ceil(max.max(1)).max(1);
    let mut out = Vec::new();
    for (p, period) in chips.chunks(n).enumerate() {
        if period.len() < n {
            break;
        }
        let base = p * n;
        let Some(got) = (0..n).map(|j| at(base + j)).collect::<Option<Vec<C32>>>() else { continue };
        let sign = period[0].re * code[0];
        let y = dft(&got, false);
        // Channel in the frequency domain: Y / C. The sequence has almost the
        // same power in each bin but bin 0, which stays out.
        let h: Vec<C32> = y.iter().zip(&code_f).enumerate().map(|(k, (y, c))| if k == 0 { C32::ZERO } else { y / (c * sign) }).collect();
        let mean = h.iter().map(|v| v.norm_sqr()).sum::<f32>() / (n - 1) as f32;
        if mean == 0.0 {
            continue;
        }
        // The estimate of one period has the noise of that period in it: smooth
        // it to the first third of the period (10 ms in the 2400 profile).
        let mut taps = dft(&h, true);
        taps.iter_mut().enumerate().for_each(|(i, t)| {
            if i > n / 3 {
                *t = C32::ZERO;
            }
        });
        let h = dft(&taps, false);
        let x: Vec<C32> = y.iter().zip(&h).enumerate().map(|(k, (y, h))| if k == 0 { C32::ZERO } else { y * h.conj() / (h.norm_sqr() + noise * mean) }).collect();
        let eq = dft(&x, true);
        // Bin 0 is the mean of the chips, 1 / n of a sequence: put it back.
        let dc = sign * code.iter().sum::<f32>() / n as f32;
        if despread {
            // One symbol for the period: the chips times the sequence.
            out.push(eq.iter().zip(&code).map(|(v, c)| (v + dc) * *c).sum::<C32>() / n as f32);
        } else {
            out.extend(eq.iter().enumerate().filter(|(j, _)| (base + j).is_multiple_of(stride)).map(|(_, v)| v + dc));
        }
    }
    // The equaliser makes the signal smaller at a low SNR. The mean of |re| is
    // the amplitude of the BPSK chips: scale it to 1.
    let axis = out.iter().map(|v| v.re.abs()).sum::<f32>() / out.len().max(1) as f32;
    for v in out.iter_mut() {
        *v /= axis.max(1e-30);
    }
    out
}

/// What the receiver learns from a preamble.
#[derive(Clone, Debug)]
pub struct Sounding {
    /// Index in the matched-filter output of chip 0 of period 0, at delay 0.
    pub origin: usize,
    /// Offset that is still in the matched-filter output, Hz.
    pub offset_hz: f32,
    /// Offset of the received signal, Hz: what [`acquire`] removed plus `offset_hz`.
    pub carrier_hz: f32,
    /// SNR with the noise in 2400 Hz.
    pub snr_db: f32,
    /// First to last significant path, ms.
    pub delay_span_ms: f32,
    pub delay_rms_ms: f32,
    /// Doppler spread, twice the standard deviation of the Doppler spectrum, Hz.
    pub doppler_hz: f32,
    /// Peak of the search over its mean: how sure the detection is.
    pub quality: f32,
    pub taps: Vec<Tap>,
    /// Power against delay, above the noise floor, one value for each sample.
    /// The first value is at the delay `profile_start` (samples).
    pub profile: Vec<f32>,
    pub profile_start: isize,
}

impl Sounding {
    /// Rake fingers: the strongest taps that are a chip or more apart.
    pub fn fingers(&self, sps: usize, max: usize) -> Vec<isize> {
        let mut taps = self.taps.clone();
        taps.sort_by(|a, b| b.power.total_cmp(&a.power));
        let mut out: Vec<isize> = Vec::new();
        for t in taps {
            if out.len() < max && out.iter().all(|&d| (d - t.delay).unsigned_abs() >= sps) {
                out.push(t.delay);
            }
        }
        out
    }
}

fn rot(phase: f64) -> C32 {
    C32::new(phase.cos() as f32, phase.sin() as f32)
}

/// Despread one period: the response at `delays` samples from `base`.
fn despread(mf: &[C32], base: isize, sps: usize, code: &[C32], delays: std::ops::Range<isize>) -> Option<Vec<C32>> {
    let last = base + delays.end - 1 + ((code.len() - 1) * sps) as isize;
    if base + delays.start < 0 || last >= mf.len() as isize {
        return None;
    }
    let inv = 1.0 / code.len() as f32;
    Some(
        delays
            .map(|d| {
                let s = (base + d) as usize;
                code.iter().enumerate().map(|(k, &c)| mf[s + k * sps] * c).sum::<C32>() * inv
            })
            .collect(),
    )
}

/// The short preamble is the end of the long one. This tells if the code is on
/// the air also before the preamble that `acquire` found: the burst then has
/// the long preamble. `mf` and `s` come from `acquire` with the short preamble.
pub fn longer(pre: &Preamble, mf: &[C32], s: &Sounding) -> bool {
    let sps = pre.profile.sps();
    let n = pre.period() as isize;
    let code: Vec<C32> = m_sequence(pre.code_len()).iter().map(|&c| rot(0.0) * c).collect();
    let Some(tap) = s.taps.iter().max_by(|a, b| a.power.total_cmp(&b.power)) else { return false };
    let at = |p: isize| despread(mf, s.origin as isize + p * n + tap.delay, sps, &code, 0..1).map(|h| h[0].norm_sqr());
    let mean = |range: std::ops::Range<isize>| -> Option<f32> {
        let v: Option<Vec<f32>> = range.clone().map(at).collect();
        v.map(|v| v.iter().sum::<f32>() / v.len() as f32)
    };
    match (mean(-8..-4), mean(0..pre.plus as isize)) {
        (Some(before), Some(inside)) => before > 0.5 * inside,
        _ => false,
    }
}

/// From received samples to the matched-filter output and the sounding.
///
/// A signal that is off frequency is also off the centre of the matched filter,
/// which bends the pulse. So this works in two passes: find the offset, remove
/// it from the received samples, then filter and measure again.
pub fn acquire(pre: &Preamble, rx: &[C32]) -> Option<(Vec<C32>, Sounding)> {
    acquire_within(pre, rx, rx.len())
}

/// As `acquire`, but the preamble is in the first `within` samples. The
/// search takes most of the time, and a data burst is up to 9 s long.
pub fn acquire_within(pre: &Preamble, rx: &[C32], within: usize) -> Option<(Vec<C32>, Sounding)> {
    let within = within.min(rx.len());
    let first = analyse(pre, &pulse::matched(pre.profile, &rx[..within]), MAX_OFFSET_HZ)?;
    let step = -TAU * f64::from(first.offset_hz) / FS;
    let fixed: Vec<C32> = rx.iter().enumerate().map(|(i, v)| v * rot(step * i as f64)).collect();
    let mf = pulse::matched(pre.profile, &fixed);
    let mut s = analyse(pre, &mf[..within.min(mf.len())], 0.0)?;
    s.carrier_hz = first.offset_hz + s.offset_hz;
    Some((mf, s))
}

/// Find a preamble in the matched-filter output and measure the channel. The
/// search covers offsets up to `max_offset_hz` each side.
pub fn analyse(pre: &Preamble, mf: &[C32], max_offset_hz: f64) -> Option<Sounding> {
    let sps = pre.profile.sps();
    let l = pre.code_len();
    let n = pre.period();
    let total = pre.periods();
    let w = pre.plus;
    let t_period = n as f64 / FS;
    let code = m_sequence(l);

    // ---- 1. Coarse search over time and frequency, on the +1 periods.
    // A block is one period long. A frequency error of a quarter turn in a
    // period costs little, so the bins are 0.25 / T apart.
    let step = 0.25 / t_period;
    let nbins = (max_offset_hz / step).ceil() as i32;
    let blocks = (mf.len() / n).checked_sub(1)?;
    if blocks < w {
        return None;
    }
    // (peak of the windowed sum, bin, first block, delay, mean of the sum over delays)
    let mut best = (0f32, 0i32, 0usize, 0usize, 1f32);
    // The 500 profile has 30 samples for each chip. Each 5th one is enough to
    // find the peak: 6 for each chip, as in the 2400 profile.
    let thin = if pre.profile == Profile::P500 { 5 } else { 1 };
    for bin in -nbins..=nbins {
        let f = f64::from(bin) * step;
        let rc: Vec<C32> =
            code.iter().enumerate().map(|(k, &c)| rot(-TAU * f * (k * sps) as f64 / FS) * c).collect();
        let power: Vec<Vec<f32>> = (0..blocks)
            .map(|b| {
                (0..n / thin)
                    .map(|d| {
                        let at = b * n + d * thin;
                        rc.iter().enumerate().map(|(k, &c)| mf[at + k * sps] * c).sum::<C32>().norm_sqr() / (l * l) as f32
                    })
                    .collect()
            })
            .collect();
        let mut sum = vec![0f32; n / thin];
        for b in 0..blocks {
            for (s, p) in sum.iter_mut().zip(&power[b]) {
                *s += p;
            }
            if b >= w {
                for (s, p) in sum.iter_mut().zip(&power[b - w]) {
                    *s -= p;
                }
            }
            if b + 1 >= w {
                let (tau, &peak) = sum.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
                if peak > best.0 {
                    best = (peak, bin, b + 1 - w, tau * thin, sum.iter().sum::<f32>() / sum.len() as f32);
                }
            }
        }
    }
    let (peak, bin, b0, tau, mean) = best;
    let quality = peak / mean.max(1e-30);
    // Noise alone gives a sum of `w` exponential values. The limit keeps the false
    // alarms of a search over about 10^6 cells low (derived from the gamma tail).
    // The long preamble of the 500 profile has 8 such periods only. There the
    // general limit (3.3) gave a false preamble in white noise 9 % of the time
    // (measured), and 4.2 gave none in 120 s. At -12 dB on `mq`, 4.2 finds 84
    // of 100 calls, 4.7 finds 79 and 3.3 finds 92 (measured).
    let least = if pre.profile == Profile::P500 && w == 8 { 4.2 } else { 1.0 + 6.4 / (w as f32).sqrt() };
    if quality < least {
        return None;
    }
    let coarse = f64::from(bin) * step;

    // ---- 2. Responses on the period grid of the peak, some periods each side.
    let a = (b0 * n + tau) as isize;
    let lo = -(n as isize) / 4;
    let delays = lo..lo + n as isize;
    let rc: Vec<C32> =
        code.iter().enumerate().map(|(k, &c)| rot(-TAU * coarse * (k * sps) as f64 / FS) * c).collect();
    // The search window fits anywhere in the preamble (a period of the tail has
    // the same power), so the true start can be up to a tail length earlier.
    const SLACK: isize = TAIL.len() as isize + 2;
    let grid: Vec<Option<Vec<C32>>> = (-SLACK..total as isize + SLACK)
        .map(|p| {
            despread(mf, a + p * n as isize, sps, &rc, delays.clone())
                .map(|h| h.iter().map(|v| v * rot(-TAU * coarse * t_period * p as f64)).collect())
        })
        .collect();
    let at = |p: isize| grid.get((p + SLACK) as usize).and_then(|g| g.as_ref());

    // ---- 3. Where the tail is: the sign changes from period to period.
    let mut pdp0 = vec![0f32; n];
    for p in 0..w as isize {
        for (s, h) in pdp0.iter_mut().zip(at(p)?) {
            *s += h.norm_sqr();
        }
    }
    let floor0 = median(&pdp0);
    let top0 = pdp0.iter().cloned().fold(0f32, f32::max);
    let strong: Vec<usize> = (0..n).filter(|&i| pdp0[i] - floor0 > 0.5 * (top0 - floor0)).collect();
    let diff = |p: isize| -> C32 {
        match (at(p), at(p - 1)) {
            (Some(x), Some(y)) => strong.iter().map(|&i| x[i] * y[i].conj()).sum(),
            _ => C32::ZERO,
        }
    };
    let signs = pre.signs();
    let mut best_q = (0f32, 0isize, C32::ZERO);
    for q in -SLACK + 1..2 {
        let m: C32 = (1..total).map(|i| diff(q + i as isize) * (signs[i] * signs[i - 1])).sum();
        if m.norm() > best_q.0 {
            best_q = (m.norm(), q, m);
        }
    }
    let (_, mut q, m) = best_q;
    // On a channel that changes within a period, the sign changes do not show
    // and `q` is a guess. It must not put the start before the samples: the
    // caller can try the periods near the start, but not with no sounding.
    while a + q * (n as isize) < 0 {
        q += 1;
    }
    let fine = f64::from(m.arg()) / (TAU * t_period);

    // ---- 4. The final responses: signs and the fine offset removed. Only the
    // periods with +1 neighbours on each side go into the measurement: there the
    // periodic autocorrelation of the code is ideal at all delays.
    let mut g: Vec<Vec<C32>> = Vec::with_capacity(w);
    let mut period_of: Vec<usize> = Vec::with_capacity(w);
    // A short preamble has too few such periods: there all periods go in, and the
    // sign changes of the tail put a floor about 20 dB under the paths.
    let (from, to) = if w >= 8 { (1, w - 1) } else { (0, total) };
    for (p, &sign) in signs.iter().enumerate().take(to).skip(from) {
        let r = rot(-TAU * fine * t_period * p as f64) * sign;
        let Some(x) = at(q + p as isize) else { continue };
        let mut h: Vec<C32> = x.iter().map(|v| v * r).collect();
        // Away from a path, an m-sequence gives the constant -(sum of the path
        // gains) / l. Take that off (the median is not moved by the few peaks), or
        // it sets a floor under the noise measurement at high SNR.
        let re = median(&h.iter().map(|v| v.re).collect::<Vec<_>>());
        let im = median(&h.iter().map(|v| v.im).collect::<Vec<_>>());
        h.iter_mut().for_each(|v| *v -= C32::new(re, im));
        g.push(h);
        period_of.push(p);
    }
    let used = g.len();
    if used == 0 {
        return None;
    }
    let mut pdp: Vec<f32> = (0..n).map(|i| g.iter().map(|h| h[i].norm_sqr()).sum::<f32>() / used as f32).collect();
    let mut averaged = used;
    if w < 8 && pre.profile == Profile::P500 {
        // The code of 31 chips is short: the products of the sign changes are
        // about 16 dB under the path, and they counted as paths (measured on an
        // audio cable: a delay span of 44 ms). A response after the strongest
        // path holds a part of the next period, a response before it a part of
        // the previous one. So each side uses only the periods where that
        // neighbour has the same sign.
        let main = (0..n).max_by(|&a, &b| pdp[a].total_cmp(&pdp[b])).unwrap();
        let alike = |p: usize, next: bool| if next { signs.get(p + 1) } else { p.checked_sub(1).map(|b| &signs[b]) } == Some(&signs[p]);
        let side = |next: bool| -> Vec<usize> { (0..used).filter(|&k| alike(period_of[k], next)).collect() };
        let (before, after) = (side(false), side(true));
        if !before.is_empty() && !after.is_empty() {
            averaged = before.len().min(after.len());
            for (i, o) in pdp.iter_mut().enumerate().filter(|&(i, _)| i != main) {
                let rows = if i > main { &after } else { &before };
                *o = rows.iter().map(|&k| g[k][i].norm_sqr()).sum::<f32>() / rows.len() as f32;
            }
        }
    }
    let v = median(&pdp);
    let top = pdp.iter().cloned().fold(0f32, f32::max) - v;
    let limit = (5.0 * v / (averaged as f32).sqrt()).max(0.03 * top);
    let profile: Vec<f32> = pdp.iter().map(|p| p - v).collect();

    // ---- 5. Paths. Take the strongest sample, remove the pulse lobe of that path
    // from the profile, and do it again (the CLEAN method of radio astronomy,
    // on powers: the paths fade independently).
    let lobe = pulse::lobe(pre.profile);
    let half = (lobe.len() / 2) as isize;
    let mut taps: Vec<Tap> = Vec::new();
    for _ in 0..32 {
        let (i, &pk) = pdp.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        let power = pk - v;
        if power <= limit {
            break;
        }
        for (j, x) in lobe.iter().enumerate() {
            let k = i as isize + j as isize - half;
            if (0..n as isize).contains(&k) {
                pdp[k as usize] -= power * x * x;
            }
        }
        // A path between two samples leaves a rest next to its peak: add that to
        // the path, do not count it as a new one.
        let delay = i as isize + lo;
        match taps.iter_mut().find(|t| (t.delay - delay).unsigned_abs() * 2 <= sps) {
            Some(t) => t.power += power,
            None => taps.push(Tap { delay, power }),
        }
    }
    if taps.is_empty() {
        return None;
    }
    let sum_sig: f32 = taps.iter().map(|t| t.power).sum();

    // ---- 6. SNR. A path of amplitude `a` has the power a^2 here and a^2 / sps in
    // the signal. The noise of one response sample is v = sigma^2 / l.
    // So Ps / N0 = sum_sig * chip rate / (l * v).
    // A short preamble: `v` holds products of the sign changes too. The noise
    // comes from the periods with +1 neighbours only (two periods of four).
    let v_noise = if !(3..8).contains(&w) {
        v
    } else {
        let clean = &g[1..w - 1];
        median(&(0..n).map(|i| clean.iter().map(|h| h[i].norm_sqr()).sum::<f32>() / clean.len() as f32).collect::<Vec<_>>())
    };
    let ps_n0 = f64::from(sum_sig) * pre.profile.chip_rate() / (l as f64 * f64::from(v_noise));
    let snr_db = (10.0 * (ps_n0 / SNR_BW_HZ).log10()) as f32;

    // ---- 7. Delay spread.
    let ms = 1000.0 / FS as f32;
    let first = taps.iter().map(|t| t.delay).min().unwrap();
    let last = taps.iter().map(|t| t.delay).max().unwrap();
    let delay_span_ms = (last - first) as f32 * ms;
    let mean_d = taps.iter().map(|t| t.delay as f32 * t.power).sum::<f32>() / sum_sig;
    let delay_rms_ms = (taps.iter().map(|t| (t.delay as f32 - mean_d).powi(2) * t.power).sum::<f32>() / sum_sig).sqrt() * ms;

    // ---- 8. Doppler spread, from how far the responses stay alike. For a Gaussian
    // Doppler spectrum of standard deviation s, the correlation at lag t is
    // exp(-2 pi^2 s^2 t^2).
    let mut doppler_hz = 0.0;
    for lag in [1usize, 2, 4, 8] {
        if lag * 2 > used {
            break;
        }
        let num: f32 = taps
            .iter()
            .map(|t| {
                let i = (t.delay - lo) as usize;
                (lag..used).map(|p| g[p][i] * g[p - lag][i].conj()).sum::<C32>().norm()
            })
            .sum::<f32>()
            / (used - lag) as f32;
        // The peak sample of a path holds the path power and the noise v.
        let den: f32 = taps.iter().map(|t| pdp_at_peak(t, &g, lo) - v).sum();
        let rho = (num / den.max(1e-30)).clamp(1e-3, 1.0);
        let sigma = (-f64::from(rho).ln()).sqrt() / (2f64.sqrt() * std::f64::consts::PI * lag as f64 * t_period);
        // A long lag reads a small spread better: use the longest lag at which
        // the responses are still half alike.
        if rho < 0.5 && lag > 1 {
            break;
        }
        doppler_hz = (2.0 * sigma) as f32;
    }

    Some(Sounding {
        origin: usize::try_from(a + q * n as isize).ok()?,
        offset_hz: (coarse + fine) as f32,
        carrier_hz: (coarse + fine) as f32,
        snr_db,
        delay_span_ms,
        delay_rms_ms,
        doppler_hz,
        quality,
        taps,
        profile,
        profile_start: lo,
    })
}

/// Mean power of the responses at the peak sample of a path, noise included.
fn pdp_at_peak(t: &Tap, g: &[Vec<C32>], lo: isize) -> f32 {
    let i = (t.delay - lo) as usize;
    g.iter().map(|h| h[i].norm_sqr()).sum::<f32>() / g.len() as f32
}

fn median(x: &[f32]) -> f32 {
    let mut s = x.to_vec();
    s.sort_by(f32::total_cmp);
    s[s.len() / 2]
}
