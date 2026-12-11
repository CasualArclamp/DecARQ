//! The four frame types (DESIGN.md section 5): one block of payload bytes with
//! its CRC and its code.
//!
//! | Type | Coded information | Payload | Code |
//! |---|---|---|---|
//! | Tiny | 64 bits | 6 bytes | Polar, list of 8 |
//! | Short | 256 bits | 29 bytes | Polar, list of 32 |
//! | Long | 1024 bits | 124 bytes | LDPC, lifting size 64 |
//! | Extra long | 4096 bits | 508 bytes | LDPC, lifting size 256 |
//!
//! A tiny frame has a CRC-16 and a short frame a CRC-24; the list decoder also
//! uses them. An LDPC frame has a CRC-32. The receiver accepts a frame only when
//! the CRC is right.
//!
//! A list of L paths gives a wrong block L chances to pass the CRC. So the
//! tiny frame uses a list of 8, and the short frame has 24 CRC bits for its
//! list of 32.

use crate::ldpc::{Algo, Ldpc};
use crate::polar::Polar;
use decarq_core::{bits_of, bytes_of, crc32};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrameType {
    Tiny,
    Short,
    Long,
    ExtraLong,
}

impl FrameType {
    pub const ALL: [FrameType; 4] = [FrameType::Tiny, FrameType::Short, FrameType::Long, FrameType::ExtraLong];

    /// Information bits that the code carries, the CRC included.
    pub fn k(self) -> usize {
        match self {
            FrameType::Tiny => 64,
            FrameType::Short => 256,
            FrameType::Long => 1024,
            FrameType::ExtraLong => 4096,
        }
    }

    pub fn is_polar(self) -> bool {
        matches!(self, FrameType::Tiny | FrameType::Short)
    }

    pub fn crc_bits(self) -> usize {
        match self {
            FrameType::Tiny => 16,
            FrameType::Short => 24,
            _ => 32,
        }
    }

    pub fn payload_bytes(self) -> usize {
        (self.k() - self.crc_bits()) / 8
    }

    pub fn name(self) -> &'static str {
        match self {
            FrameType::Tiny => "tiny",
            FrameType::Short => "short",
            FrameType::Long => "long",
            FrameType::ExtraLong => "extra long",
        }
    }
}

enum Code {
    Polar(Polar),
    Ldpc(Ldpc),
}

/// A frame type with its code, ready to encode and decode.
pub struct Frame {
    pub ty: FrameType,
    code: Code,
}

const LDPC_ITERATIONS: usize = 50;

impl Frame {
    /// `n` is the number of code bits of a polar frame: a power of two, 2 k or
    /// more. An LDPC frame ignores it: each prefix of its code bits is a code.
    pub fn new(ty: FrameType, n: usize) -> Frame {
        let code = if ty.is_polar() {
            // Rank the positions near the working point: 1 dB above the Shannon
            // limit of the rate.
            let rate = ty.k() as f64 / n as f64;
            Code::Polar(Polar::new(n, ty.k(), ty.crc_bits(), crate::design::limit(rate) + 10.0 * rate.log10() + 1.0))
        } else {
            Code::Ldpc(Ldpc::new(ty.k() / crate::ldpc::KB))
        };
        Frame { ty, code }
    }

    /// Fewest and most code bits that a receiver can decode.
    pub fn code_bits(&self) -> (usize, usize) {
        match &self.code {
            Code::Polar(p) => (p.n, p.n),
            Code::Ldpc(l) => (l.n_min(), l.n_max()),
        }
    }

    /// Step of the code-bit count: an LDPC frame is sent in whole block columns.
    pub fn step(&self) -> usize {
        match &self.code {
            Code::Polar(p) => p.n,
            Code::Ldpc(l) => l.z,
        }
    }

    /// All code bits of a payload. The sender transmits a prefix first and, for an
    /// LDPC frame, the next bits in a repeat.
    pub fn encode(&self, payload: &[u8]) -> Vec<u8> {
        assert_eq!(payload.len(), self.ty.payload_bytes());
        match &self.code {
            Code::Polar(p) => p.encode(&bits_of(payload)),
            Code::Ldpc(l) => {
                let mut bytes = payload.to_vec();
                bytes.extend(crc32(payload).to_be_bytes());
                l.encode(&bits_of(&bytes))
            }
        }
    }

    /// The payload, if the CRC is right. `llr` holds the soft bits of a prefix of
    /// the code bits (a positive value is bit 0); soft bits of a repeat of the
    /// same code bit are added by the caller.
    pub fn decode(&self, llr: &[f32]) -> Option<Vec<u8>> {
        match &self.code {
            // A list of 8 for the CRC-16, of 32 for the CRC-24.
            Code::Polar(p) => p.decode(llr, if p.crc == 16 { 8 } else { 32 }).map(|bits| bytes_of(&bits)),
            Code::Ldpc(l) => {
                let bytes = bytes_of(&l.decode(llr, LDPC_ITERATIONS, Algo::SumProduct).0);
                let (payload, crc) = bytes.split_at(self.ty.payload_bytes());
                (crc32(payload).to_be_bytes() == crc).then(|| payload.to_vec())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_core::Rng;

    /// Soft bits of code bits at an Es/N0 (dB).
    fn noisy(bits: &[u8], es_db: f32, rng: &mut Rng) -> Vec<f32> {
        let sigma = (1.0 / (2.0 * 10f32.powf(es_db / 10.0))).sqrt();
        bits.iter()
            .map(|&b| 2.0 * ((1.0 - 2.0 * f32::from(b)) + sigma * rng.gauss().re * std::f32::consts::SQRT_2) / (sigma * sigma))
            .collect()
    }

    #[test]
    fn each_type_carries_its_payload_through_noise() {
        let mut rng = Rng::new(11);
        for ty in FrameType::ALL {
            // Rate 1/4, 2.5 dB above the Shannon limit of that rate in Eb/N0.
            let n = 4 * ty.k();
            let frame = Frame::new(ty, n);
            let payload: Vec<u8> = (0..ty.payload_bytes()).map(|_| (rng.next_u64() >> 30) as u8).collect();
            let sent = frame.encode(&payload);
            let llr = noisy(&sent[..n], -6.0 - 0.8 + 2.5, &mut rng);
            assert_eq!(frame.decode(&llr).as_deref(), Some(&payload[..]), "{}", ty.name());
        }
    }

    #[test]
    fn a_repeat_with_new_parity_rescues_a_long_frame() {
        // First send at rate 1/2 in noise that is too strong; then send the next
        // code bits, down to rate 1/4.
        let frame = Frame::new(FrameType::Long, 0);
        let mut rng = Rng::new(12);
        let payload: Vec<u8> = (0..124).map(|_| (rng.next_u64() >> 30) as u8).collect();
        let sent = frame.encode(&payload);
        let llr = noisy(&sent[..4096], -4.0, &mut rng);
        assert_eq!(frame.decode(&llr[..2048]), None);
        assert_eq!(frame.decode(&llr).as_deref(), Some(&payload[..]));
    }

    #[test]
    fn noise_alone_gives_no_frame() {
        let mut rng = Rng::new(13);
        for ty in FrameType::ALL {
            let frame = Frame::new(ty, 2 * ty.k());
            let llr: Vec<f32> = (0..2 * ty.k()).map(|_| rng.gauss().re * 2.0).collect();
            assert_eq!(frame.decode(&llr), None, "{}", ty.name());
        }
    }
}
