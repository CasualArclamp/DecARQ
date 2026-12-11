//! Polar codes with CRC-aided successive-cancellation list decode.
//!
//! - E. Arikan, "Channel polarization", IEEE Trans. Inf. Theory, July 2009.
//! - I. Tal, A. Vardy, "List decoding of polar codes", IEEE Trans. Inf. Theory,
//!   May 2015: the layer / phase / branch arrays of the decoder.
//! - A. Balatsoukas-Stimming, M. Bastani Parizi, A. Burg, "LLR-based successive
//!   cancellation list decoding of polar codes", IEEE Trans. Signal Process.,
//!   Oct 2015: the path metric on soft bits.
//! - P. Trifonov, "Efficient design and decoding of polar codes", IEEE Trans.
//!   Commun., Nov 2012: construction by Gaussian approximation.
//!
//! The last information bits are a CRC of 16 or 24 bits. The decoder uses it to
//! select the path, and the link uses it to accept the block. A list of L paths
//! gives L chances for a wrong block to pass, so a long list needs a long CRC.

use crate::{crc16_bits, crc24_bits};


/// A code of length `n` (a power of two) that carries `k` bits, the CRC included.
pub struct Polar {
    pub n: usize,
    pub k: usize,
    /// CRC bits: 16 or 24.
    pub crc: usize,
    m: usize,
    /// True where a position carries a bit.
    info: Vec<bool>,
}

/// phi(x) of the Gaussian approximation (S.-Y. Chung et al., IEEE Trans. Inf.
/// Theory, Feb 2001, the two-part fit).
fn phi(x: f64) -> f64 {
    if x <= 0.0 {
        1.0
    } else if x < 10.0 {
        (-0.4527 * x.powf(0.86) + 0.0218).exp()
    } else {
        (std::f64::consts::PI / x).sqrt() * (-x / 4.0).exp() * (1.0 - 10.0 / (7.0 * x))
    }
}

fn phi_inv(y: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 1e4);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if phi(mid) > y { lo = mid } else { hi = mid }
    }
    0.5 * (lo + hi)
}

impl Polar {
    /// `design_db` is the Es/N0 at which the positions are ranked.
    pub fn new(n: usize, k: usize, crc: usize, design_db: f64) -> Polar {
        assert!(n.is_power_of_two() && k > crc && k <= n && (crc == 16 || crc == 24));
        let m = n.trailing_zeros() as usize;
        // Mean of the soft bit of each position, in decoding order.
        let mut z = vec![4.0 * 10f64.powf(design_db / 10.0)];
        for _ in 0..m {
            z = z
                .iter()
                .flat_map(|&x| {
                    let check = phi_inv(1.0 - (1.0 - phi(x)).powi(2));
                    [check, 2.0 * x]
                })
                .collect();
        }
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| z[b].total_cmp(&z[a]));
        let mut info = vec![false; n];
        order[..k].iter().for_each(|&i| info[i] = true);
        Polar { n, k, crc, m, info }
    }

    /// Payload bits in a block (the CRC not counted).
    pub fn payload(&self) -> usize {
        self.k - self.crc
    }

    fn crc_of(&self, payload: &[u8]) -> Vec<u8> {
        if self.crc == 16 { crc16_bits(payload).to_vec() } else { crc24_bits(payload).to_vec() }
    }

    /// The polar transform in the order of the Tal-Vardy arrays: pairs of
    /// positions make a sum sequence and a pass sequence, and the transform of the
    /// first goes in front of the transform of the second.
    fn transform(u: &[u8]) -> Vec<u8> {
        if u.len() == 1 {
            return u.to_vec();
        }
        let a: Vec<u8> = u.as_chunks::<2>().0.iter().map(|p| p[0] ^ p[1]).collect();
        let b: Vec<u8> = u.as_chunks::<2>().0.iter().map(|p| p[1]).collect();
        let mut x = Self::transform(&a);
        x.extend(Self::transform(&b));
        x
    }

    /// `payload` bits to `n` code bits.
    pub fn encode(&self, payload: &[u8]) -> Vec<u8> {
        assert_eq!(payload.len(), self.payload());
        let mut data = payload.to_vec();
        data.extend(self.crc_of(payload));
        let mut it = data.into_iter();
        let u: Vec<u8> = self.info.iter().map(|&i| if i { it.next().unwrap() } else { 0 }).collect();
        Self::transform(&u)
    }

    /// List decode. Gives the payload of the best path whose CRC is right.
    pub fn decode(&self, llr: &[f32], list: usize) -> Option<Vec<u8>> {
        assert_eq!(llr.len(), self.n);
        let m = self.m;
        let mut first = Path::new(self.n, m);
        first.p[..self.n].copy_from_slice(llr);
        let mut paths = vec![first];
        for (phase, &is_info) in self.info.iter().enumerate() {
            for path in &mut paths {
                path.calc_p(m, m, phase);
            }
            if is_info {
                // Each path goes on with a 0 and with a 1; keep the best `list`.
                let mut cand: Vec<(f32, usize, u8)> = Vec::with_capacity(2 * paths.len());
                for (i, path) in paths.iter().enumerate() {
                    let l = path.leaf(m);
                    cand.push((path.metric + if l < 0.0 { -l } else { 0.0 }, i, 0));
                    cand.push((path.metric + if l > 0.0 { l } else { 0.0 }, i, 1));
                }
                cand.sort_by(|a, b| a.0.total_cmp(&b.0));
                cand.truncate(list);
                let mut next: Vec<Path> = Vec::with_capacity(cand.len());
                let mut old: Vec<Option<Path>> = paths.into_iter().map(Some).collect();
                let last_use: Vec<usize> =
                    (0..old.len()).map(|i| cand.iter().rposition(|c| c.1 == i).unwrap_or(usize::MAX)).collect();
                for (ci, &(metric, i, bit)) in cand.iter().enumerate() {
                    // The last child of a path takes the path itself; an earlier one a copy.
                    let mut p = if last_use[i] == ci { old[i].take().unwrap() } else { old[i].as_ref().unwrap().clone() };
                    p.metric = metric;
                    p.set_leaf(m, phase, bit);
                    next.push(p);
                }
                paths = next;
            } else {
                for path in &mut paths {
                    let l = path.leaf(m);
                    if l < 0.0 {
                        path.metric -= l;
                    }
                    path.set_leaf(m, phase, 0);
                }
            }
            if phase % 2 == 1 {
                for path in &mut paths {
                    path.update_c(m, m, phase);
                }
            }
        }
        paths.sort_by(|a, b| a.metric.total_cmp(&b.metric));
        paths.iter().find_map(|path| {
            let data: Vec<u8> = (0..self.n).filter(|&i| self.info[i]).map(|i| path.u[i]).collect();
            let (payload, crc) = data.split_at(self.payload());
            (self.crc_of(payload) == crc).then(|| payload.to_vec())
        })
    }
}

