//! `decarq-mailbox`: the mailbox station. It runs next to a DecARQ modem and
//! answers each station that connects (see `docs/MAIL.md`).
//!
//! Flags: --host H (127.0.0.1), --port P (8515), --dir D (where the mail is).

use decarq_chat::{Client, Event};
use decarq_mail::{Frame, Mailbox, Parser, date, default_dir};
use std::path::PathBuf;

fn stamp() -> String {
    date(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("decarq-mailbox [--host H] [--port P] [--dir D]");
        return;
    }
    let host = value("--host").unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = value("--port").and_then(|v| v.parse().ok()).unwrap_or(8515);
    let dir = value("--dir").map_or_else(|| default_dir("mailbox"), PathBuf::from);
    println!("mail folder: {}", dir.display());
    println!("waits for the modem on {host}:{port}");

    let client = Client::start_raw(&host, port, || {});
    let mut mailbox: Option<Mailbox> = None;
    let mut parser = Parser::default();
    let (mut peer, mut linked) = (String::new(), false);
    let events = client.events.lock().unwrap();
    for e in events.iter() {
        match e {
            Event::Tcp(up) => println!("{}  modem {}", stamp(), if up { "connected" } else { "gone" }),
            Event::MyCall(call) => {
                println!("{}  mailbox of {call}", stamp());
                mailbox = Some(Mailbox::new(dir.clone(), &call));
            }
            Event::State { state, peer: p } => {
                let now = state == "CONNECTED" || state == "CLOSING";
                if now && !linked {
                    println!("{}  {p} connects", stamp());
                    // A new station: no part of an old frame stays.
                    parser = Parser::default();
                } else if !now && linked {
                    println!("{}  {peer} is gone", stamp());
                }
                linked = now;
                peer = p;
            }
            Event::Bytes(bytes) => {
                let Some(mailbox) = mailbox.as_mut() else { continue };
                for frame in parser.feed(&bytes) {
                    let (answer, line) = mailbox.handle(&peer, &frame);
                    println!("{}  {line}", stamp());
                    client.send_bytes(answer.iter().flat_map(Frame::encode).collect());
                }
            }
            _ => {}
        }
    }
}
