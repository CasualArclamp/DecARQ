//! `decarq-chat-cli`: the chat program for a console and for scripts.
//!
//! Flags: --host H (127.0.0.1), --port P (8515; the data port is P + 1),
//! --dir D (where received files go; default `received`).

use decarq_chat::{Client, Event};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HELP: &str = "\
  text              send a line to the other station
  /connect CALL     call a station
  /disconnect       end the link
  /send PATH        send a file
  /wait SECONDS     wait (for scripts)
  /wait sent        wait until the other station has all data
  /quit             leave the program";

#[derive(Default)]
struct Shared {
    /// From BUFFER lines; `usize::MAX` after a write, until the modem reports.
    buffer: AtomicUsize,
    linked: AtomicBool,
    up: AtomicBool,
    down: AtomicBool,
    call: Mutex<String>,
}

fn show(e: Event, shared: &Shared, peer: &mut String, tenth: &mut u64) {
    match e {
        Event::Tcp(true) => shared.up.store(true, Ordering::SeqCst),
        Event::Tcp(false) => {
            println!("* the modem closed the connection");
            shared.down.store(true, Ordering::SeqCst);
        }
        Event::MyCall(call) => {
            println!("* modem of {call}. /help shows the commands.");
            *shared.call.lock().unwrap() = call;
        }
        Event::Buffer(n) => shared.buffer.store(n, Ordering::SeqCst),
        Event::State { state, peer: p } => {
            *peer = p;
            // A link that closes is still a link.
            let was = shared.linked.swap(state == "CONNECTED" || state == "CLOSING", Ordering::SeqCst);
            match state.as_str() {
                "CONNECTED" if !was => println!("* connected to {peer}"),
                "CALLING" => println!("* calls {peer}"),
                "IDLE" if was => println!("* disconnected from {peer}"),
                "IDLE" => println!("* not connected"),
                _ => {}
            }
        }
        Event::Text(text) => println!("{peer}> {text}"),
        Event::FileStart { name, size } => {
            *tenth = 0;
            println!("* file comes in: {name}, {size} bytes");
        }
        Event::FileProgress { name, got, size } => {
            let now = got * 10 / size.max(1);
            if now > *tenth && got < size {
                *tenth = now;
                println!("  {name}: {} %", now * 10);
            }
        }
        Event::FileDone { name, path, size, seconds, ok } => {
            if ok {
                println!("* file received: {} ({size} bytes, {seconds:.0} s, {:.0} bit/s)", path.display(), size as f64 * 8.0 / seconds.max(0.001));
            } else {
                println!("* file {name} has a wrong checksum: it is kept as {}", path.display());
            }
        }
        Event::Note(text) => println!("* {text}"),
        Event::Bytes(_) => {}
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("decarq-chat-cli [--host H] [--port P] [--dir D]\n{HELP}");
        return;
    }
    let host = value("--host").unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = value("--port").and_then(|v| v.parse().ok()).unwrap_or(8515);
    let dir = PathBuf::from(value("--dir").unwrap_or_else(|| "received".to_string()));
    let client = Client::start(&host, port, dir, || {});
    let shared = Arc::new(Shared::default());

    std::thread::scope(|scope| {
        // The events go to the console from their own thread.
        scope.spawn(|| {
            let (mut peer, mut tenth) = (String::new(), 0);
            for e in client.events.lock().unwrap().iter() {
                show(e, &shared, &mut peer, &mut tenth);
            }
        });

        // Wait for the modem, 3 s at most.
        for _ in 0..30 {
            if shared.up.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !shared.up.load(Ordering::SeqCst) {
            eprintln!("no modem on {host}:{port}. Start decarq-gui first.");
            std::process::exit(1);
        }
        let warn = || {
            if !shared.linked.load(Ordering::SeqCst) {
                println!("* not connected: the modem keeps this until a link is up");
            }
        };
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if shared.down.load(Ordering::SeqCst) {
                break;
            }
            let line = line.trim_end_matches(['\r', '\n']);
            let (cmd, rest) = line.split_once(' ').map_or((line, ""), |(a, b)| (a, b.trim()));
            match cmd {
                "" => {}
                "/quit" | "/exit" => break,
                "/help" => println!("{HELP}"),
                "/connect" if !rest.is_empty() => {
                    client.command(&format!("CONNECT {rest}"));
                }
                "/disconnect" => {
                    client.command("DISCONNECT");
                }
                "/wait" if rest == "sent" => {
                    while shared.buffer.load(Ordering::SeqCst) != 0 && !shared.down.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                "/wait" => std::thread::sleep(Duration::from_secs_f64(rest.parse().unwrap_or(1.0))),
                "/send" if !rest.is_empty() => {
                    warn();
                    shared.buffer.store(usize::MAX, Ordering::SeqCst);
                    match client.send_file(Path::new(rest.trim_matches('"'))) {
                        Ok((name, size)) => println!("* file goes out: {name}, {size} bytes. /wait sent waits for the end."),
                        Err(why) => println!("* {why}"),
                    }
                }
                c if c.starts_with('/') => println!("* not a command: {line}\n{HELP}"),
                _ => {
                    warn();
                    shared.buffer.store(usize::MAX, Ordering::SeqCst);
                    client.send_text(line);
                    println!("{}> {line}", shared.call.lock().unwrap());
                }
            }
        }
        std::process::exit(0);
    });
}
