# DecARQ

[![release](https://img.shields.io/github/v/release/CasualArclamp/DecARQ?logo=github&label=release)](https://github.com/CasualArclamp/DecARQ/releases/latest) [![downloads](https://img.shields.io/github/downloads/CasualArclamp/DecARQ/total?logo=github&label=downloads)](https://github.com/CasualArclamp/DecARQ/releases)

DecARQ is an open ARQ modem for HF SSB radios. It sends data between two
stations through the audio of the radio, and it repeats the parts that do not
arrive.

> **Work in progress.** DecARQ runs in a simulator now. Nobody has tested it
> on a radio link yet. The air interface can change in each version, so all
> stations must use the same version.

## Screenshots

The station window with a link at 2400 Hz:

![The station window, 2400 Hz link](docs/img/station-2400.png)

The same window with a link at 500 Hz:

![The station window, 500 Hz link](docs/img/station-500.png)

The two pictures show version 0.1.12 on virtual audio cables, not on a radio.

## What it does

- It changes its level to the channel. There are 26 levels, from 31 bit/s to 10 594 bit/s (net rates in the simulator).
- It has four families of waveforms:

  | Levels | Waveform | For |
  |---|---|---|
  | 1 to 6 | DSSS | weak signals, down to about -14 dB SNR in 2400 Hz |
  | 7 to 15 | OFDM, QPSK to 256QAM | good channels, up to 10 594 bit/s |
  | 16 to 24 | MFSK and short-symbol OFDM (OFDM-S) | flutter paths, up to 1677 bit/s |
  | 25 to 26 | differential OFDM (D-OFDM) | paths of about 10 Hz with a long delay span, up to 1341 bit/s |

- It has two widths: 2400 Hz and 500 Hz. The calling station selects the width. The 500 Hz width has 15 levels, from 19 to 2168 bit/s, and 7 flutter levels, from 42 to 359 bit/s.
- A sounding at the start of each burst measures the SNR, the paths and the Doppler spread. The receiver uses these to select the next level.
- Each repeat adds new code bits. The receiver adds them to the bits that it already has (incremental redundancy with soft combining).
- The window shows the link, the FEC, the sounding, the received symbols and a waterfall.
- PTT by VOX, Hamlib `rigctld`, a serial RTS or DTR line, or CAT for the Yaesu FT-710 and the Icom IC-7300.
- Applications connect through a TCP interface. Chat and mail applications are included.

## Get it

Download the Windows exes from the
[releases](https://github.com/CasualArclamp/DecARQ/releases). They need no
install. `decarq-gui` is the station window.

To build from the source, install [Rust](https://rustup.rs). Then run this
command:

```
cargo build --release
```

## Documents

- [docs/DESIGN.md](docs/DESIGN.md): the decisions, the air interface, the measurements and the plan.
- [docs/HOST-API.md](docs/HOST-API.md): the TCP interface and the `decarq-chat` window.
- [docs/MAIL.md](docs/MAIL.md): mail through a mailbox station.

## Licence

GPL-3.0-or-later. Read [LICENSE](LICENSE).

You are responsible for your transmissions. Obey the rules of your licence
and of your band plan.
