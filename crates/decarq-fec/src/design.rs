//! The search for the base matrix of the LDPC code.
//!
//! The measure is the decoding threshold of a base matrix, from the protograph
//! EXIT analysis (G. Liva, M. Chiani, "Protograph LDPC codes design based on EXIT
//! analysis", IEEE GLOBECOM 2007). The mutual information functions are the fits
//! of S. ten Brink, G. Kramer, A. Ashikhmin, "Design of low-density parity-check
//! codes for modulation and detection", IEEE Trans. Commun., April 2004.
//!
//! The search adds one row at a time and keeps the row that gives the lowest
//! threshold of the code so far (the method of T.-Y. Chen, K. Vakilinia,
//! D. Divsalar, R. D. Wesel, "Protograph-based raptor-like LDPC codes", IEEE
//! Trans. Commun., May 2015).
//!
//! A base matrix here is a list of rows; a row is the list of its information
//! columns. The parity part is always the zig-zag of `ldpc.rs`.

use crate::bound;
use decarq_core::Rng;

const H1: f64 = 0.3073;
const H2: f64 = 0.8935;
const H3: f64 = 1.1064;

/// Mutual information of a soft bit with a Gaussian of deviation `sigma`.
fn j(sigma: f64) -> f64 {
    (1.0 - 2f64.powf(-H1 * sigma.powf(2.0 * H2))).powf(H3)
}

fn j_inv(i: f64) -> f64 {
    let i = i.clamp(0.0, 1.0 - 1e-12);
    (-(1.0 / H1) * (1.0 - i.powf(1.0 / H3)).log2()).powf(1.0 / (2.0 * H2))
}

/// True if the decoder converges at `ebn0_db`. `kb` information columns, the
/// first `punct` of them not sent.
fn converges(rows: &[Vec<usize>], kb: usize, punct: usize, ebn0_db: f64) -> bool {
    let m = rows.len();
    let rate = kb as f64 / (kb - punct + m) as f64;
    let sigma_ch2 = 8.0 * rate * 10f64.powf(ebn0_db / 10.0);
    // Edges of each row: the variable node of each.
    let edges: Vec<Vec<usize>> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mut e = r.clone();
            e.push(kb + i);
            if i > 0 {
                e.push(kb + i - 1);
            }
            e
        })
        .collect();
    let nv = kb + m;
    let ch2 = |v: usize| if v < punct { 0.0 } else { sigma_ch2 };
    // Check to variable messages, as J^-1 squared.
    let mut c2v: Vec<Vec<f64>> = edges.iter().map(|e| vec![0.0; e.len()]).collect();
    let mut last = 0.0;
    for iter in 0..5000 {
        let mut sum = vec![0.0; nv];
        (0..nv).for_each(|v| sum[v] = ch2(v));
        for (e, c) in edges.iter().zip(&c2v) {
            for (&v, &x) in e.iter().zip(c) {
                sum[v] += x;
            }
        }
        // All information columns known? The last parity column has one check
        // only, so the values stop a little below 1: the limit is 0.999.
        let worst = (0..kb).map(|v| j(sum[v].sqrt())).fold(1.0, f64::min);
        if worst > 0.999 {
            return true;
        }
        if iter > 20 && worst - last < 1e-10 {
            return false;
        }
        last = worst;
        for (e, c) in edges.iter().zip(c2v.iter_mut()) {
            // Variable to check, then the check: 1 - J(sqrt(sum of J^-1(1 - I)^2)).
            let inv: Vec<f64> = e
                .iter()
                .zip(c.iter())
                .map(|(&v, &x)| {
                    let i_ev = j((sum[v] - x).max(0.0).sqrt());
                    j_inv(1.0 - i_ev).powi(2)
                })
                .collect();
            let total: f64 = inv.iter().sum();
            for (x, t) in c.iter_mut().zip(&inv) {
                *x = j_inv(1.0 - j((total - t).max(0.0).sqrt())).powi(2);
            }
        }
    }
    false
}

/// Decoding threshold, Eb/N0 in dB, to 0.01 dB.
pub fn threshold(rows: &[Vec<usize>], kb: usize, punct: usize) -> f64 {
    let (mut lo, mut hi) = (-1.6, 10.0);
    while hi - lo > 0.01 {
        let mid = 0.5 * (lo + hi);
        if converges(rows, kb, punct, mid) { hi = mid } else { lo = mid }
    }
    hi
}

