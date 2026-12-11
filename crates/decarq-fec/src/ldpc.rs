//! A raptor-like quasi-cyclic LDPC code, designed here: one mother code that
//! gives all rates from 4/5 down to 1/5, for incremental redundancy.
//!
//! The base matrix has [`KB`] information columns and three parts:
//!
//! - a core of [`CORE`] dense rows, rate 4/5;
//! - [`EXT`] extension rows, less dense. Each one adds one parity column, so
//!   each extension column that is sent lowers the rate.
//!
//! The parity part is one zig-zag accumulator through all rows (encoding is a
//! running XOR). So each prefix of the rows is a repeat-accumulate code of its own.
//!
//! The transmitter sends the columns in order. The receiver can decode any
//! prefix that holds the core, and a repeat sends the next columns.
//!
//! The tables are not from a standard. The rows come from the search of
//! `design.rs` (`decarq ldpc-search --tries 30`), which adds the row with the
//! lowest decoding threshold, one row at a time. The shifts come from
//! a seeded search with a 4-cycle check. The
//! core search and the layered min-sum decoder follow DecDSSS (`decdsss-fec`,
//! `ldpc.rs`, same author).

use decarq_core::Rng;

pub const KB: usize = 16;
pub const CORE: usize = 4;
pub const EXT: usize = 60;
/// Block columns of the whole code.
pub const NB: usize = KB + CORE + EXT;

pub struct Ldpc {
    pub z: usize,
    /// Each block row: (block column, shift). Core rows first.
    rows: Vec<Vec<(usize, usize)>>,
}

/// Leading information columns that are not sent. A search with one such column
/// gave thresholds 0.1 dB lower, but codes with error floors. So it is 0 now.
pub const PUNCT: usize = 0;

/// How the check nodes work.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Algo {
    /// Normalised min-sum: fast.
    MinSum,
    /// Sum-product: the exact rule.
    SumProduct,
}

/// Information columns of each extension row, from the search.
const EXT_ROWS: [&[usize]; EXT] = [
    &[0, 3, 5, 9, 12, 13],
    &[2, 5, 9, 12, 13, 15],
    &[1, 2, 9, 12, 13, 15],
    &[1, 2, 3, 9, 13],
    &[2, 3, 6, 9, 10, 15],
    &[3, 4, 5, 11, 12, 13],
    &[2, 3, 7, 8, 9, 15],
    &[1, 2, 3, 9, 13, 14],
    &[1, 3, 5, 9, 13],
    &[3, 9, 13, 15],
    &[1, 2, 5, 12, 13],
    &[9, 13, 15],
    &[3, 5, 9, 13, 15],
    &[3, 7, 13, 15],
    &[4, 8, 9, 15],
    &[2, 3, 6, 11, 13],
    &[0, 3, 9, 13, 14],
    &[9, 10, 13],
    &[2, 3, 9, 15],
    &[3, 15],
    &[3, 15],
    &[9, 13],
    &[2, 15],
    &[2, 3, 10],
    &[7],
    &[2, 3, 6, 11],
    &[3, 4, 8, 9, 13, 15],
    &[0, 3, 9, 14],
    &[3, 9, 13],
    &[2, 9, 13],
    &[3, 9, 15],
    &[2, 3, 10],
    &[9, 10, 13, 15],
    &[3, 7, 9],
    &[14],
    &[2, 4, 11, 15],
    &[0, 3, 8, 9],
    &[6, 13, 15],
    &[2, 9, 13],
    &[2, 3, 9],
    &[9, 15],
    &[2, 15],
    &[10],
    &[7, 15],
    &[6],
    &[14],
    &[8],
    &[0],
    &[11],
    &[2, 3, 4],
    &[3, 15],
    &[3, 9],
    &[9, 15],
    &[2, 3],
    &[14],
    &[0],
    &[8],
    &[6],
    &[7],
    &[1],
];

