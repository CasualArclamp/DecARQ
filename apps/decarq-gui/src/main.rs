//! `decarq-gui`: the DecARQ window.
//!
//! At this stage the window runs two stations through the channel model
//! (DESIGN.md, milestone 1). It has no sound card and no PTT yet.
//!
//! Flags, for a run with nobody at the keyboard:
//!   --channel KEY   channel model (awgn, mq, mm, md, nvis, hm, hd, flutter)
//!   --snr DB        SNR in 2400 Hz
//!   --speed X       clock speed, 1 is real time
//!   --auto          connect at the start and send test messages
//!   --max-out N     the highest level out, 1 to 15 (also --max-in N)
//!   --monitor       start with the monitor (speakers) on
//!   --volume V      monitor volume, 0 to 1
//!   --tcp PORT      command port for applications (data port is PORT + 1); default 8515
//!   --real          sound card mode, with the saved settings and these:
//!   --call C --to C --in NAME --out NAME --ptt none|rigctld|rts|dtr
//!   --ptt-target T --drive D --tx-delay MS
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod audio;
mod engine;
mod host;
mod ptt;
mod real;
mod settings;
mod monitor;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let channel = value("--channel").unwrap_or_else(|| "mq".to_string());
    let snr: f32 = value("--snr").and_then(|v| v.parse().ok()).unwrap_or(16.0);
    let speed: f32 = value("--speed").and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let auto = args.iter().any(|a| a == "--auto");
    // The highest level out and in, 1 to 15.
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
    let flagged = args.iter().any(|a| a == "--real");
    if flagged {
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
        h
    };

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([980.0, 880.0])
            .with_min_inner_size([860.0, 660.0])
            .with_title("DecARQ"),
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
            let mut app = app::App::new(handle, speed, auto, shared, settings, (channel, snr));
            app.set_limits(max_out, max_in);
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}
