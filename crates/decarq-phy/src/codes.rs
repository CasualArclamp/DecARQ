//! Spreading codes: the m-sequences of the probe and the scrambling chips.

use decarq_core::{C32, Rng};

/// One period of an m-sequence as +1 / -1 chips. `len` is 31 or 63.
///
/// Recurrences: x^5 + x^2 + 1 and x^6 + x + 1 (both primitive).
pub fn m_sequence(len: usize) -> Vec<f32> {
    let (deg, tap) = match len {
        31 => (5, 2),
        63 => (6, 1),
        _ => panic!("no m-sequence of length {len}"),
    };
    let mut reg = 1u32;
    (0..len)
        .map(|_| {
            let out = reg & 1;
            let fb = (reg ^ (reg >> tap)) & 1;
            reg = (reg >> 1) | (fb << (deg - 1));
            if out == 0 { 1.0 } else { -1.0 }
        })
        .collect()
}

/// The first `n` scrambling chips of the data part: unit-power QPSK points.
/// There is one sequence for each `code` number. The sender selects the number
/// to tell the receiver what the burst holds (see `dsss::identify`).
///
/// Draft: the chips come from the xorshift64* generator of `decarq-core` with a
/// start that the code number sets. The specification will name an LFSR.
pub fn scramble(code: u32, n: usize) -> Vec<C32> {
    let mut rng = Rng::new(0xDECA_0000 + u64::from(code));
    let s = std::f32::consts::FRAC_1_SQRT_2;
    (0..n)
        .map(|_| C32::new(if rng.bit() == 0 { s } else { -s }, if rng.bit() == 0 { s } else { -s }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m_sequences_have_the_ideal_periodic_autocorrelation() {
        for len in [31, 63] {
            let c = m_sequence(len);
            for shift in 1..len {
                let r: f32 = (0..len).map(|i| c[i] * c[(i + shift) % len]).sum();
                assert_eq!(r, -1.0, "length {len} shift {shift}");
            }
        }
    }
}
