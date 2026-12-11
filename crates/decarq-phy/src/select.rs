//! From a sounding to the link parameters (DESIGN.md section 3). All rules here
//! are draft; the simulator will set the limits.

use crate::probe::Sounding;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// DSSS and the fast levels: the receiver follows the channel.
    Coherent,
    /// The MFSK levels, for a channel that changes too fast.
    Mfsk,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkParams {
    pub guard_ms: f32,
    /// Useful part of the OFDM symbol, ms: 10.67, 21.33 or 42.67.
    pub symbol_ms: f32,
    /// 0 = few pilots, 2 = many.
    pub pilot_density: u8,
    pub family: Family,
    /// Data burst and ACK, seconds.
    pub cycle_s: f32,
}

pub fn select(s: &Sounding) -> LinkParams {
    let guard_ms = if s.delay_span_ms > 3.0 { 8.0 } else { 4.0 };
    // The channel must stay the same through one symbol: symbol * spread < 0.02.
    let symbol_ms = [42.67f32, 21.33, 10.67]
        .into_iter()
        .find(|t| t / 1000.0 * s.doppler_hz < 0.02)
        .unwrap_or(10.67);
    let family = if 10.67 / 1000.0 * s.doppler_hz > 0.06 { Family::Mfsk } else { Family::Coherent };
    let pilot_density = match s.doppler_hz {
        d if d < 0.3 => 0,
        d if d < 1.5 => 1,
        _ => 2,
    };
    let cycle_s = if s.snr_db < -5.0 {
        8.0
    } else if s.doppler_hz > 1.5 || s.snr_db > 15.0 {
        2.0
    } else {
        4.0
    };
    LinkParams { guard_ms, symbol_ms, pilot_density, family, cycle_s }
}