/// The Shannon limit of BPSK at a code rate, Eb/N0 in dB.
pub fn limit(rate: f64) -> f64 {
    bound::ebn0_db(100_000_000, (rate * 1e8) as usize, 0.5)
}

/// The result of a search: the rows, and the threshold after each row.
pub struct Found {
    pub rows: Vec<Vec<usize>>,
    pub thresholds: Vec<f64>,
}

/// Grow a base matrix from `core` by `ext` rows. For each row, `tries` random
/// column sets of each weight 1 to 6 are compared, on all CPU cores.
pub fn search(core: Vec<Vec<usize>>, kb: usize, punct: usize, ext: usize, tries: usize, seed: u64) -> Found {
    let mut rows = core;
    let mut thresholds = vec![f64::NAN; rows.len() - 1];
    thresholds.push(threshold(&rows, kb, punct));
    let mut rng = Rng::new(seed);
    for _ in 0..ext {
        let mut weight = vec![0usize; kb];
        rows.iter().flatten().for_each(|&c| weight[c] += 1);
        let mut light: Vec<(usize, u64, usize)> = (punct..kb).map(|c| (weight[c], rng.next_u64(), c)).collect();
        light.sort_unstable();
        let light: Vec<usize> = light.into_iter().map(|t| t.2).collect();
        let mut cands: Vec<Vec<usize>> = Vec::new();
        for w in 1..=6usize {
            for _ in 0..tries {
                let mut cols: Vec<usize> = (0..kb).collect();
                for i in (1..kb).rev() {
                    cols.swap(i, (rng.next_u64() >> 20) as usize % (i + 1));
                }
                cols.truncate(w);
                // A column that is not sent must be in most rows, or it stays unknown.
                if punct > 0 && w > 1 && rng.unit() < 0.7 && !cols.contains(&0) {
                    cols[0] = 0;
                }
                // A column whose weight is behind the schedule goes into the row
                // (two of them at most). Without this rule the search leaves some
                // columns at the weight of the core, and the code then has an error
                // floor (seen at rate 1/4: all wrong bits in two columns).
                let need = 3 + (rows.len() + 6).saturating_sub(4) / 10;
                let late: Vec<usize> = light.iter().copied().filter(|&c| weight[c] < need).take(2.min(w)).collect();
                for (slot, &take) in late.iter().enumerate() {
                    if !cols.contains(&take) {
                        let free = (0..cols.len()).rev().find(|&i| !late.contains(&cols[i])).unwrap_or(slot);
                        cols[free] = take;
                    }
                }
                cols.sort_unstable();
                if !cands.contains(&cols) {
                    cands.push(cols);
                }
            }
        }
        let results: Vec<f64> = std::thread::scope(|s| {
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
            let chunk = cands.len().div_ceil(threads);
            let handles: Vec<_> = cands
                .chunks(chunk)
                .map(|part| {
                    let rows = &rows;
                    s.spawn(move || {
                        part.iter()
                            .map(|c| {
                                let mut r = rows.clone();
                                r.push(c.clone());
                                threshold(&r, kb, punct)
                            })
                            .collect::<Vec<f64>>()
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        // The lowest threshold; of equals, the lightest row.
        let best = (0..cands.len())
            .min_by(|&a, &b| (results[a], cands[a].len()).partial_cmp(&(results[b], cands[b].len())).unwrap())
            .unwrap();
        rows.push(cands[best].clone());
        thresholds.push(results[best]);
    }
    Found { rows, thresholds }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn j_and_its_inverse_agree() {
        for s in [0.3, 1.0, 2.5, 6.0] {
            assert!((j_inv(j(s)) - s).abs() < 1e-6);
        }
    }

    #[test]
    fn threshold_is_above_the_limit_and_falls_with_denser_columns() {
        // Rate 1/2, zig-zag parity: 8 information columns on 8 rows.
        let ring = |w: usize| -> Vec<Vec<usize>> { (0..8).map(|i| (0..w).map(|d| (i + d * d) % 8).collect()).collect() };
        let (t3, t4) = (threshold(&ring(3), 8, 0), threshold(&ring(4), 8, 0));
        assert!(t3 > limit(0.5) && t3 < 3.0, "{t3}");
        assert!(t4 < t3, "{t4} {t3}");
    }

    #[test]
    fn shannon_limit_at_rate_half() {
        assert!((limit(0.5) - 0.187).abs() < 0.02, "{}", limit(0.5));
    }
}
