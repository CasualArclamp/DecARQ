//! The DecARQ window, as a library for two exes:
//!
//! - `decarq-gui`: the station, on the sound card and the radio.
//! - `decarq-gui-test`: the test window. It also runs two stations through
//!   the channel model (DESIGN.md, milestone 1). Not for a release.
//!
//! Flags of both exes:
//!   --monitor       start with the monitor (speakers) on
//!   --volume V      monitor volume, 0 to 1
//!   --max-out N     the highest level out (also --max-in N)
//!   --width 500|2400  the width of a call from this station, Hz
//!   --tcp PORT      command port for applications (data port is PORT + 1); default 8515
//!   --real          the saved settings and these (the station always has them):
//!   --call C --to C --in NAME --out NAME --ptt none|rigctld|rts|dtr
//!   --ptt-target T --drive D --tx-delay MS
//!
//! Flags of the test window only, for a run with nobody at the keyboard:
//!   --channel KEY   channel model (awgn, mq, mm, md, nvis, hm, hd, flutter)
//!   --snr DB        SNR in 2400 Hz
//!   --speed X       clock speed, 1 is real time
//!   --auto          connect at the start and send test messages

mod app;
mod audio;
mod cat;
mod engine;
mod host;
mod look;
mod ptt;
mod real;
mod settings;
mod monitor;

/// Runs the window. `test` is the test window (`decarq-gui-test`): the
/// simulated link and its options. Else the station has the sound card only,
/// and it takes no test flag.
pub fn run(test: bool) -> Result<(), Box<dyn std::error::Error>> {
    // The window has no console: a panic goes to %APPDATA%\DecARQ\crash.txt
    // too, with the time and the version.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("DecARQ")) {
            let _ = std::fs::create_dir_all(&dir);
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("crash.txt")) {
                use std::io::Write;
                let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
                let _ = writeln!(f, "unix time {secs}, DecARQ {}, thread {thread}: {info}", env!("CARGO_PKG_VERSION"));
            }
        }
        default_hook(info);
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| if test || !matches!(name, "--channel" | "--snr" | "--speed") { args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned() } else { None };
    let channel = value("--channel").unwrap_or_else(|| "mq".to_string());
    let snr: f32 = value("--snr").and_then(|v| v.parse().ok()).unwrap_or(16.0);
    let speed: f32 = value("--speed").and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let auto = test && args.iter().any(|a| a == "--auto");
    // The highest level out and in, 1 to 24: it stands for its rate.
    let limit = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<usize>().ok()).map_or(usize::MAX, |n| n.saturating_sub(1));
    let (max_out, max_in) = (limit("--max-out"), limit("--max-in"));

    let shared = monitor::Shared::new();
    shared.on.store(args.iter().any(|a| a == "--monitor"), std::sync::atomic::Ordering::Relaxed);
    if let Some(v) = value("--volume").and_then(|v| v.parse::<f32>().ok()) {
        shared.set_volume(v.clamp(0.0, 1.0) * monitor::MONITOR_TOP);
    }
    host::start(value("--tcp").and_then(|v| v.parse().ok()).unwrap_or(host::DEFAULT_PORT));
    // The saved settings, then the flags. The flags are not saved.
    let mut settings = settings::Settings::load();
    // The test window starts on the simulated link, the station window on the
    // sound card.
    settings.real = !test;
    if let Some(v) = value("--width") {
        settings.set("width", &v);
    }
    let flagged = args.iter().any(|a| a == "--real");
    if flagged || !test {
        settings.real = true;
        for (flag, key) in [("--call", "call"), ("--to", "to"), ("--in", "input"), ("--out", "output"), ("--ptt", "ptt"), ("--ptt-target", "ptt_target"), ("--drive", "drive"), ("--tx-delay", "tx_delay_ms")] {
            if let Some(v) = value(flag) {
                settings.set(key, &v);
            }
        }
    }
    let handle = if settings.real {
        real::start(settings.clone(), shared.clone())
    } else {
        let h = engine::start(&channel, snr, shared.clone());
        let _ = h.cmd.send(engine::Cmd::Speed(speed));
        let _ = h.cmd.send(engine::Cmd::Width(settings.width));
        h
    };

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([980.0, 954.0])
            .with_min_inner_size([860.0, 734.0])
            .with_title(if test { "DecARQ test" } else { "DecARQ" }),
        ..Default::default()
    };
    eframe::run_native(
        "DecARQ",
        options,
        Box::new(move |cc| {
            // Dark, with almost square corners on all controls.
            let mut visuals = eframe::egui::Visuals::dark();
            let corner = eframe::egui::CornerRadius::same(1);
            let w = &mut visuals.widgets;
            for part in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                part.corner_radius = corner;
            }
            // One background for all of the window.
            let ground = eframe::egui::Color32::from_gray(27);
            visuals.panel_fill = ground;
            visuals.window_fill = ground;
            visuals.extreme_bg_color = eframe::egui::Color32::from_gray(18);
            visuals.window_corner_radius = corner;
            visuals.menu_corner_radius = corner;
            cc.egui_ctx.set_visuals(visuals);
            let mut app = app::App::new(handle, speed, auto, shared, settings, (channel, snr), test);
            app.set_limits(max_out, max_in);
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}
