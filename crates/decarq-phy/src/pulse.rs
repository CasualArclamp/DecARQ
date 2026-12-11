//! The root-raised-cosine chip pulse, the transmit filter and the matched filter.

use decarq_core::{C32, Profile};

/// Half length of the pulse, chips. The 2750 profile has a roll-off of 0.146, so
/// the pulse is long.
pub const SPAN: usize = 10;

/// A root-raised-cosine pulse with unit energy, `2 * SPAN * sps + 1` taps.
pub fn rrc(sps: usize, beta: f32) -> Vec<f32> {
    let beta = f64::from(beta);
    let pi = std::f64::consts::PI;
    let half = (SPAN * sps) as isize;
    let mut h: Vec<f64> = (-half..=half)
        .map(|i| {
            let t = i as f64 / sps as f64; // chips
            if i == 0 {
                1.0 - beta + 4.0 * beta / pi
            } else if (4.0 * beta * t.abs() - 1.0).abs() < 1e-9 {
                beta / 2f64.sqrt() * ((1.0 + 2.0 / pi) * (pi / (4.0 * beta)).sin() + (1.0 - 2.0 / pi) * (pi / (4.0 * beta)).cos())
            } else {
                ((pi * t * (1.0 - beta)).sin() + 4.0 * beta * t * (pi * t * (1.0 + beta)).cos())
                    / (pi * t * (1.0 - (4.0 * beta * t).powi(2)))
            }
        })
        .collect();
    let e = h.iter().map(|v| v * v).sum::<f64>().sqrt();
    h.iter_mut().for_each(|v| *v /= e);
    h.into_iter().map(|v| v as f32).collect()
}

pub fn pulse(profile: Profile) -> Vec<f32> {
    rrc(profile.sps(), profile.rolloff())
}

/// Chips to samples. Chip `k` has its peak at sample `k * sps + SPAN * sps`.
pub fn shape(profile: Profile, chips: &[C32]) -> Vec<C32> {
    let sps = profile.sps();
    let h = pulse(profile);
    let mut out = vec![C32::ZERO; chips.len() * sps + h.len() - 1];
    for (k, &c) in chips.iter().enumerate() {
        for (o, &t) in out[k * sps..].iter_mut().zip(&h) {
            *o += c * t;
        }
    }
    out
}

/// The matched filter. The output has the length of the input; the filter delay
/// is removed. After [`shape`] and this filter, chip `k` has its peak at sample
/// `k * sps + SPAN * sps`, with a gain of 1.
pub fn matched(profile: Profile, x: &[C32]) -> Vec<C32> {
    let h = pulse(profile);
    let half = h.len() / 2;
    (0..x.len())
        .map(|n| {
            // out[n] = sum_j h[j] * x[n + half - j]
            let lo = (n + half + 1).saturating_sub(x.len());
            let hi = (n + half).min(h.len() - 1);
            (lo..=hi).map(|j| x[n + half - j] * h[j]).sum()
        })
        .collect()
}

/// The raised-cosine response at sample offsets `-4*sps ..= 4*sps` (pulse through
/// the matched filter), peak 1.
pub fn lobe(profile: Profile) -> Vec<f32> {
    let h = pulse(profile);
    let sps = profile.sps() as isize;
    (-4 * sps..=4 * sps)
        .map(|d| {
            (0..h.len() as isize)
                .filter(|j| (0..h.len() as isize).contains(&(j + d)))
                .map(|j| h[j as usize] * h[(j + d) as usize])
                .sum()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_then_matched_gives_the_chips_back() {
        for p in Profile::ALL {
            let chips: Vec<C32> = (0..40).map(|i| C32::new(if i % 3 == 0 { 1.0 } else { -1.0 }, 0.0)).collect();
            let y = matched(p, &shape(p, &chips));
            for (k, c) in chips.iter().enumerate().skip(12).take(16) {
                let v = y[k * p.sps() + SPAN * p.sps()];
                assert!((v - c).norm() < 0.02, "{} chip {k}: {v}", p.name());
            }
        }
    }

    #[test]
    fn lobe_has_peak_one_and_nulls_at_the_chips() {
        let l = lobe(Profile::P2400);
        let sps = Profile::P2400.sps();
        assert!((l[4 * sps] - 1.0).abs() < 1e-3);
        assert!(l[3 * sps].abs() < 0.01 && l[5 * sps].abs() < 0.01);
    }
}
