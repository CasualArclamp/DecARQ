//! The error correction candidates of DESIGN.md section 5, and the bound that
//! they are measured against.
//!
//! Sign convention in all decoders: a positive soft bit means the bit is 0.

pub mod bound;
pub mod design;
pub mod frame;
pub mod ldpc;
pub mod polar;

/// CRC-16 (CCITT, polynomial 0x1021, start 0xFFFF) over bits; the result is 16 bits,
/// most significant first.
pub fn crc16_bits(bits: &[u8]) -> [u8; 16] {
    let mut crc = 0xFFFFu16;
    for &b in bits {
        let top = (crc >> 15) as u8 ^ (b & 1);
        crc <<= 1;
        if top == 1 {
            crc ^= 0x1021;
        }
    }
    std::array::from_fn(|i| ((crc >> (15 - i)) & 1) as u8)
}

/// CRC-24 (OpenPGP, RFC 4880: polynomial 0x864CFB, start 0xB704CE) over bits; the
/// result is 24 bits, most significant first.
pub fn crc24_bits(bits: &[u8]) -> [u8; 24] {
    let mut crc = 0x00B7_04CEu32;
    for &b in bits {
        let top = ((crc >> 23) as u8 ^ b) & 1;
        crc = (crc << 1) & 0x00FF_FFFF;
        if top == 1 {
            crc ^= 0x0086_4CFB;
        }
    }
    std::array::from_fn(|i| ((crc >> (23 - i)) & 1) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_check_value() {
        // CRC-16/CCITT-FALSE of "123456789" is 0x29B1.
        let bits = decarq_core::bits_of(b"123456789");
        assert_eq!(decarq_core::bytes_of(&crc16_bits(&bits)), [0x29, 0xB1]);
        // CRC-24/OPENPGP of "123456789" is 0x21CF02.
        assert_eq!(decarq_core::bytes_of(&crc24_bits(&bits)), [0x21, 0xCF, 0x02]);
    }
}