/// One path of the list: the Tal-Vardy arrays. Layer `l` has `n >> l` branches;
/// layer 0 holds the channel, layer `m` the position that is decoded now.
#[derive(Clone)]
struct Path {
    /// Soft bits of all layers, layer `l` at `off[l]`.
    p: Vec<f32>,
    /// Bits of all layers: two for each branch (even and odd phase).
    c: Vec<u8>,
    off: Vec<usize>,
    u: Vec<u8>,
    metric: f32,
}

impl Path {
    fn new(n: usize, m: usize) -> Path {
        let mut off = Vec::with_capacity(m + 1);
        let mut total = 0;
        for l in 0..=m {
            off.push(total);
            total += n >> l;
        }
        Path { p: vec![0.0; total], c: vec![0; 2 * total], off, u: vec![0; n], metric: 0.0 }
    }

    fn leaf(&self, m: usize) -> f32 {
        self.p[self.off[m]]
    }

    fn set_leaf(&mut self, m: usize, phase: usize, bit: u8) {
        self.c[2 * self.off[m] + phase % 2] = bit;
        self.u[phase] = bit;
    }

    fn calc_p(&mut self, m: usize, layer: usize, phase: usize) {
        if layer == 0 {
            return;
        }
        if phase.is_multiple_of(2) {
            self.calc_p(m, layer - 1, phase / 2);
        }
        let (up, here) = (self.off[layer - 1], self.off[layer]);
        for b in 0..(self.p.len() - self.off[m]) << (m - layer) {
            let (x, y) = (self.p[up + 2 * b], self.p[up + 2 * b + 1]);
            self.p[here + b] = if phase.is_multiple_of(2) {
                x.abs().min(y.abs()) * x.signum() * y.signum()
            } else if self.c[2 * (here + b)] == 0 {
                y + x
            } else {
                y - x
            };
        }
    }

    fn update_c(&mut self, m: usize, layer: usize, phase: usize) {
        let half = phase / 2;
        let (up, here) = (self.off[layer - 1], self.off[layer]);
        for b in 0..1usize << (m - layer) {
            let (c0, c1) = (self.c[2 * (here + b)], self.c[2 * (here + b) + 1]);
            self.c[2 * (up + 2 * b) + half % 2] = c0 ^ c1;
            self.c[2 * (up + 2 * b + 1) + half % 2] = c1;
        }
        if half % 2 == 1 {
            self.update_c(m, layer - 1, half);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_core::Rng;

    #[test]
    fn a_clean_block_decodes() {
        let code = Polar::new(256, 128, 16, -1.0);
        let mut rng = Rng::new(5);
        let payload: Vec<u8> = (0..code.payload()).map(|_| rng.bit()).collect();
        let llr: Vec<f32> = code.encode(&payload).iter().map(|&b| if b == 0 { 4.0 } else { -4.0 }).collect();
        assert_eq!(code.decode(&llr, 1).as_deref(), Some(&payload[..]));
        assert_eq!(code.decode(&llr, 8).as_deref(), Some(&payload[..]));
    }

    #[test]
    fn a_noisy_block_decodes_with_a_list() {
        // Rate 1/2 at Eb/N0 = 3 dB: well above the threshold of this length.
        let code = Polar::new(512, 256, 24, -1.0);
        let sigma = (1.0 / (2.0 * 0.5 * 10f32.powf(0.3))).sqrt();
        let mut rng = Rng::new(9);
        let mut good = 0;
        for _ in 0..20 {
            let payload: Vec<u8> = (0..code.payload()).map(|_| rng.bit()).collect();
            let llr: Vec<f32> = code
                .encode(&payload)
                .iter()
                .map(|&b| 2.0 * ((1.0 - 2.0 * f32::from(b)) + sigma * rng.gauss().re * std::f32::consts::SQRT_2) / (sigma * sigma))
                .collect();
            good += usize::from(code.decode(&llr, 8).as_deref() == Some(&payload[..]));
        }
        assert!(good >= 19, "{good} of 20");
    }
}
