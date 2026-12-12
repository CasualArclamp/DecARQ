//! `decarq-gui-test`: the DecARQ test window, with the simulated link, the
//! channel model and the test flags. Not for a release.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    decarq_gui::run(true)
}
