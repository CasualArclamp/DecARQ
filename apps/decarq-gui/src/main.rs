//! `decarq-gui`: the DecARQ station window, on the sound card and the radio.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    decarq_gui::run(false)
}
