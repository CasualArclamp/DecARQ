//! The settings of the station, kept in `%APPDATA%\DecARQ\settings.txt` as
//! `name=value` lines.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// True: sound card and PTT. False: two stations on the channel model.
    pub real: bool,
    pub call: String,
    pub to: String,
    /// Device names; empty for the default device.
    pub input: String,
    pub output: String,
    /// Transmit audio level, 0 to 1.
    pub drive: f32,
    /// `none`, `rigctld`, `rts` or `dtr`.
    pub ptt: String,
    /// "host:port" for rigctld, or the serial port name.
    pub ptt_target: String,
    /// Time from PTT to the start of the audio, ms.
    pub tx_delay_ms: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            real: false,
            call: "N0CALL".to_string(),
            to: String::new(),
            input: String::new(),
            output: String::new(),
            drive: 0.5,
            ptt: "none".to_string(),
            ptt_target: String::new(),
            tx_delay_ms: 100,
        }
    }
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("DecARQ").join("settings.txt"))
}

impl Settings {
    pub fn load() -> Settings {
        let mut s = Settings::default();
        let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else { return s };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            s.set(k.trim(), v.trim());
        }
        s
    }

    pub fn set(&mut self, key: &str, v: &str) {
        match key {
            "real" => self.real = v == "true",
            "call" => self.call = v.to_uppercase(),
            "to" => self.to = v.to_uppercase(),
            "input" => self.input = v.to_string(),
            "output" => self.output = v.to_string(),
            "drive" => self.drive = v.parse().unwrap_or(self.drive).clamp(0.0, 1.0),
            "ptt" => self.ptt = v.to_string(),
            "ptt_target" => self.ptt_target = v.to_string(),
            "tx_delay_ms" => self.tx_delay_ms = v.parse().unwrap_or(self.tx_delay_ms).min(1000),
            _ => {}
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(p) = path() else { return Ok(()) };
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(
            p,
            format!(
                "real={}\ncall={}\nto={}\ninput={}\noutput={}\ndrive={}\nptt={}\nptt_target={}\ntx_delay_ms={}\n",
                self.real, self.call, self.to, self.input, self.output, self.drive, self.ptt, self.ptt_target, self.tx_delay_ms
            ),
        )
    }
}
