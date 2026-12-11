//! The DecARQ command line: measurement commands on the channel model.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("channels") => {
            for m in decarq_chan::models() {
                println!("{:8} {}", m.key, m.name);
                for p in &m.paths {
                    println!("         {:4.1} ms  {:5.1} dB  shift {:5.2} Hz  spread {:5.2} Hz", p.delay_ms, p.gain_db, p.shift_hz, p.spread_hz);
                }
            }
        }
        _ => eprintln!("usage: decarq channels"),
    }
}