impl Ldpc {
    /// The code for a lifting size `z`: `16 z` information bits.
    #[allow(clippy::absurd_extreme_comparisons)] // PUNCT is 0 at this time
    pub fn new(z: usize) -> Ldpc {
        let mut rng = Rng::new(0x1D9C_0000 + z as u64);
        let mut base = vec![vec![-1i32; NB]; CORE + EXT];
        // Parity: one zig-zag through all rows. So each prefix of the rows is a
        // repeat-accumulate code of its own.
        for (i, row) in base.iter_mut().enumerate() {
            row[KB + i] = 0;
            if i > 0 {
                row[KB + i - 1] = 0;
            }
        }
        // Core information part: each column in 3 of the 4 rows, the row that is
        // left out goes round. A column that is not sent is in all 4.
        for j in 0..KB {
            for i in (0..CORE).filter(|i| j < PUNCT || i % CORE != j % CORE) {
                place(&mut base, z, i, j, &mut rng);
            }
        }
        for (e, cols) in EXT_ROWS.iter().enumerate() {
            for &j in cols.iter() {
                place(&mut base, z, CORE + e, j, &mut rng);
            }
        }
        let rows = base
            .iter()
            .map(|r| r.iter().enumerate().filter(|&(_, &s)| s >= 0).map(|(j, &s)| (j, s as usize)).collect())
            .collect();
        Ldpc { z, rows }
    }

    pub fn k(&self) -> usize {
        KB * self.z
    }

    /// Bits of the whole mother code that are sent.
    pub fn n_max(&self) -> usize {
        (NB - PUNCT) * self.z
    }

    /// The shortest prefix that decodes: the sent information and the core parity.
    pub fn n_min(&self) -> usize {
        (KB - PUNCT + CORE) * self.z
    }

    /// The bits to send, in order: information (less the column that is not
    /// sent), core parity, extension parity.
    pub fn encode(&self, info: &[u8]) -> Vec<u8> {
        let z = self.z;
        assert_eq!(info.len(), self.k());
        let mut cw = vec![0u8; NB * z];
        cw[..info.len()].copy_from_slice(info);
        let mut prev = vec![0u8; z];
        for (i, row) in self.rows.iter().enumerate() {
            let own = KB + i; // the parity column that this row makes
            let mut acc = vec![0u8; z];
            for &(j, s) in row.iter().filter(|&&(j, _)| j < KB) {
                for (t, a) in acc.iter_mut().enumerate() {
                    *a ^= cw[j * z + (t + s) % z];
                }
            }
            // Zig-zag: this parity is the sum of all rows so far.
            for t in 0..z {
                prev[t] ^= acc[t];
                cw[own * z + t] = prev[t];
            }
        }
        cw.split_off(PUNCT * z)
    }

