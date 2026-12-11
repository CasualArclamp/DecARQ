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
//! The tables are not from a standard:
//! the columns and shifts come from a seeded search with a 4-cycle check. The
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

/// (information columns of extension row `e`, how many of them are heavy columns).
/// Draft: the best of six patterns on the `decarq fec` figures.
fn ext_degree(e: usize) -> (usize, usize) {
    (
        match e {
            0..12 => 4,
            12..28 => 3,
            _ => 2,
        },
        2,
    )
}

impl Ldpc {
    /// The code for a lifting size `z`: `16 z` information bits.
    pub fn new(z: usize) -> Ldpc {
        let mut rng = Rng::new(0x1D9C_0000 + z as u64);
        let mut base = vec![vec![-1i32; NB]; CORE + EXT];
        let pick = |rng: &mut Rng, n: usize| (rng.next_u64() >> 20) as usize % n;
        // Parity: one zig-zag through all rows. So each prefix of the rows is a
        // repeat-accumulate code of its own.
        for (i, row) in base.iter_mut().enumerate() {
            row[KB + i] = 0;
            if i > 0 {
                row[KB + i - 1] = 0;
            }
        }
        // Core information part: each column in 3 of the 4 rows, the row that is
        // left out goes round.
        for j in 0..KB {
            for i in (0..CORE).filter(|i| i % CORE != j % CORE) {
                place(&mut base, z, i, j, &mut rng);
            }
        }
        // Extension rows.
        let mut weight = [3usize; KB];
        for e in 0..EXT {
            let row = CORE + e;
            // Heavy columns (the first 5) in turn, then the lightest of the
            // others, ties at random.
            let (deg, heavy) = ext_degree(e);
            let heavy = heavy.min(deg);
            let mut cols: Vec<usize> = (0..heavy).map(|h| (e * heavy + h) % 5).collect();
            let mut rest: Vec<usize> = (5..KB).collect();
            for i in (1..rest.len()).rev() {
                rest.swap(i, pick(&mut rng, i + 1));
            }
            rest.sort_by_key(|&j| weight[j]);
            cols.extend(&rest[..deg - heavy]);
            for j in cols {
                place(&mut base, z, row, j, &mut rng);
                weight[j] += 1;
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

    /// Bits of the whole mother code.
    pub fn n_max(&self) -> usize {
        NB * self.z
    }

    /// The shortest prefix that decodes: information and core parity.
    pub fn n_min(&self) -> usize {
        (KB + CORE) * self.z
    }

    /// The whole codeword: information, core parity, extension parity.
    pub fn encode(&self, info: &[u8]) -> Vec<u8> {
        let z = self.z;
        assert_eq!(info.len(), self.k());
        let mut cw = vec![0u8; self.n_max()];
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
        cw
    }

    /// Layered normalised min-sum decode of a prefix of the codeword. `llr` holds
    /// a whole number of block columns, [`Ldpc::n_min`] bits or more. Gives the
    /// information bits, and true when all checks of the prefix hold.
    ///
    /// At a low rate the last parity bits can stay wrong while the information
    /// is right. So the caller accepts a block by its CRC, not by the flag.
    pub fn decode(&self, llr: &[f32], max_iter: usize) -> (Vec<u8>, bool) {
        let z = self.z;
        assert!(llr.len().is_multiple_of(z) && llr.len() >= self.n_min() && llr.len() <= self.n_max());
        // A row can act when its own parity column is in the prefix.
        let rows = &self.rows[..llr.len() / z - KB];
        const ALPHA: f32 = 0.8;
        let mut post = llr.to_vec();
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
        for _ in 0..max_iter {
            for (i, row) in rows.iter().enumerate() {
                let deg = row.len();
                for t in 0..z {
                    let base = offs[i] + t * deg;
                    let (mut min1, mut min2, mut arg) = (f32::MAX, f32::MAX, 0);
                    let mut sign = 1.0f32;
                    for (e, &(j, s)) in row.iter().enumerate() {
                        let v = j * z + (t + s) % z;
                        idx[e] = v;
                        q[e] = post[v] - msgs[base + e];
                        let a = q[e].abs();
                        if q[e] < 0.0 {
                            sign = -sign;
                        }
                        if a < min1 {
                            min2 = min1;
                            min1 = a;
                            arg = e;
                        } else if a < min2 {
                            min2 = a;
                        }
                    }
                    for e in 0..deg {
                        let m = if e == arg { min2 } else { min1 };
                        // Sign of the product of the other inputs.
                        let r = ALPHA * m * if q[e] < 0.0 { -sign } else { sign };
                        msgs[base + e] = r;
                        post[idx[e]] = q[e] + r;
                    }
                }
            }
            let ok = rows.iter().all(|row| {
                (0..z).all(|t| !row.iter().fold(false, |p, &(j, s)| p ^ (post[j * z + (t + s) % z] < 0.0)))
            });
            if ok {
                return (post[..self.k()].iter().map(|&p| u8::from(p < 0.0)).collect(), true);
            }
        }
        (post[..self.k()].iter().map(|&p| u8::from(p < 0.0)).collect(), false)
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

    fn syndrome_ok(code: &Ldpc, cw: &[u8]) -> bool {
        let z = code.z;
        code.rows.iter().all(|row| (0..z).all(|t| row.iter().fold(0u8, |p, &(j, s)| p ^ cw[j * z + (t + s) % z]) == 0))
    }

    #[test]
    fn a_codeword_passes_all_checks() {
        for z in [8, 32] {
            let code = Ldpc::new(z);
            let mut rng = Rng::new(3);
            let info: Vec<u8> = (0..code.k()).map(|_| rng.bit()).collect();
            assert!(syndrome_ok(&code, &code.encode(&info)), "z {z}");
        }
    }

    #[test]
    fn each_prefix_decodes_a_clean_block() {
        let code = Ldpc::new(16);
        let mut rng = Rng::new(4);
        let info: Vec<u8> = (0..code.k()).map(|_| rng.bit()).collect();
        let llr: Vec<f32> = code.encode(&info).iter().map(|&b| if b == 0 { 3.0 } else { -3.0 }).collect();
        for cols in [KB + CORE, 32, 64, NB] {
            assert_eq!(code.decode(&llr[..cols * 16], 20), (info.clone(), true), "{cols} columns");
        }
    }
}
