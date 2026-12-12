# DecARQ

DecARQ is an open ARQ modem for HF SSB radios. It is in the design and
simulator stage. No release is available.

- DSSS for the slow levels, down to -15 dB SNR (target).
- OFDM or single carrier for the fast levels, up to 10 kbps (target).
- A sounding at connect selects the waveform parameters.
- Incremental redundancy with soft combining.

Read [docs/DESIGN.md](docs/DESIGN.md) for the decisions, the draft air
interface and the plan.

Read [docs/HOST-API.md](docs/HOST-API.md) for the TCP interface and the
`decarq-chat` window.

Read [docs/MAIL.md](docs/MAIL.md) for mail through a mailbox station.

Licence: GPL-3.0-or-later.