    /// Layered decode of a prefix of the sent bits. `llr` holds a whole number of
    /// block columns, [`Ldpc::n_min`] bits or more. Gives the information bits,
    /// and true when all checks of the prefix hold.
    ///
    /// At a low rate the last parity bits can stay wrong while the information
    /// is right. So the caller accepts a block by its CRC, not by the flag.
    pub fn decode(&self, llr: &[f32], max_iter: usize, algo: Algo) -> (Vec<u8>, bool) {
        let z = self.z;
        assert!(llr.len().is_multiple_of(z) && llr.len() >= self.n_min() && llr.len() <= self.n_max());
        // A row can act when its own parity column is in the prefix.
        let rows = &self.rows[..llr.len() / z + PUNCT - KB];
        const ALPHA: f32 = 0.8;
        // The column that is not sent starts with no knowledge.
        let mut post = vec![0f32; PUNCT * z];
        post.extend_from_slice(llr);
        let offs: Vec<usize> = rows
            .iter()
            .scan(0, |total, r| {
                let o = *total;
                *total += r.len() * z;
                Some(o)
            })
            .collect();
        let mut msgs = vec![0f32; rows.iter().map(|r| r.len() * z).sum()];
        let mut idx = [0usize; 32];
        let mut q = [0f32; 32];
        // phi(x) = -ln(tanh(x / 2)) is its own inverse; the sum-product rule is
        // phi(sum of phi(|q|)) over the other inputs.
        let phi = |x: f32| -((x.clamp(1e-6, 30.0) * 0.5).tanh()).ln();
        let info = |post: &[f32]| post[..KB * z].iter().map(|&p| u8::from(p < 0.0)).collect::<Vec<u8>>();
        for iter in 0..max_iter {
            // The parity is one long chain. A pass down the rows moves knowledge
            // down the whole chain, but up by one row only. So each second pass
            // goes up the rows.
            for step in 0..rows.len() {
                let i = if iter % 2 == 0 { step } else { rows.len() - 1 - step };
                let row = &rows[i];
                let deg = row.len();
                for t in 0..z {
                    let base = offs[i] + t * deg;
                    let (mut min1, mut min2, mut arg) = (f32::MAX, f32::MAX, 0);
                    let mut sign = 1.0f32;
                    let mut total = 0f32;
                    for (e, &(j, s)) in row.iter().enumerate() {
                        let v = j * z + (t + s) % z;
                        idx[e] = v;
                        q[e] = post[v] - msgs[base + e];
                        let a = q[e].abs();
                        if q[e] < 0.0 {
                            sign = -sign;
                        }
                        if algo == Algo::SumProduct {
                            total += phi(a);
                        } else if a < min1 {
                            min2 = min1;
                            min1 = a;
                            arg = e;
                        } else if a < min2 {
                            min2 = a;
                        }
                    }
                    for e in 0..deg {
                        let m = match algo {
                            Algo::SumProduct => phi(total - phi(q[e].abs())),
                            Algo::MinSum => ALPHA * if e == arg { min2 } else { min1 },
                        };
                        // Sign of the product of the other inputs.
                        let r = m * if q[e] < 0.0 { -sign } else { sign };
                        msgs[base + e] = r;
                        post[idx[e]] = q[e] + r;
                    }
                }
            }
            let ok = rows.iter().all(|row| {
                (0..z).all(|t| !row.iter().fold(false, |p, &(j, s)| p ^ (post[j * z + (t + s) % z] < 0.0)))
            });
            if ok {
                return (info(&post), true);
            }
        }
        (info(&post), false)
    }
}

/// Put a block at (row, col) with a shift that closes no 4-cycle, if one exists.
fn place(base: &mut [Vec<i32>], z: usize, row: usize, col: usize, rng: &mut Rng) {
    let zi = z as i32;
    let mut s = 0;
    for _ in 0..4 * z {
        s = ((rng.next_u64() >> 20) as usize % z) as i32;
        // A 4-cycle: another row r2 and another column c, all four blocks set, with
        // s - base[row][c] - base[r2][col] + base[r2][c] = 0 (mod z).
        let cycle = (0..base.len()).filter(|&r2| r2 != row && base[r2][col] >= 0).any(|r2| {
            (0..base[0].len())
                .filter(|&c| c != col && base[row][c] >= 0 && base[r2][c] >= 0)
                .any(|c| (s - base[row][c] - base[r2][col] + base[r2][c]).rem_euclid(zi) == 0)
        });
        if !cycle {
            break;
        }
    }
    // A small lifting size can have no free shift: then the last draw stays.
    base[row][col] = s;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_prefix_decodes_a_clean_block() {
        for z in [8usize, 32] {
            let code = Ldpc::new(z);
            let mut rng = Rng::new(4);
            let info: Vec<u8> = (0..code.k()).map(|_| rng.bit()).collect();
            let sent = code.encode(&info);
            assert_eq!(sent.len(), code.n_max());
            // The sent bits start with the information, less the first column.
            assert_eq!(sent[..(KB - PUNCT) * z], info[PUNCT * z..]);
            let llr: Vec<f32> = sent.iter().map(|&b| if b == 0 { 3.0 } else { -3.0 }).collect();
            for cols in [KB - PUNCT + CORE, 32, 64, NB - PUNCT] {
                for algo in [Algo::MinSum, Algo::SumProduct] {
                    assert_eq!(code.decode(&llr[..cols * z], 30, algo), (info.clone(), true), "z {z}, {cols} columns, {algo:?}");
                }
            }
        }
    }
}
