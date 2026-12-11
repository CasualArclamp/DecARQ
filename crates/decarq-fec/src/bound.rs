//! The normal approximation to the best code of a given length on the
//! binary-input AWGN channel (Y. Polyanskiy, H. V. Poor, S. Verdu, "Channel coding
//! rate in the finite blocklength regime", IEEE Trans. Inf. Theory, May 2010):
//!
//! k = n C - sqrt(n V) Q^-1(e) + 0.5 log2(n)
//!
//! with C the capacity and V the dispersion of the channel.

/// Capacity and dispersion (bits, bits^2) of BPSK at `esn0` (linear).
fn capacity_dispersion(esn0: f64) -> (f64, f64) {
    // y = 1 + sigma * z; the soft bit is 2 y / sigma^2; i(y) = 1 - log2(1 + exp(-llr)).
    let sigma = (1.0 / (2.0 * esn0)).sqrt();
    let (mut m1, mut m2, mut w) = (0.0, 0.0, 0.0);
    let steps = 4000;
    for s in 0..=steps {
        let z = -10.0 + 20.0 * f64::from(s) / f64::from(steps);
        let p = (-z * z / 2.0).exp();
        let llr = 2.0 * (1.0 + sigma * z) / (sigma * sigma);
        // log2(1 + exp(-llr)), safe for a large negative llr.
        let l = if llr < -30.0 { -llr / std::f64::consts::LN_2 } else { (-llr).exp().ln_1p() / std::f64::consts::LN_2 };
        let i = 1.0 - l;
        m1 += p * i;
        m2 += p * i * i;
        w += p;
    }
    let c = m1 / w;
    (c, m2 / w - c * c)
}

/// Inverse of the Gaussian tail function, by bisection.
fn q_inv(e: f64) -> f64 {
    let q = |x: f64| 0.5 * erfc(x / 2f64.sqrt());
    let (mut lo, mut hi) = (-8.0, 8.0);
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        if q(mid) > e { lo = mid } else { hi = mid }
    }
    0.5 * (lo + hi)
}

/// Complementary error function (Numerical Recipes `erfcc`, error below 1.2e-7).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let poly = -z * z - 1.265_512_23
        + t * (1.000_023_68
            + t * (0.374_091_96
                + t * (0.096_784_18
                    + t * (-0.186_288_06
                        + t * (0.278_868_07 + t * (-1.135_203_98 + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77))))))));
    let r = t * poly.exp();
    if x >= 0.0 { r } else { 2.0 - r }
}

/// Eb/N0 in dB at which the normal approximation gives the frame error rate `fer`
/// for `k` information bits in `n` BPSK symbols.
pub fn ebn0_db(n: usize, k: usize, fer: f64) -> f64 {
    let qi = q_inv(fer);
    let bits = |es_db: f64| {
        let (c, v) = capacity_dispersion(10f64.powf(es_db / 10.0));
        n as f64 * c - (n as f64 * v).sqrt() * qi + 0.5 * (n as f64).log2()
    };
    let (mut lo, mut hi) = (-20.0, 20.0);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if bits(mid) < k as f64 { lo = mid } else { hi = mid }
    }
    let es_db = 0.5 * (lo + hi);
    es_db - 10.0 * (k as f64 / n as f64).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_of_bpsk_at_known_points() {
        // Rate 1/2 BPSK capacity is reached at Eb/N0 = 0.187 dB, so Es/N0 = -2.823 dB.
        let (c, _) = capacity_dispersion(10f64.powf(-0.2823));
        assert!((c - 0.5).abs() < 0.002, "{c}");
    }

    #[test]
    fn a_long_code_comes_near_the_capacity() {
        let long = ebn0_db(1_000_000, 500_000, 1e-2);
        assert!((long - 0.187).abs() < 0.05, "{long}");
        // A short code needs more.
        assert!(ebn0_db(128, 64, 1e-2) > long + 1.5);
    }
}
