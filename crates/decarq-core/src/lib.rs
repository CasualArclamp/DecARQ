//! Signal profiles, the random number generator and bit tools that all DecARQ
//! crates share.

pub use num_complex::Complex32 as C32;

/// Internal sample rate of the modem (complex baseband), Hz. DESIGN.md section 2.
pub const FS: f64 = 12_000.0;

/// Every SNR figure in DecARQ has its noise measured in this bandwidth, Hz.
pub const SNR_BW_HZ: f64 = 2400.0;

/// A signal profile: one occupied bandwidth. DESIGN.md section 2.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Profile {
    P500,
    #[default]
    P2400,
    P2750,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::P500, Profile::P2400, Profile::P2750];

    /// Samples for each chip at [`FS`]. The chip rates divide 12 000 exactly.
    pub fn sps(self) -> usize {
        match self {
            Profile::P500 => 30,
            Profile::P2400 => 6,
            Profile::P2750 => 5,
        }
    }

    pub fn chip_rate(self) -> f64 {
        FS / self.sps() as f64
    }

    /// Roll-off of the root-raised-cosine chip pulse.
    pub fn rolloff(self) -> f32 {
        match self {
            Profile::P500 => 0.25,
            Profile::P2400 => 0.20,
            Profile::P2750 => 0.146,
        }
    }

    /// Occupied width, Hz: chip rate × (1 + roll-off).
    pub fn width_hz(self) -> f64 {
        self.chip_rate() * (1.0 + f64::from(self.rolloff()))
    }

    pub fn name(self) -> &'static str {
        match self {
            Profile::P500 => "500",
            Profile::P2400 => "2400",
            Profile::P2750 => "2750",
        }
    }

    pub fn from_name(s: &str) -> Option<Profile> {
        Profile::ALL.into_iter().find(|p| p.name() == s)
    }
}

/// xorshift64* with a splitmix64 start. Copied from QSB (`channel.rs`, same author).
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((z ^ (z >> 31)) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in (0, 1).
    pub fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    pub fn bit(&mut self) -> u8 {
        (self.next_u64() >> 40) as u8 & 1
    }

    /// Complex Gaussian with E|z|^2 = 1 (Box-Muller).
    pub fn gauss(&mut self) -> C32 {
        let r = (-self.unit().ln()).sqrt();
        let a = std::f64::consts::TAU * self.unit();
        C32::new((r * a.cos()) as f32, (r * a.sin()) as f32)
    }
}

/// Mean power of a complex signal.
pub fn power(x: &[C32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| f64::from(v.norm_sqr())).sum::<f64>() / x.len() as f64) as f32
}

/// CRC-32 (IEEE 802.3, reflected, polynomial 0xEDB88320).
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// Bytes to bits, most significant bit first, one bit in each byte.
pub fn bits_of(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1)).collect()
}

/// The reverse of [`bits_of`]. A last part of fewer than 8 bits is dropped.
pub fn bytes_of(bits: &[u8]) -> Vec<u8> {
    bits.as_chunks::<8>().0.iter().map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | (b & 1))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_agree_with_the_design() {
        assert!((Profile::P500.width_hz() - 500.0).abs() < 1.0);
        assert!((Profile::P2400.width_hz() - 2400.0).abs() < 1.0);
        assert!((Profile::P2750.width_hz() - 2750.0).abs() < 1.0);
    }

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn bits_round_trip() {
        let b = [0xA5u8, 0x01, 0xFF];
        assert_eq!(bytes_of(&bits_of(&b)), b);
    }
}
