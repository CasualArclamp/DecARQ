# DecARQ design

DecARQ is an open ARQ modem for HF SSB radios. The aim is a better link than
VARA HF: a lower SNR limit, a higher top rate, and a public specification.

This document holds the agreed scope, the draft air interface and the plan.
Change it when a decision changes.

Each number in this document has one of these labels:

- **decided**: Arclamp selected it in the question round of 2026-12-11.
- **derived**: the arithmetic is shown.
- **target**: a goal that the simulator must confirm.
- **draft**: a first value that a measurement can change.

- **measured**: a result from the simulator, with the command that gives it.

## 1. Decisions

Arclamp answered 50 questions on 2026-12-11. These are the results.

### Scope

| Item | Decision |
|---|---|
| Name | DecARQ (work name) |
| Home | New repo. DecDSSS and DecHAMDRM code comes in as git dependencies or credited copies. |
| Licence | GPL-3.0-or-later. The specification is public from day one. |
| Primary use | A reliable byte stream. Mail, files and chat are applications above it. |
| VARA on-air compatibility | No. |
| Host interfaces | Our own TCP API, and KISS. |
| Broadcast with no ARQ | Yes, in the first version. |
| First milestone | Loopback through the QSB channel model, with curves. |
| FM and VHF | Later. Keep the protocol layer independent of the waveform. |
| Encryption | No. Authentication only: a station can prove its callsign. |
| Compression | Optional, negotiated at connect. |

### Channel

| Item | Decision |
|---|---|
| Bandwidths | 500 Hz, 2400 Hz and 2750 Hz |
| Audio centre | 1500 Hz, fixed |
| Sample rates | 48 kHz at the sound card, 12 kHz internal |
| Delay spread | Guard of 4 ms or 8 ms. The sounding selects it. |
| Doppler spread | No fixed limit. The sounding selects the waveform parameters. |
| Frequency offset at connect | ±100 Hz |
| Lowest SNR for a connection | -15 dB in 2.4 kHz (target) |
| Top rate in 2400 Hz | 10 kbps at 30 dB (target) |
| Pass criteria | AWGN, ITU-R F.1487 mid-latitude, high-latitude flutter, real recordings |

### Waveforms

| Item | Decision |
|---|---|
| Bottom levels | DSSS |
| Flutter levels | Noncoherent MFSK, two or three levels |
| Fast levels | Build plain OFDM, DFT-spread OFDM and single carrier in the simulator. Select from the curves. |
| Top constellation | 64QAM first. 256QAM when measurements support it. |
| OFDM symbol length | The sounding selects one of two or three lengths. |
| Pilots | A new design. The sounding selects the density. The receiver does iterative estimation. |
| Crest factor | A different clip level for each level |
| Occupancy | Each level fills the full bandwidth. |
| Ladder | About 16 levels, MFSK levels extra |

### FEC and ARQ

| Item | Decision |
|---|---|
| Code | The best code possible. Measure LDPC, polar with CRC-aided list decode, and turbo at each block length. Use the best one for each length. |
| Repeats | Incremental redundancy with soft combining, in the first version |
| ARQ cycle | The sounding selects the length. |
| ACK | One robust DSSS burst at all levels. It carries the SNR and the next level. |
| Rate control | The receiver selects the level. |
| Asymmetry | The two directions can use different levels. |
| Turnaround | Automatic. The side with no data gives the turn. |
| Sounding | At connect, then each burst preamble updates the measurement. |
| Probe signal | A DSSS PN sequence. The connect burst is the probe. |

### Station

| Item | Decision |
|---|---|
| Callsigns | In clear in the connect and disconnect bursts, and each 10 minutes |
| Busy detector | On by default. The user can override it. |
| Functions | Beacon and CQ frame. Digipeater, only when the operator sets it up. Unattended gateway. Mail gateway. |
| PTT | Hamlib rigctld and a serial line (CAT, RTS or DTR) |
| TX/RX switch time | Measured at connect. The default is 150 ms. |
| Software | Rust: a core, a headless CLI, and an egui GUI |
| CPU | PC first. Keep a Raspberry Pi 4 possible. |
| VARA comparison | Dropped (Arclamp, 2026-12-12). The measure is our own curves on the channel models |
| On-air tests | The simulator, then one-way tests through public KiwiSDRs. Arclamp keys the transmitter. |

## 2. Signal profiles

All profiles use a 12 kHz complex baseband, centred on 1500 Hz audio.

| Profile | Chip rate | Samples for each chip | Roll-off | Occupied width |
|---|---|---|---|---|
| 500 | 400 chip/s | 30 | 0.25 | 400 × 1.25 = 500 Hz (derived) |
| 2400 | 2000 chip/s | 6 | 0.20 | 2000 × 1.20 = 2400 Hz (derived) |
| 2750 | 2400 chip/s | 5 | 0.146 | 2400 × 1.146 = 2750 Hz (derived) |

The chip rates divide 12 000 exactly. Thus the modem needs no fractional
resampler inside the profile.

## 3. Sounding

The connect burst is a DSSS PN sequence, sent some periods in sequence. The
answer burst is the same type. Each station thus measures its own receive
channel.

The sounding gives these values:

- the channel impulse response, and from it the delay spread;
- the change of the response from period to period, and from it the Doppler spread;
- the SNR in the profile bandwidth;
- the frequency offset;
- the TX/RX switch time of the two radios, from the answer delay.

The values select these parameters:

| Parameter | Choices (draft) | Rule (draft) |
|---|---|---|
| Guard | 4 ms, 8 ms | 8 ms when the delay spread is more than 3 ms |
| OFDM symbol | 10.7 ms, 21.3 ms, 42.7 ms | The longest symbol for which the channel is stable in one symbol |
| Pilot density | 3 steps | From the Doppler spread and the delay spread |
| Waveform family | Coherent, MFSK | MFSK when the Doppler spread is too large for the shortest symbol |
| ARQ cycle | 1 s to 8 s | Short for fast channels and high SNR, long for low SNR |
| First level | 1 to 16 | From the SNR, with a margin |

After the connect, the preamble of each burst gives the same values again.
The receiver puts changes in the ACK.

### The preamble (draft)

A preamble is one m-sequence, sent some periods in sequence: 63 chips for the
2400 and 2750 profiles, 31 chips for the 500 profile. The first periods have
the sign +1. The last 8 periods have the signs `- + + + - - + +`, which mark
the end. The connect preamble has 32 periods: 1.01 s in the 2400 profile.

### Measured: the sounding

Command: `decarq sound --channel KEY --snr DB --runs 30`, profile 2400.
Each line is the mean of the bursts that the receiver found.

| Channel (delay, spread) | SNR set | Found | SNR read | Delay span | Doppler spread |
|---|---|---|---|---|---|
| AWGN | 25 dB | 30 of 30 | 25.0 dB | 0.00 ms | 0.01 Hz |
| AWGN, offset -81 Hz | -15 dB | 30 of 30 | -15.0 dB | 0.00 ms | 0.49 Hz |
| Mid-latitude quiet (0.5 ms, 0.1 Hz) | 5 dB | 30 of 30 | 3.9 dB | 0.56 ms | 0.09 Hz |
| Mid-latitude moderate (1 ms, 0.5 Hz) | 5 dB | 30 of 30 | 4.2 dB | 0.99 ms | 0.40 Hz |
| Mid-latitude disturbed (2 ms, 1 Hz) | 5 dB | 30 of 30 | 4.3 dB | 2.00 ms | 0.85 Hz |
| High-latitude moderate (3 ms, 10 Hz) | 5 dB | 30 of 30 | 3.7 dB | 3.00 ms | 8.80 Hz |
| Mid-latitude moderate, offset 20 Hz | -12 dB | 25 of 30 | -12.7 dB | 0.45 ms | 0.51 Hz |

- The offset error was less than 0.2 Hz in each line.
- The SNR of a fading channel reads low because it is the SNR of one second,
  and the mean of the dB values is below the dB value of the mean.
- At -12 dB on two fading paths, the receiver did not find 5 of 30 bursts,
  and it lost the weaker path. The connect preamble is too short for the
  -15 dB target on a fading channel. This is open.
- A Doppler spread above about 15 Hz reads as 15 Hz: the period rate is
  31.7 Hz. That is sufficient to select the MFSK family.

### Measured: DSSS without FEC

Command: `decarq ber --channel awgn --snr DB --sf N [--qpsk]`.

| SNR | Level | Coded Eb/N0 | Raw BER | Theory |
|---|---|---|---|---|
| -8 dB | SF 16, BPSK | 3.9 dB | 0.0151 | 0.0137 |
| 3 dB | SF 2, QPSK | 2.8 dB | 0.0252 | 0.0252 |
| -14 dB | SF 32, BPSK | 0.9 dB | 0.113 | 0.059 |

The pilot takes 20 % of the power (draft). The crest factor of the burst is
5.1 dB for BPSK and 6.1 dB for QPSK. At -14 dB the pilot filter is too
short: the loss is about 1.5 dB. An iterative receiver, with the decoded
bits as pilots, is the planned repair.

## 4. Level ladder

### Range of the ladder

The bottom level must work at -15 dB SNR in 2400 Hz.

- C/N0 = -15 dB + 10 log(2400) = 18.8 dB-Hz (derived).
- A low-rate code with BPSK needs about 2.5 dB Eb/N0, losses included (draft).
- Bit rate = 18.8 - 2.5 = 16.3 dB-Hz = about 43 bit/s (derived).

The top level must give 10 kbps. The ratio is 10 000 / 43 = about 230, and
the SNR range is 45 dB. Sixteen levels then give steps of 3 dB (derived).
An earlier chat message said 1.5 dB. That figure was for about 32 levels.
Incremental redundancy fills the 3 dB gaps.

### Draft ladder, profile 2400

| Levels | Waveform | Modulation | Net rate |
|---|---|---|---|
| 1 to 5 | DSSS | BPSK then QPSK, spread factor 32 down to 2 | 40 to 700 bit/s |
| 6 to 9 | Fast candidate | QPSK | 900 to 2800 bit/s |
| 10 to 12 | Fast candidate | 16QAM | 3500 to 6000 bit/s |
| 13 to 16 | Fast candidate | 64QAM | 7000 to 10 400 bit/s |
| F1 to F3 | MFSK | 16 or 32 tones, noncoherent | 50 to 400 bit/s |

All rates are draft. The simulator sets the final table.

### Check of the top rate

OFDM with a 42.7 ms symbol (512-point FFT at 12 kHz) and a 4 ms guard:

- carrier interval = 12 000 / 512 = 23.44 Hz, thus 102 carriers in 2400 Hz;
- symbol rate = 1 / 46.7 ms = 21.4 symbols/s;
- 64QAM raw rate = 102 × 6 × 21.4 = 13.1 kbps;
- less 5 % pilots = 12.5 kbps; with a rate 5/6 code = 10.4 kbps (derived).

The 21.3 ms symbol needs a rate 9/10 code for the same result. Thus the top
level is possible only on slow channels.

### Fast waveform candidates

| Candidate | Strength | Weakness |
|---|---|---|
| Plain OFDM, clipped | Best in deep selective fades with a strong code | Crest factor |
| DFT-spread OFDM | Crest factor near single carrier, same equaliser | Noise increase in deep fades |
| Single carrier, turbo equaliser | Lowest crest factor, as MIL-STD-188-110 | Complex receiver |

The measure is net throughput at equal **peak** power, not equal average
power. This is the fair comparison for a peak-limited amplifier.

### Measured: the three candidates (M1.4)

**Result: plain OFDM with clip-and-filter is the waveform of the fast
levels.** Module `decarq_phy::fast`, command `decarq fast --channel KEY
--frames 200`.

What was built (all draft parameters):

- **OFDM:** 256-point FFT at 12 kHz (46.9 Hz interval, 21.3 ms symbol), 4 ms
  guard, 51 carriers. One carrier in six is a pilot, moved by two carriers
  each symbol. Clip-and-filter, three passes.
- **DFT-spread OFDM:** the same grid with 48 carriers. One symbol in five is
  a Zadoff-Chu pilot symbol. MMSE equaliser. No clip.
- **Single carrier:** 2000 baud, roll-off 0.2. Blocks of 104 data symbols
  and a 24-symbol unique word. MMSE equaliser in the frequency domain, one
  sample for each symbol. This is not a turbo equaliser.
- Each candidate estimates the channel from its own pilots. The channel fit
  uses the delay span, which the sounding gives in the modem.
- The burst timing and the noise level are given (not estimated). There is
  no frequency offset.
- Each burst holds one extra long LDPC frame, with the bits mixed through
  the burst.

The figure is the **peak Eb/N0** in dB for a frame error rate of 10 %:
the SNR at the mean power, plus the crest factor, less 10 log of (net bit
rate / 2400). The crest factor is the highest sample of a burst against
the mean power. Lower is better. 200 frames for each point, the same fades
for each candidate.

| Mode | Candidate | Net bit/s | Crest dB | AWGN | Quiet | Moderate | Disturbed |
|---|---|---|---|---|---|---|---|
| QPSK, rate 1/2 | OFDM, clipped | 1654 | 4.5 | 8.0 | 15.4 | 13.5 | 12.8 |
| QPSK, rate 1/2 | DFT-spread OFDM | 1458 | 7.2 | 10.2 | 17.2 | 15.3 | 15.2 |
| QPSK, rate 1/2 | Single carrier | 1574 | 5.3 | 8.0 | 14.9 | 13.2 | 13.5 |
| 16QAM, rate 1/2 | OFDM, clipped | 3274 | 4.4 | 11.0 | 18.2 | 16.7 | 16.6 |
| 16QAM, rate 1/2 | DFT-spread OFDM | 2917 | 7.6 | 13.3 | 21.2 | 20.1 | 19.3 |
| 16QAM, rate 1/2 | Single carrier | 3121 | 6.5 | 11.3 | 20.1 | 18.6 | 18.5 |
| 64QAM, rate 1/2 | OFDM, clipped | 4861 | 5.4 | 14.3 | 21.3 | 20.6 | 20.2 |
| 64QAM, rate 1/2 | DFT-spread OFDM | 4011 | 7.6 | 16.3 | 25.8 | 24.3 | 23.6 |
| 64QAM, rate 1/2 | Single carrier | 4427 | 6.8 | 14.8 | 24.1 | 23.0 | 22.7 |
| 64QAM, rate 2/3 | OFDM, clipped | 6417 | 6.1 | 17.0 | 24.5 | 23.6 | 23.7 |
| 64QAM, rate 2/3 | DFT-spread OFDM | 5347 | 7.4 | 17.9 | 28.8 | 27.4 | 27.2 |
| 64QAM, rate 2/3 | Single carrier | 6139 | 6.6 | 16.4 | 26.5 | 26.1 | 26.1 |

What the figures show:

- **16QAM and 64QAM on the fading channels: OFDM needs 1.9 to 2.9 dB less
  peak power than the single carrier**, and 2.7 to 4.5 dB less than
  DFT-spread OFDM.
- QPSK: OFDM and the single carrier are equal within 0.7 dB on each
  channel.
- AWGN: OFDM and the single carrier are equal within 0.6 dB.
- DFT-spread OFDM is last in almost each line. Its pilot symbols cost rate,
  and its crest factor (7.2 to 7.6 dB) is not lower than that of clipped
  OFDM.
- The single carrier loses in selective fades because a linear equaliser
  increases the noise at a notch. A turbo equaliser can get some of this
  back. It was not built.

### Measured: the OFDM clip level

Command: `decarq fast --channel KEY --only ofdm --clip DB`. Peak Eb/N0 in
dB, 100 frames, AWGN / mid-latitude moderate.

| Clip dB | Crest dB | QPSK 1/2 | 16QAM 1/2 | 64QAM 1/2 | 64QAM 2/3 |
|---|---|---|---|---|---|
| 1 | 4.1 | 7.9 / 13.3 | 10.7 / 17.0 | 16.4 / 24.4 | fails |
| 2 | 4.5 | 8.0 / 13.7 | 11.0 / 16.4 | 15.2 / 22.0 | 25.8 / fails |
| 3 | 4.9 | 8.5 / 13.8 | 11.3 / 16.8 | 14.6 / 20.7 | 19.1 / 27.8 |
| 4 | 5.5 | 9.0 / 14.0 | 11.3 / 17.2 | 14.3 / 20.4 | 17.5 / 24.4 |
| 5 | 6.2 | 9.7 / 14.6 | 11.7 / 17.6 | 14.9 / 20.3 | 17.0 / 23.5 |
| 6 | 6.9 | 10.4 / 15.4 | 12.4 / 18.2 | 15.2 / 20.8 | 17.5 / 23.9 |
| 7 | 7.7 | 11.2 / 16.1 | 13.2 / 18.8 | 15.7 / 21.4 | 18.2 / 24.6 |
| 9 | 9.3 | 12.8 / 17.7 | 14.8 / 20.4 | 17.0 / 22.9 | 19.5 / 25.5 |

- A hard clip is worth up to 4.9 dB of peak power against a 9 dB clip
  (QPSK on AWGN). The code corrects the clip products.
- The levels in use: 2 dB for QPSK and 16QAM, 4 dB for 8PSK and 32QAM
  (from a sweep of 1 to 6 dB), 4 dB for 64QAM at rate 1/2,
  5 dB for 64QAM at rate 2/3. This agrees with the decision "different for
  each level".
- The receiver knows the clip products as a noise term in its soft bits.

Limits of this comparison:

- The second path of each test channel is on the symbol grid of the single
  carrier (0.5, 1 and 2 ms at 2000 baud).
- The equalised candidates count 0.3 % of the signal as noise (model
  error). Without that, they failed at a high SNR.
- All three add the error that their decisions leave to the noise term.
- The single carrier has no clip. A clip with a second filter pass was not
  tried.

### Measured: the MFSK levels (M1.5)

Module `decarq_phy::mfsk`, command `decarq mfsk --channel KEY`. One tone
at a time, received by tone power only. The tones fill 2400 Hz. A symbol
is a guard time and one tone period. The crest factor is 0 dB.

| Level | Tones | Interval | Symbol | Frame | Code rate | Payload rate |
|---|---|---|---|---|---|---|
| F1 | 32 | 75 Hz | 18.7 ms | short | 1/4 | 61 bit/s |
| F2 | 16 | 150 Hz | 10.7 ms | short | 1/4 | 85 bit/s |
| F3 | 16 | 150 Hz | 10.7 ms | long | 1/2 | 182 bit/s |

SNR in 2400 Hz for a frame error rate of 10 %, 100 frames, one frame in a
burst, burst timing given:

| Channel | F1 | F2 | F3 |
|---|---|---|---|
| AWGN | -8.3 dB | -6.2 dB | -4.2 dB |
| Mid-latitude moderate (1 ms, 0.5 Hz) | -7.1 dB | -4.4 dB | -0.7 dB |
| Auroral flutter (one path, 25 Hz) | -8.1 dB | -6.1 dB | -1.1 dB |
| High-latitude moderate (3 ms, 10 Hz) | -8.1 dB | -6.1 dB | -1.7 dB |
| High-latitude disturbed (7 ms, 30 Hz) | -6.5 dB | -2.8 dB | 2.6 dB |

The coherent link for comparison (`decarq arq`, rate control, 300 s):

| Channel | -10 dB | -4 dB | 2 dB | 8 dB |
|---|---|---|---|---|
| Auroral flutter | 1 bit/s | 12 bit/s | 39 bit/s | 55 bit/s |
| High-latitude moderate | 10 bit/s | 60 bit/s | 222 bit/s | 573 bit/s |

- On the flutter channel the coherent link almost fails: it does not
  identify 19 to 36 bursts of about 40. MFSK is necessary there.
- With a Doppler spread of 10 Hz the coherent DSSS levels still work.
- The MFSK levels lose less than 2 dB from AWGN to the flutter channels,
  except on the 7 ms channel.
- The MFSK Eb/N0 is 7 to 8 dB on AWGN. The coherent levels are about 5 dB
  better where they work. The constant envelope gets 4 to 6 dB of mean
  power back on a peak-limited transmitter.

Open for the MFSK levels: a preamble and an ACK that work by tone power
(the PN preamble and the pilot ACK need a steady phase for 30 to 130 ms),
then the place in the ladder and in the link.

## 5. FEC

Three candidates go through the same test at each block length:

1. QC-LDPC, protograph with a raptor-like extension, designed here. It gives
   incremental redundancy from one mother code.
2. Polar code with CRC-aided successive-cancellation list decode.
3. Turbo code, as a reference for VARA.

Block lengths in the test: 64, 128, 256, 512, 1024, 4096 and 16 200 bits.
The measure is the SNR for a frame error rate of 1 %, and the distance to
the finite-length bound. The ACK and control bursts are short blocks. The
data bursts are long blocks. One code family for each is the expected result.

Existing code: `decdsss-fec` has a QC-IRA LDPC with a min-sum decoder.
`decsat-fec` has the DVB-S2 short codes with BCH.

### Measured: the comparison

Command: `decarq fec --max-k 4096`. The figure is the Eb/N0 in dB for a
frame error rate of 1 %, on BPSK with white noise. The value in brackets is
the distance to the bound. The bound is the normal approximation of
Polyanskiy, Poor and Verdu; a code can be a little below it at short lengths.
Each k includes a CRC-16. The LDPC decoder does 50 iterations.

| Rate | k | n | Bound | Polar, list 8 | Polar, list 32 | LDPC, min-sum | LDPC, sum-product |
|---|---|---|---|---|---|---|---|
| 1/2 | 64 | 128 | 1.89 | 1.95 (+0.06) | 1.75 (-0.14) | 3.50 (+1.61) | 3.51 (+1.62) |
| 1/2 | 128 | 256 | 1.47 | 1.79 (+0.32) | 1.48 (+0.00) | 2.82 (+1.35) | 2.74 (+1.27) |
| 1/2 | 256 | 512 | 1.14 | 1.72 (+0.58) | 1.43 (+0.29) | 2.40 (+1.26) | 2.31 (+1.17) |
| 1/2 | 512 | 1024 | 0.89 | 1.58 (+0.69) | 1.35 (+0.47) | 2.03 (+1.15) | 1.87 (+0.99) |
| 1/2 | 1024 | 2048 | 0.69 | 1.47 (+0.77) | not run | 1.74 (+1.05) | 1.75 (+1.06) |
| 1/2 | 4096 | 8192 | 0.45 | not run | not run | 1.50 (+1.05) | 1.25 (+0.80) |
| 1/4 | 64 | 256 | 0.99 | 1.23 (+0.24) | 0.82 (-0.17) | 3.25 (+2.26) | 2.91 (+1.92) |
| 1/4 | 128 | 512 | 0.52 | 1.07 (+0.55) | 0.72 (+0.20) | 2.62 (+2.10) | 2.25 (+1.73) |
| 1/4 | 256 | 1024 | 0.17 | 1.00 (+0.83) | 0.71 (+0.54) | 2.27 (+2.10) | 1.65 (+1.48) |
| 1/4 | 512 | 2048 | -0.09 | 0.79 (+0.88) | not run | 1.98 (+2.07) | 1.29 (+1.39) |
| 1/4 | 1024 | 4096 | -0.29 | 0.76 (+1.05) | not run | 2.00 (+2.29) | 0.87 (+1.16) |
| 1/4 | 4096 | 16384 | -0.53 | not run | not run | 1.45 (+1.99) | 0.45 (+0.99) |

Results:

- **Short blocks, k up to about 512: polar.** With a list of 32 it is at the
  bound for k = 128 and 0.5 dB from it for k = 512.
- **Long blocks: LDPC with the sum-product decoder.** At k = 4096 it is 0.8 dB
  from the bound at rate 1/2 and 1.0 dB at rate 1/4.
- At k = 1024 the two are near: polar with a list of 8 is 0.3 dB better at
  rate 1/2 and 0.1 dB better at rate 1/4.
- Min-sum loses up to 1.1 dB against sum-product at rate 1/4. Sum-product is
  thus the default.

### The LDPC code (own search)

Arclamp selected our own search on 2026-12-11, not the 5G NR tables.

The code is one mother code for the rates 4/5 to 1/5, with 16 information
block columns. It has a dense core of 4 rows and 60 less dense rows after it.
The parity is one zig-zag through all rows, so each prefix of the rows is a
repeat-accumulate code of its own. A repeat sends the next columns.

The search (`decarq ldpc-search --tries 30`, file `design.rs`) adds one row
at a time. For each row it compares about 180 random column sets and keeps
the set with the lowest decoding threshold. The threshold comes from the
protograph EXIT analysis.

| Rate | Threshold | Shannon limit | Gap |
|---|---|---|---|
| 0.800 | 2.57 dB | 2.04 dB | 0.53 dB |
| 0.667 | 1.49 dB | 1.06 dB | 0.43 dB |
| 0.500 | 0.61 dB | 0.19 dB | 0.43 dB |
| 0.400 | 0.47 dB | -0.24 dB | 0.71 dB |
| 0.333 | 0.29 dB | -0.50 dB | 0.79 dB |
| 0.250 | 0.03 dB | -0.79 dB | 0.82 dB |
| 0.200 | 0.27 dB | -0.96 dB | 1.24 dB |

What the work showed (all measured):

- A search with no limits gave a gap of 0.35 dB at rate 1/2, but it left two
  columns at weight 3. That code had an error floor at rate 1/4: the failed
  frames had 6 to 10 wrong bits, all in those two columns.
- The rule that removed the floor: a column whose weight is behind a
  schedule goes into the next row. The cost is about 0.1 dB of threshold at
  rate 1/2 and 0.2 dB at rate 1/4.
- A stricter rule (the lightest columns in each row) cost 0.5 dB.
- One information column that is not sent gave thresholds 0.1 dB lower, but
  codes with error floors at some block sizes. It is off.
- The frame is right before all parity checks hold, at low rates. The
  receiver thus accepts a block by its CRC.

Open: the gap below rate 0.4, a better core for the rate 4/5, a search for
the shifts (they are random with a 4-cycle check), the turbo reference, and
a polar code for lengths that are not a power of two.

### Frame types

Arclamp asked for a set of tiny, short, long and extra long frame types
(2026-12-11). File `frame.rs`.

| Type | Coded information | Payload | CRC | Code |
|---|---|---|---|---|
| Tiny | 64 bits | 6 bytes | 16 bits | Polar, list 8 |
| Short | 256 bits | 29 bytes | 24 bits | Polar, list 32 |
| Long | 1024 bits | 124 bytes | 32 bits | LDPC, lifting size 64 |
| Extra long | 4096 bits | 508 bytes | 32 bits | LDPC, lifting size 256 |

- The sizes are draft. The link selects the type from the level and from the
  quantity of data that waits.
- Tiny is for the ACK, the connect data and the bottom levels. The air time
  of each type at each level goes into the level table when the ladder is
  final.
- A long or extra long frame can get new parity bits in a repeat. A test
  shows it: a long frame that fails at rate 1/2 decodes after the next bits
  down to rate 1/4.
- A polar frame has one fixed length at this time. A repeat sends the same
  bits again, and the receiver adds the soft bits.

## 6. ARQ

Arclamp selected "ARQ first" on 2026-12-11, before the fast waveforms. The link
thus runs on the DSSS levels at this time. Crate `decarq-link`.

### How it works (draft, implemented)

- One cycle is one data burst and one ACK burst. Data goes one way.
- A data burst is a preamble and some frames of one type. A fixed shuffle
  mixes the code bits of the frames through the burst.
- **Each burst starts with a known BPSK PN preamble**, at all levels. The
  receiver correlates against it, so it is more robust than the slowest
  data level. Levels 1 to 3 use the long one (1.0 s). Levels 4 to 6 use a
  short one (4 periods and the tail, 0.38 s).
- **A burst has no header.** The scrambling sequence of the burst is one of
  192, and its number gives the ACK class that the sender asks for (1 bit),
  the level, the sequence number (2 bits) and the repeat number (2 bits). The receiver tries the 96 sequences on the pilot;
  only the right one gives a pilot. This costs no air time.
- A repeat sends the next code bits of the same frames, round a ring. For an
  LDPC frame that is new parity. For a polar frame it is the same bits again.
- The receiver adds the soft bits of all bursts of one sequence number and
  decodes again. It gives the frames out when all of them have a right CRC.
- **The ACK has no coded frame.** It is a preamble and a pilot at full
  power. The number of the scrambling sequence is the message, one of 2048
  for each class: the sequence number that the receiver waits for (2 bits),
  the level that it wants (4 bits), the level of the burst that it gave
  out last (4 bits) and "this station has data" (1 bit).
- The sender finds the sequence from block powers (256 chips in phase,
  then powers added). This needs no channel estimate. The other 255
  sequences give the noise level, and the best one counts only if noise
  gives its energy with a probability below 1e-9 (derived, gamma tail).
- There are two ACK classes. The robust ACK has the long preamble and 2048
  pilot chips (2.0 s in all). The fast ACK has the short preamble and 512
  chips (0.64 s). The sender asks for the fast ACK when the last ACK came
  in at 0 dB or more.
- The sender can frame one sequence number at two levels, when the level
  changes with data in flight. The "gave out last" level tells it which one
  got through, and thus how many bytes. Without that, such a change lost
  data (found in the mm and md runs at -10 dB).
- The receiver selects the level from the smoothed SNR of the preambles. A
  margin moves up 0.5 dB when a first burst fails and down 0.05 dB when it
  is good.
- With no ACK, the sender sends the next repeat. After three cycles with no
  ACK it goes one level down.

### Levels, profile 2400 (draft)

Command: `decarq levels`. "Payload rate" is the rate while the data part
of a burst is on the air.

| Level | Waveform | Frames in a burst | Code rate | Payload rate | Selected from |
|---|---|---|---|---|---|
| 1 | DSSS BPSK, SF 12 | 2 tiny | 1/4 | 31 bit/s | always |
| 2 | DSSS BPSK, SF 6 | 1 short | 1/4 | 76 bit/s | -11.5 dB |
| 3 | DSSS BPSK, SF 6 | 2 short | 1/2 | 151 bit/s | -8.5 dB |
| 4 | DSSS BPSK, SF 2 | 1 long | 1/4 | 242 bit/s | -8.0 dB |
| 5 | DSSS BPSK, SF 2 | 2 long | 1/2 | 484 bit/s | -5.0 dB |
| 6 | DSSS QPSK, SF 2 | 1 extra long | 1/2 | 992 bit/s | -2.0 dB |
| 7 | OFDM QPSK, clip 2 dB | 2 extra long | 1/2 | 1654 bit/s | 3.0 dB |
| 8 | OFDM 8PSK, clip 4 dB | 3 extra long | 1/2 | 2481 bit/s | 6.0 dB |
| 9 | OFDM 16QAM, clip 2 dB | 4 extra long | 1/2 | 3308 bit/s | 9.0 dB |
| 10 | OFDM 32QAM, clip 4 dB | 5 extra long | 1/2 | 4135 bit/s | 11.0 dB |
| 11 | OFDM 64QAM, clip 4 dB | 6 extra long | 1/2 | 4961 bit/s | 13.0 dB |
| 12 | OFDM 64QAM, clip 5 dB | 8 extra long | 2/3 | 6615 bit/s | 16.5 dB |
| 13 | OFDM 64QAM, clip 6 dB | 10 extra long | 4/5 | 7942 bit/s | 19.5 dB |
| 14 | OFDM 256QAM, clip 7 dB | 12 extra long | 2/3 | 8831 bit/s | 21.5 dB |
| 15 | OFDM 256QAM, clip 8 dB | 14 extra long | 4/5 | 10 594 bit/s | 25.0 dB |

An OFDM burst is the short preamble, a pilot-only header of 512 chips
(0.26 s) and 4.9 to 5.5 s of OFDM symbols. The scrambling sequence of the
header gives the level, the sequence number and the repeat number.

The receiver of an OFDM burst is complete (no given values):

- The sounding of the preamble gives the timing, the frequency offset and
  the delay span. Only taps within 10 dB of the strongest one count: the
  short preamble gives weak false taps.
- The OFDM pilots give the noise level and the SNR for the rate control.
  The known clip products are taken out of the noise.
- Among the OFDM levels, the receiver asks for one level up at a time.

### Measured: throughput with rate control

Command: `decarq arq --channel KEY --snr -16 --to 38 --step 3 --seconds 600`.
The figure is payload bit/s with all overhead: preambles, headers, ACK
bursts and 150 ms for each TX/RX switch. No run gave a wrong byte. The SNR
is at the mean power; the crest factor of a level is not in it.

| SNR in 2400 Hz | AWGN | Mid-latitude quiet | Mid-latitude moderate | Mid-latitude disturbed |
|---|---|---|---|---|
| -16 dB | 5 | 2 | 1 | 0 |
| -13 dB | 16 | 7 | 4 | 4 |
| -10 dB | 35 | 13 | 17 | 15 |
| -7 dB | 136 | 36 | 43 | 39 |
| -4 dB | 272 | 71 | 115 | 112 |
| -1 dB | 556 | 145 | 222 | 233 |
| 2 dB | 672 | 286 | 393 | 449 |
| 5 dB | 1130 | 585 | 759 | 663 |
| 8 dB | 1726 | 1062 | 1125 | 1032 |
| 11 dB | 2721 | 1472 | 1489 | 1378 |
| 14 dB | 3411 | 2006 | 2068 | 1675 |
| 17 dB | 4529 | 2715 | 2715 | 2154 |
| 20 dB | 5421 | 3410 | 3507 | 2485 |
| 23 dB | 6419 | 4143 | 4262 | 3676 |
| 26 dB | 7135 | 5430 | 5076 | 4777 |
| 29 dB | 7644 | 6452 | 6223 | 4956 |
| 32 dB | 7644 | 7156 | 6157 | 6119 |
| 35 dB | 7644 | 7344 | 6145 | 5350 |
| 38 dB | 7644 | 7344 | 6421 | 5793 |

- The top is 7644 bit/s on AWGN from 29 dB, and 5300 to 7300 bit/s on the
  fading channels from 29 to 35 dB.
- The top level gives 10 594 bit/s in the burst and 7644 bit/s in the
  link: the fixed parts of a cycle take 28 %.
- The 10 kbps target in the link needs less cycle overhead: longer bursts
  on steady channels, shorter gaps, or a repeat of only the failed frames.
- The clip levels of levels 13 to 15 come from a sweep of 4 to 12 dB on
  AWGN and on the quiet channel (`decarq fast --top --only ofdm --clip
  DB`). Their crest factors are 6.8, 7.5 and 8.3 dB.

**The 8PSK and 32QAM levels (levels 8 and 10).** The steps from QPSK to
16QAM and from 16QAM to 64QAM were 6 dB and 4 dB. 8PSK has Gray labels.
32QAM is a cross: the Gray labels of an 8 by 4 rectangle, with the outer
columns moved above and below the middle. Measured (`decarq fast --bridge
--only ofdm --clip DB`, and `decarq arq`, 600 s):

- Peak Eb/N0 for 10 % frame errors on AWGN, clip 4 dB: 10.3 dB for 8PSK
  (QPSK 8.0, 16QAM 11.0) and 13.1 dB for 32QAM (64QAM at rate 1/2 14.3).
- On AWGN the link gives 1699 bit/s at 8 dB (1232 before) and 2721 bit/s
  at 11 dB (2288 before).
- On the fading channels the change is from -24 % to +33 % at single
  points, and near zero in the mean. That is inside the spread between
  runs, which is about 10 %.
- The level field has 4 bits, so 16 levels is the limit of this format.

History of the top figure on AWGN: 477 bit/s with the long preamble and a
coded 2.6 s ACK, 685 bit/s with the short preamble and a coded fast ACK,
692 bit/s with the pilot ACK, all on the DSSS levels only.

Faults found on the way to these figures:

- The short preamble reads no SNR above about 10 dB. The link stayed at
  level 7. The OFDM pilots now give the SNR.
- On fading channels the short preamble gave a delay span that was too
  long. The channel fit then used too many paths, the noise read low and
  the link went to the top level at 5 to 8 dB.
- The search for an OFDM header gave a false alarm on about one DSSS
  burst in ten, and that burst was lost. The limit was 1e-4 for each
  sequence number, and the list grew from 224 to 1152 numbers with the
  size classes and the new levels. On AWGN at -4 dB the link went from
  259 to 213 bit/s. The limit is now 1e-8, and the link gives 272 bit/s.
  Found with `git worktree` builds of four commits.
- The noise level from the short preamble made the 64QAM soft bits too
  weak. The top level never decoded in one burst.
- The short preamble counted products of its own sign changes as noise.
  Its SNR read 6.8 dB at 30 dB. The noise now comes from the two periods
  with +1 neighbours, and the SNR reads right from -4 to 30 dB
  (`decarq sound --short`).

### Measured: three ACK designs on the fading channels

Mean of three seeds, 800 s each, payload bit/s. "Coded" is one tiny polar
frame at SF 12 (2.6 s). "Pilot" is the pilot-only ACK.

| Channel | ACK | -13 dB | -10 dB | -7 dB | -4 dB | -1 dB |
|---|---|---|---|---|---|---|
| Quiet | Coded | 5 | 13 | 33 | 71 | 139 |
| Quiet | Pilot, 2048 chips | 6 | 13 | 32 | 73 | 153 |
| Quiet | Pilot, 4096 chips | 6 | 12 | 27 | 59 | 123 |
| Moderate | Coded | 3 | 10 | 37 | 100 | 178 |
| Moderate | Pilot, 2048 chips | 4 | 15 | 36 | 88 | 163 |
| Moderate | Pilot, 4096 chips | 3 | 12 | 30 | 91 | 158 |
| Disturbed | Coded | 2 | 10 | 31 | 105 | 175 |
| Disturbed | Pilot, 2048 chips | 4 | 15 | 35 | 112 | 191 |
| Disturbed | Pilot, 4096 chips | 4 | 12 | 33 | 95 | 179 |

What these figures show:

- The pilot ACK with 2048 chips is better at -13 and -10 dB and about
  equal above. The spread between seeds is about 10 %.
- A stronger code for the coded ACK (24 bits in 256 or 512 code bits) cut
  the losses on AWGN but not in fades. The 512-bit one lost throughput.
- A longer ACK loses more in cycle time than it gets back.
- **The loss that stays is the fade.** On AWGN at -10 dB no cycle fails.
  On the fading channels at -10 dB about one cycle in five loses the ACK,
  and as many lose the data burst. A burst of 1 to 3 s sits inside one
  fade, so only time diversity or more power can help.

### Measured: one level, AWGN (before the overhead cut)

Command: `decarq arq --channel awgn --snr -16 --to 5 --step 3 --seconds 120 --level N`.

| SNR | Level 1 | Level 2 | Level 3 | Level 4 | Level 5 | Level 6 |
|---|---|---|---|---|---|---|
| -16 dB | 4 | 8 | 4 | 8 | 0 | 0 |
| -13 dB | 13 | 29 | 23 | 24 | 32 | 32 |
| -10 dB | 13 | 33 | 38 | 55 | 79 | 65 |
| -7 dB | 13 | 33 | 65 | 119 | 111 | 162 |
| -4 dB | 13 | 33 | 65 | 119 | 237 | 227 |
| -1 dB | 13 | 33 | 65 | 119 | 237 | 486 |

What the figures show:

- **The fixed overhead was too large.** A cycle at level 6 was 4.1 s of data
  in about 8.4 s. It is now about 5.9 s: preamble 0.38 s, fast ACK 0.7 s,
  switches 0.3 s and 0.4 s of margins in the model. The link gives 685
  bit/s from a 992 bit/s level.
- **A high level with repeats is better than a low level.** At -13 dB,
  level 6 with repeats gives 32 bit/s and level 1 gives 13 bit/s. With
  incremental redundancy, the low levels are useful only where the preamble
  and the ACK still work.
- Level 3 is almost never the best level. It can go.
- On the fading channels below -7 dB, most cycles fail because the ACK or
  the preamble is lost, not the data.
- The first run showed wrong bytes at -16 dB. That was a count error at the
  end of a run (the last ACK was lost), not wrong data.

### Connect, turn and disconnect

Module `decarq_link::station`, command `decarq session`.

**Control burst.** The long preamble, then two tiny frames at spread
factor 12 (4.3 s). The frames hold the two callsigns in clear: "to", then
"from". A callsign has 9 characters or fewer from A to Z, 0 to 9 and "/";
38^9 is less than 2^48, so it fits in the 6 bytes of a tiny frame. The
number of the scrambling sequence gives the kind (connect, accept,
disconnect) and a level.

**Connect.** The calling station sends a connect burst, 8 times at most.
The other station answers with an accept burst. The accept burst carries
the level that the answering station wants for the first data, from the
SNR of the connect preamble.

**Turn.** One station holds the turn and sends data; the other answers
each burst with an ACK. The holder gives the turn away with a turn burst:
a preamble and a pilot, as the ACK, 2.0 s or 0.64 s. Its sequence number
carries the level that the holder wants for the data of the other station.

- The holder gives the turn when its queue is empty.
- The ACK has a new bit: "this station has data". The holder then gives
  the turn after 8 confirmed bursts.
- Two stations with no data pass the turn to and fro, with a 2 s wait.
  That is the keep-alive of the link.
- Each direction has its own level, sequence numbers and SNR figure.

**Who sends after a lost burst.** Only the holder, or the station that
offered the turn, sends with nothing heard. After a turn burst the station
waits 7 s (the longest data burst is 6.4 s). The new holder waits longer
than that after its first burst. Thus the two stations do not send at the
same time. The simulation counts such collisions; no run had one.

**Bursts that are not full.** The burst header has a size class of 2
bits. Class 0 is a full burst with no count. In the classes 1 to 3 the
first two bytes are the byte count. On an OFDM level such a burst has one
frame (class 1), half of the frames (class 2) or all frames (class 3); the
sender uses the smallest class that holds its data. A DSSS burst always
has all frames, because the receiver finds its sequence number in a fixed
count of chips.

Measured, mean session time of 4 runs, before and after the size classes
(no wrong byte in any run):

| Channel, SNR | Messages | Before | After |
|---|---|---|---|
| AWGN, 25 dB | six of 40 bytes, in turns | 125 s | 59 s |
| Moderate, 12 dB | six of 40 bytes, in turns | 93 s | 60 s |
| Disturbed, 20 dB | 700, 1500 and 100 bytes | 75 s | 55 s |
| Quiet, 15 dB | 300, 300 and 60 bytes | 64 s | 41 s |
| AWGN, 10 dB | 2000, 4000, 300 and 300 bytes | 70 s | 49 s |

A 40 byte message at 25 dB now takes about 8.5 s for one turn: the burst,
the ACK, the turn burst and the switch times. The connect and the
disconnect take 18 s of each session.

**Disconnect.** A station with the turn and an empty queue sends a
disconnect burst, 3 times at most. The other station answers with a
disconnect burst. The callsigns are thus on the air at each end of a link.

Measured, connect exchange (`decarq session --script none --runs 20`,
connected links of 20, and the mean number of connect bursts):

| SNR in 2400 Hz | AWGN | Quiet | Moderate | Disturbed |
|---|---|---|---|---|
| -16 dB | 18, 5.0 | 5, 7.6 | 0 | 0 |
| -14 dB | 20, 1.1 | 13, 6.0 | 4, 6.9 | 3, 7.8 |
| -12 dB | 20, 1.0 | 19, 3.4 | 20, 2.8 | 17, 4.0 |
| -9 dB | 20, 1.0 | 20, 1.8 | 20, 1.3 | 20, 1.5 |
| -6 dB | 20, 1.0 | 20, 1.1 | 20, 1.1 | 20, 1.3 |

- A connect with no repeat takes 8.7 s.
- The -15 dB target holds on AWGN only. On the fading channels the
  connect is sure from -12 dB. The station does not add the soft bits of
  repeated connect bursts yet.

Measured, sessions before the size classes (connect, messages,
disconnect; no wrong byte and no collision in any run). The DSSS rows did
not change:

| Channel, SNR | Messages | Session time |
|---|---|---|
| AWGN, 10 dB | 2000 and 300 bytes one way, 4000 and 300 the other way, in turns | 70 s |
| AWGN, 3 dB | 12 000 bytes each way at the same time | 238 s |
| AWGN, -12 dB | 300, 300 and 60 bytes in turns | 381 s (mean of 4) |
| Moderate, -6 dB | the same | 135 s (mean of 4) |
| Disturbed, 0 dB | the same | 70 s (mean of 4) |
| Quiet, 15 dB | the same | 64 s (mean of 4) |

**The first burst after a connect or a turn.** Measured in sessions of
eight messages (`decarq session`, 6 seeds for each point): how many
first bursts and how many later bursts needed a repeat.

- On AWGN at 22 dB, 50 % of all bursts failed. The cause was not the
  level. The zero bytes that fill a burst gave all-zero code words; that
  OFDM signal has a high crest factor, and the clip destroyed it. The
  sender now adds a fixed random bit to each code bit. After that, no
  burst failed on AWGN at 6, 14 and 22 dB.
- A station that waited for a short preamble took a disconnect burst for
  data and answered with an ACK. The short preamble is the end of the
  long one. The station now looks for the code before the preamble that
  it found (`probe::longer`).
- On the fading channels 30 to 40 % of the bursts need a repeat, first
  bursts and later bursts alike. A larger start margin does not help:

| Start margin | First bursts that failed | Mean session time, 6 fading cases |
|---|---|---|
| 1 dB (in use) | 35 % | 144 s |
| 3 dB | 21 % | 170 s |
| 5 dB | 19 % | 235 s |
| 7 dB | 14 % | 256 s |

  A repeat is not lost time: the receiver adds its soft bits. A high
  level with a repeat is faster than a low level with none. So the level
  choice stays as it is.

Open for the station:

- The DSSS levels have no short burst.
- The callsign each 10 minutes on a long link.
- The measurement of the TX/RX switch time at connect.
- Soft bits of repeated connect bursts added together.
- The receiver gets each burst with known limits from the simulation.

### Open

- Fades at low SNR: a poll burst after a lost ACK, or a slower ladder step,
  can be cheaper than a data repeat. Not tried.
- More frames in a burst at the top level, so the fixed parts cost less.
- The link simulation has no frequency offset and no clock offset.
- A repeat of only the frames that failed.
- The two directions fade independently in the model. A real path is the
  same in the two directions.
- The receiver gets each burst with its limits known. A real receiver must
  search in a time window.

## 7. Broadcast

One sender, many receivers, no ACK. The sender cuts the file into blocks and
adds erasure-code blocks without limit. A receiver needs any sufficient set.
The first candidate is the Cauchy Reed-Solomon code of `decdsss-link`.

## 8. Authentication

A station signs a challenge from the other side with an Ed25519 key. The
data stays in clear. The signature is 512 bits. At 43 bit/s that is 12 s
(derived). Thus the stations exchange signatures after the link is up, at
the data level, and not in the connect burst.

## 9. Station functions

- **Beacon and CQ:** one robust frame with callsign and locator.
- **Digipeater:** off by default. The operator sets a callsign list.
- **Unattended gateway:** automatic answer, with a callsign list.
- **Mail gateway:** the modem connects an accepted link to a TCP host and
  port that the operator sets. The mail program is not a part of the modem.
- **Busy detector:** the modem does not start a call on a busy channel.

Tests never key a transmitter. They use a fake rig and a null sink.

## 10. Crates

| Crate | Contents |
|---|---|
| `decarq-core` | Profiles, levels, frame formats, bit tools |
| `decarq-chan` | Watterson channel, from QSB, and the ITU-R presets |
| `decarq-fec` | The code candidates, CRC, interleaver |
| `decarq-phy` | Probe, DSSS, MFSK, the fast candidates |
| `decarq-link` | ARQ, incremental redundancy, rate control, broadcast, authentication |
| `decarq-host` | TCP API and KISS |
| `decarq-cli` | Headless modem and the measurement commands |
| `decarq-gui` | The window: `decarq-gui` (the station) and `decarq-gui-test` (the test window). Mockups come first. |

## 11. Milestones

| Step | Contents | State |
|---|---|---|
| M1.1 | Repo, this document, channel model | Done |
| M1.2 | Probe and sounding, DSSS levels | Done, without FEC |
| M1.3 | FEC candidates, the comparison, frame types | Done: polar, searched LDPC, four frame types. Open: turbo reference. |
| M1.4 | The three fast candidates and the comparison | Done: clipped OFDM selected, four OFDM levels in the ladder and the ARQ. |
| M1.5 | MFSK levels | Modem measured, and in the link as levels 16 to 18. Open: a connect burst for flutter paths. |
| M1.6 | ARQ with incremental redundancy and rate control | Done on 15 levels, with connect, turn and disconnect. See the open lists in section 6. |
| M1.7 | Loopback curves on all pass channels. Comparison with VARA. | Open |
| M2 | Broadcast, sound cards, PTT, TCP API, KISS | Open |
| M3 | GUI | Window done on the simulated link and on a sound card with PTT (`decarq-gui`). Not yet tested on a radio |
| M4 | Authentication, gateway, digipeater, compression | Open |
| M5 | One-way on-air tests through KiwiSDRs | Open |

## 12. Open items

- The ITU-R F.1487 preset figures in QSB are from memory. Check them against
  the Recommendation before a figure goes into a public claim.
- The compression method for a stream is not yet selected.
- The repo is private at this time. Arclamp decides when it becomes public.
- The channel model has no sound-card clock offset. The DSSS receiver has no
  chip-time loop. A 100 ppm offset moves the chips by 0.3 chip in 1.5 s.

## The window (`decarq-gui` and `decarq-gui-test`)

Arclamp: "remove the test options in the real exe and have a testing gui just
for us". The window code is one library with two exes:

| Exe | For | Link | Test options |
|---|---|---|---|
| `decarq-gui` | Operators, the release | Sound card only | None |
| `decarq-gui-test` | Us, not for a release | Simulated link at the start; Setup can select the sound card | All |

The test options are:

- the channel model, SNR and clock controls
- the "Far sends 2 kB" button
- the mode choice in Setup
- the flags `--channel`, `--snr`, `--speed` and `--auto`

The station window ignores the test flags. The two exes use the same settings
file.

The test window runs two stations through the channel model.

- Top left: the link figures, the FEC figures of the last incoming data burst, the sounding figures and the path profile.
- Top right: the constellation of the last incoming data burst.
- Middle: meters for audio level, margin, AFC and S/N, and lamps for the burst on the air.
- Bottom: the waterfall (0 to 3000 Hz), the terminal and the burst log.

The margin is the smoothed SNR minus the SNR at which the rate control selects the level of the incoming data.
"Bits corrected" is the share of wrong code bits before the decoder, in the frames that decoded.

The Monitor box plays what the local station hears on the default speakers, with a volume slider.
The sound has gaps when the clock is not 1x.

For a run with nobody at the keyboard:

    decarq-gui-test --auto --channel mm --snr 22 --speed 2

Add `--monitor --volume 0.3` to start with the monitor on.

## The real station (sound card and PTT)

**Setup** in the window selects the callsign, the two audio devices, the drive, the PTT method and the TX delay.
In the test window, Setup also selects the mode (simulated link or sound card).
The settings are in `%APPDATA%\DecARQ\settings.txt`.

- **Audio in:** the first channel of the input device, to 48 kHz, then to 12 kHz complex baseband with the centre at 1500 Hz.
- **Audio out:** 12 kHz baseband to 48 kHz audio at 1500 Hz.
- **PTT:** none (VOX), Hamlib `rigctld` (`T 1` and `T 0` over TCP), or the RTS or DTR line of a serial port. The PTT goes off when the station stops.
- **Half duplex:** the station does not listen while it sends. It releases the PTT when the sound card has played the burst.

Reception is from a continuous stream (`crates/decarq-link/src/stream.rs`).
A `Listener` keeps the last seconds of samples. Each 0.2 s the station looks at them again, until it can read a burst.
A data burst that is not all there changes nothing in the receiver.

Measured in simulation (`decarq stream`), 3 seeds each on AWGN at 20, 3 and -8 dB, quiet at 14 dB, moderate at 8 and -4 dB, disturbed at 18 dB:
all 21 sessions connect, deliver the right bytes and close. The listener uses 0.10 to 0.20 of a processor core.

Measured through two VB-Audio cables with two instances of the window and no PTT:
connect, a 3050 byte data burst at level 15, ACK and turns, with no repeat.

For a run with nobody at the keyboard (the test window: `--auto` is a test flag):

    decarq-gui-test --real --call AB1CDE --to XY9ZZZ --in "CABLE-B Output (VB-Audio Virtual Cable B)" --out "CABLE-A Input (VB-Audio Virtual Cable A)" --ptt none --auto

Set `DECARQ_LOG=file` to get the burst log in a file.

Open for the real station:

- No test on a radio. No test of the serial PTT on a port. The rigctld PTT has a test with a fake server only.
- No busy-channel detector.
- No correction for a sample clock difference between the two sound cards.
- A noise-only input was not tested for false preambles over a long time.

## The band filter of the OFDM signal

An OFDM symbol with a guard has hard edges. Its spectrum falls slowly outside the carriers.
The clip-and-filter step works on each symbol in the frequency domain, so it does not correct the edges between symbols.

`band_filter` in `crates/decarq-phy/src/fast.rs` is a Blackman low-pass after the modulator: flat to 1260 Hz, stop band from 1500 Hz, delay taken out.

Measured on 64QAM with the 4 dB clip:

| | Power outside +-1500 Hz | Crest factor |
|---|---|---|
| Before | -24.6 dB | 5.5 dB |
| With the filter | -112.4 dB | 5.8 dB |

Measured link throughput on AWGN with the filter is the same as before: 3411, 5421, 7135 and 7644 bit/s at 14, 20, 26 and 32 dB.

## Display timing and symbols

- **60 Hz:** the waterfall has 60 rows a second. Each row is the spectrum of the last 1024 samples (85 ms), and a new row starts each 200 samples.
- The engine gives rows in groups. A pacer in the window lets them out evenly, and the window draws a frame for each refresh of the display.
- The real engine looks at the sound card each 5 ms. The clock of the simulated link follows absolute time.
- **Symbols of each burst:** the constellation shows the newest burst. A data burst shows its equalised data symbols. Each other burst (connect, accept, ACK, turn, disconnect) shows the equalised chips of its preamble (BPSK, strongest path only), and a control frame adds its despread symbols.

Measured on a film of the window at 60 frames a second (simulated link, clock 1x, display at 240 Hz):
the waterfall moves 1 pixel in 175 of 179 frames, and 60.04 rows a second go to the screen.

## Applications

The modem has a TCP interface for applications, and `decarq-chat` is the first one: a chat window with file transfer (`decarq-chat-cli` for a console).
See [HOST-API.md](HOST-API.md). The KISS port is not done.

Mail between stations through a mailbox station is built (`decarq-mailbox`, `decarq-mail-cli`). The plan for real email addresses is in [MAIL.md](MAIL.md).

### Level limits, path graph and stream load

- **Level limits:** two lists at the bottom of the modem window, **Max rate out** and **Max rate in**. The sender uses no level above the first limit. The receiver asks for no level above the second limit. A limit applies from the next new data. The MFSK levels are not in the link, so they are not in the lists.
- **Paths:** the sounding panel shows the power against the delay as a line, 30 dB of range, with a mark on each path that the receiver uses.
- **Stream load:** the stream receiver examined its full buffer each 0.2 s. Near the end of a 6 s burst, one look took up to 170 ms (measured). The header gives the length of the burst, so the receiver now waits for the end. Measured on a 40 000 byte transfer at 30 dB on AWGN: the receive load fell from 14 % to 3 %, and the session time stayed at 67 s.
- **Decode time:** the frames of a burst now decode on one thread each. A failed burst of 5 frames stopped the receiver for about 1 s before (seen in the window). Measured after the change on the disturbed channel: 190 ms at most for a burst of 4 to 12 frames.
- **Margin of level 1:** the window showed a margin above 100 dB at level 1, because that level had a placeholder limit of -99 dB. The limit is now -14 dB: level 1 has less than 5 % repeats there (measured on AWGN, 600 s).

### The MFSK levels in the link

The ladder has 18 levels: 6 DSSS, 9 OFDM, then 3 MFSK (the flutter family).

| Level | Tones | Frame | Payload rate on the air |
|---|---|---|---|
| 16 | 32 | short | 61 bit/s |
| 17 | 16 | short | 85 bit/s |
| 18 | 16 | long | 182 bit/s |

- **Burst:** the long preamble, a pilot-only header of 512 chips, then the tones through the band filter.
- **Family choice:** the receiver makes it. It goes to MFSK when the smoothed Doppler spread of the long preambles is above 12 Hz. It also goes there after two coherent bursts in sequence that it cannot read, with a spread above 10 Hz. It goes back below 10 Hz. All three figures are draft.
- **Sender:** a change of family applies at once, not after four bursts.
- **Code numbers:** the level field has 5 bits in the data header, the ACK, the turn burst and the control burst.
- **Limits of the operator:** they name a coherent level. An MFSK level stays if its rate is not above the rate of the limit.
- **Display:** an MFSK burst shows two bands of bit decisions. The colour is from the mean distance of the points to their band.

Faults found on the 25 Hz flutter channel, and the corrections:

- The sounding finds the end of the preamble from the sign changes between code periods of 31.5 ms. The channel does not hold still that long, so the start of the burst was wrong by 1 to 8 periods on about half of the bursts (measured). For the MFSK header and for the ACK on an MFSK link, the receiver now tries the periods near the start, with 16 chips in each block.
- A start before the first sample gave no sounding. The sounding now keeps such a preamble.
- In stream mode, the receiver sent the ACK for a repeat of delivered data at once, while the burst was still on the air. It now waits for the end of the burst.

Measured, `decarq arq`, rate control, 400 s for each point, payload bit/s. "Before" is the coherent link alone.

| Channel | -4 dB | 2 dB | 8 dB | 14 dB |
|---|---|---|---|---|
| Auroral flutter (25 Hz), before | 13 | 33 | 69 | 54 |
| Auroral flutter (25 Hz) | 35 | 109 | 111 | 112 |
| High-latitude disturbed (7 ms, 30 Hz) | 29 | 84 | 113 | 113 |
| High-latitude moderate (10 Hz) | 63 | 281 | 574 | 676 |
| Mid-latitude moderate | 113 | 372 | 1118 | 1953 |
| AWGN | 270 | 663 | 1696 | 3472 |

No run gave a wrong byte. The last three channels stay at the coherent levels, with the rates as before.

Open:

- **The connect burst is coherent.** On the flutter channel 1 call of 3 connected (8 tries each, 12 dB). A connect burst that works by tone power is necessary.
- **Stream mode on flutter channels.** A session at 8 dB completed in 335 s with 7 collisions. On the 7 ms, 30 Hz channel it did not complete.
- The top MFSK level gives 112 bit/s in the link. A level with a higher code rate or two frames is possible above about 0 dB.
- The preamble needs a mark that a fast channel does not destroy. The search of the near periods is a repair, not a design.

### OFDM guard options

Plain OFDM has three guard options. The guard is 3/16 of the useful symbol in each.

| Option | Guard | Symbol | Spacing | Carriers |
|---|---|---|---|---|
| Short | 2 ms | 10.7 ms | 93.8 Hz | 25 |
| Medium | 4 ms | 21.3 ms | 46.9 Hz | 51 |
| Long | 8 ms | 42.7 ms | 23.4 Hz | 101 |

- **Header:** 2 bits of the code number of an OFDM burst give the option.
- **Choice:** the sender makes it, from the soundings of the bursts of the other station. The path is the same in the two directions.
- **Long:** the delay span is above 3.0 ms (back below 2.5 ms).
- **Short:** the Doppler reading is above 2.2 Hz (back below 1.7 Hz), the delay span is below 1.0 ms, and the SNR reading is above 15 dB.
- All limits are draft. They come from the table below and from the readings of the sounding.
- Power outside +-1500 Hz: -109, -112 and -115 dB (measured, short to long).

Measured, `decarq arq --guard`, rate control, 300 s for each point, payload bit/s at 8 / 14 / 20 / 26 dB. "Auto" is the choice of the sender.

| Channel | Short | Medium | Long | Auto |
|---|---|---|---|---|
| NVIS (7 ms, 1 Hz) | 214 / 268 / 189 / 202 | 510 / 468 / 460 / 472 | 961 / 1661 / 2259 / 3439 | 961 / 1609 / 2180 / 3439 |
| Two paths, 0.5 ms, 5 Hz (not ITU) | 891 / 2009 / 3127 / 3572 | 1125 / 2249 / 2503 / 2824 | 526 / 1001 / 922 / 912 | 1125 / 2100 / 3009 / 3572 |
| Mid-latitude quiet | 1087 / 1959 / 3114 / 4646 | 1079 / 2128 / 3353 / 5256 | 1210 / 2299 / 3696 / 6136 | as medium |
| Mid-latitude moderate | 1010 / 1779 / 3191 / 4570 | 1087 / 1985 / 3391 / 4686 | 1235 / 2193 / 3352 / 4849 | as medium |
| Mid-latitude disturbed | 897 / 1267 / 1577 / 1496 | 1052 / 1419 / 2838 / 5278 | 1192 / 1728 / 2631 / 3552 | as medium |
| Low-latitude moderate (2 ms, 1.5 Hz) | 840 / 1240 / 1409 / 1710 | 1043 / 1834 / 2998 / 5137 | 1012 / 2033 / 2911 / 3298 | as medium |
| High-latitude moderate (3 ms, 10 Hz) | 484 / 439 / 412 / 396 | 560 / 709 / 771 / 831 | 485 / 532 / 499 / 543 | as medium |
| AWGN | 1604 / 3397 / 5340 / 6542 | 1700 / 3453 / 5408 / 6917 | 1821 / 3429 / 5092 / 6485 | as medium |

No run gave a wrong byte.

Open:

- The long guard gives 10 to 17 % more on the quiet channel, and more at 8 and 14 dB on three others. The sender does not use that: the Doppler reading is not exact enough below 1 Hz.
- Low-latitude disturbed (6 ms, 10 Hz): 120 to 340 bit/s with each option. The delay needs the long symbol and the fade rate needs the short one.
- The Doppler reading is low: a median of 3.0 Hz for a 5 Hz spread.

### Connect and failed tries on flutter channels

Arclamp's rule: no answer that the station can read after three tries, then MFSK.

- **Control bursts:** connect tries 1 to 3 have the coherent body. The next tries have an MFSK body: the long preamble, a pilot header with the kind and the level, then the two callsign frames as 32-tone MFSK.
- A station always listens for the two forms. A link that started with the MFSK form, or that is at an MFSK level, sends its accept and disconnect bursts in that form.
- **Data:** after three bursts with no ACK, a sender at level 4 or above goes to the lowest MFSK level. Below level 4 it goes one level down, because those levels work at a lower SNR than MFSK does. The lowest MFSK level goes to level 1.
- **Receiver:** an MFSK burst or an MFSK connect makes it ask for MFSK levels for the next four data bursts at least. After that the Doppler reading decides again.
- **Fault found:** on the 7 ms, 30 Hz channel a station took MFSK data for a turn burst. The search of the near periods looked at tones, which are not noise, so the false-alarm limit did not hold. The best sequence number must now also be 1.5 times above the second one (draft).

Measured, sessions with two messages of 300 bytes, 6 calls for each line:

| Channel, SNR | Before | Now |
|---|---|---|
| Auroral flutter (25 Hz), 12 dB | 1 of 3 connected | 6 of 6 complete, 72 s |
| Auroral flutter (25 Hz), 4 dB | not measured | 6 of 6 complete, 75 s |
| High-latitude disturbed (7 ms, 30 Hz), 12 dB | not measured | 6 of 6 complete, 76 s |
| High-latitude disturbed (7 ms, 30 Hz), 4 dB | not measured | 6 of 6 complete, 82 s |
| Low-latitude disturbed (6 ms, 10 Hz), 12 dB | not measured | 6 of 6 complete, 68 s |

No wrong byte, and one collision in all (low-latitude disturbed).

Stream mode at 8 dB (1500 and 800 bytes): flutter 191 s, high-latitude disturbed 203 s, no overlap. Before: 335 s with 7 overlaps, and not complete.

The rate control figures of AWGN and the mid-latitude channels from -10 to 20 dB did not change.

Open:

- An MFSK preamble (a tone pattern that the receiver finds by power). The preamble of today is found on these channels, but its timing needs the period search.
- The top MFSK level gives 112 bit/s.
- On the flutter channel the first connect burst often works, and the first three tries cost 27 s when it does not.

### The MFSK preamble (tone pattern)

The flutter bursts (MFSK data and the MFSK control burst) start with a tone
pattern, not with the DSSS preamble. The receiver finds it by tone power only.
The ACK and the turn burst keep the DSSS preamble.

- **Pattern:** 48 symbols of one tone each, from 16 tones 150 Hz apart. A symbol is a 5.3 ms guard and a 6.7 ms tone period. The pattern takes 0.576 s. The DSSS preamble took 1.0 s.
- **Search:** steps of 1.3 ms in time and of 23 Hz in frequency, to +-117 Hz. The pattern is found when its tone is the strongest of the 16 in 18 or more of the 48 symbols. In noise that has a probability of 1.6e-9 for each position (derived, binomial tail).
- **Header word:** 12 bits in 32 tones (0.384 s). The word is a Reed-Solomon code word over GF(16) of 3 symbols in 16, sent two times with a different symbol order. The receiver adds the tone powers of each of the 4096 words. The word is accepted with 9 or more of its 32 tones the strongest (not derived, a first value).
- **Word of a data burst:** level, size class, ACK class, sequence number and repeat number. **Word of a control burst:** kind and level.
- **Doppler:** the receiver reads the Doppler spread from the power of the strongest tone, symbol to symbol, with the lags 1 and 2. With that figure it goes back to the coherent levels.

Measured (`cargo test -p decarq-phy hop`, 10 bursts for each point, offset 37 Hz):

| Channel | SNR in 2400 Hz | Pattern and word found |
|---|---|---|
| AWGN | -8 dB | 10 of 10 |
| Auroral flutter (25 Hz) | -6 dB | 10 of 10 |
| High-latitude disturbed (7 ms, 30 Hz) | -4 dB | 10 of 10 |

Doppler reading from the tones (8 bursts): 0 Hz on AWGN at -4, 2 and 12 dB;
18 to 28 Hz on the 25 Hz channel (one of 8 reads 45 Hz); 26 Hz or more on
the 30 Hz channel. The first form of the estimator read 40 Hz on a steady path
at -4 dB; a test now covers that.

Power outside +-1500 Hz: -113.9 dB. Crest factor: 1.4 dB (measured).

Link throughput, payload bit/s, 400 s for each point, before and after (no
wrong byte in any run):

| Channel | -4 dB | 2 dB | 8 dB | 14 dB | 20 dB |
|---|---|---|---|---|---|
| Auroral flutter (25 Hz) | 35 to 39 | 101 to 105 | 111 to 115 | 112 to 119 | 112 to 117 |
| High-latitude disturbed (7 ms, 30 Hz) | 28 to 16 | 84 to 88 | 113 to 117 | 113 to 111 | 109 to 112 |
| Low-latitude disturbed (6 ms, 10 Hz) | 59 to 73 | 218 to 248 | 314 to 314 | 231 to 231 | 245 to 245 |
| High-latitude moderate (3 ms, 10 Hz) | 61 to 66 | 225 to 305 | 455 to 589 | 676 to 676 | 769 to 769 |

AWGN, mid-latitude quiet, moderate and disturbed, `nvis` and `fast` have the
same figures as before. The 16 bit/s point is one run; the spread between
runs is not measured.

Sessions (6 runs, 300 bytes each way): all complete at 4 and 12 dB on the
three channels, 70 to 78 s on the two flutter channels (before: 72 to 82 s).
Stream mode at 8 dB: flutter 180 s, high-latitude disturbed 196 s, no overlap
(before: 191 s and 203 s).

Open:

- The gain is small. The body of the burst, not the preamble, sets the rate of the MFSK levels.
- The window shows no path profile for a burst with the tone pattern.
- The limit of 9 tones for the header word is a first value.
- A long noise-only input was tested for 10 s only.

### The order of the connect tries

Odd connect tries have the coherent form. Even tries have the tone pattern
and the MFSK body (Arclamp: "MFSK connect first"). Before, tries 1 to 3 were
coherent and tries 4 to 8 were MFSK. A flutter path now connects at try 2.
The coherent form keeps tries 1, 3, 5 and 7 for the lowest SNR on a steady
path.

Measured, the same seeds before and after (8 calls on the flutter channels,
12 calls on the others; connected calls, mean connect time):

| Channel, SNR | Tries 1 to 3 coherent | Odd tries coherent |
|---|---|---|
| Auroral flutter (25 Hz), 12 dB | 8, 16.7 s | 8, 11.5 s |
| Auroral flutter (25 Hz), 0 dB | 8, 19.7 s | 8, 11.5 s |
| High-latitude disturbed, 12 dB | 8, 15.4 s | 8, 11.5 s |
| High-latitude disturbed, 0 dB | 8, 15.4 s | 8, 11.5 s |
| AWGN, -16 dB | 2 of 12 | 6 of 12 |
| AWGN, -14 dB | 12, 9.5 s | 12, 10.2 s |
| Mid-latitude quiet, -14 dB | 2 of 12 | 4 of 12 |
| Mid-latitude quiet, -12 dB | 7 of 12 | 8 of 12 |
| Mid-latitude moderate, -14 dB | 0 of 12 | 3 of 12 |
| Mid-latitude moderate, -12 dB | 7 of 12 | 8 of 12 |
| Mid-latitude disturbed, -14 dB | 0 of 12 | 2 of 12 |
| Mid-latitude disturbed, -12 dB | 5 of 12 | 10 of 12 |

The MFSK form also connects some fading paths at -12 to -16 dB, where the
coherent form fails. No wrong byte and no collision in these runs. A call
that connects at try 1 is the same as before.

### Fast MFSK levels for a strong flutter path

Arclamp: "fast MFSK modes for high SNR flutter". The tone interval stays at
150 Hz, so the Doppler spread does the same harm. A fast level sends one tone
in each of 2 or 4 groups at the same time. Tone k is in group k mod groups, so
each group has tones over all of the band. Each tone has 1/groups of the power.

| Level | Tones | Code | Frames | Rate on air, bit/s | Selected from |
|---|---|---|---|---|---|
| 19 | 16, 2 groups | LDPC long, 1/2 | 1 | 272 | 0 dB |
| 20 | 16, 4 groups | LDPC long, 1/2 | 2 | 363 | 2 dB |
| 21 | 16, 4 groups | LDPC long, 2/3 | 2 | 484 | 4 dB |
| 22 | 16, 4 groups | LDPC long, 4/5 | 3 | 581 | 8 dB |

SNR for 10 % frame errors (`decarq mfsk`, 100 frames for each point):

| Candidate | AWGN | Flutter (25 Hz) | High-lat. moderate | High-lat. disturbed (7 ms) |
|---|---|---|---|---|
| 16 tones, 1/2 (level 18) | -4.2 | -1.1 | -1.7 | 2.6 |
| 16, 2 groups, 1/2 | -2.2 | 1.6 | 1.5 | fails |
| 16, 4 groups, 1/2 | -0.2 | 3.8 | 3.7 | fails |
| 16, 4 groups, 2/3 | 1.8 | 5.9 | 5.8 | fails |
| 16, 4 groups, 4/5 | not measured | 9.6 | 9.1 | fails |
| Same, 8 ms guard: 1 group / 4 groups 1/2 / 4 groups 2/3 | | -1.1 / 3.7 / 5.9 | -1.2 / 3.7 / 5.8 | -1.0 / 3.8 / 6.0 |

- **Guard:** with a 4 ms guard, each level with tone groups fails on the 7 ms channel. The 8 ms guard costs 27 % of the rate and no dB. The sender uses it when it selects the long OFDM guard (delay span above 3 ms). Bit 10 of the header word tells the receiver.
- **Header word:** the level now has 3 bits (8 MFSK levels).
- **Doppler reading:** with the 8 ms guard and tone groups, the 30 Hz channel read as a steady path, and the receiver went back to the coherent levels. The reading now subtracts the variance that the noise gives, and a path that changes too fast to measure reads 45 Hz (a lower limit).
- **Longest burst:** an MFSK level with the 8 ms guard takes 8.5 s. The limit is now 9 s; before, a station gave up on such a burst and sent its ACK into it.

Link throughput with rate control, payload bit/s, 400 s for each point, no
wrong byte:

| Channel | 4 dB | 8 dB | 12 dB | 16 dB | 20 dB |
|---|---|---|---|---|---|
| Auroral flutter (25 Hz), before | 105 (2 dB) | 115 | 119 (14 dB) | | 117 |
| Auroral flutter (25 Hz) | 202 | 255 | 338 | 355 | 349 |
| High-latitude disturbed (7 ms, 30 Hz), before | 88 (2 dB) | 117 | 111 (14 dB) | | 112 |
| High-latitude disturbed (7 ms, 30 Hz) | 104 | 175 | 205 | 215 | 218 |

AWGN, the three mid-latitude channels, `nvis` and `fast` have the same
figures as before. Sessions of 3000 bytes each way at 12 dB (6 runs, the same
seeds): flutter 424 s before, 195 s now; high-latitude disturbed 430 s before,
283 s now. Stream mode at 8 and 12 dB on the two channels: complete, no
overlap.

Open:

- The low-latitude disturbed channel (6 ms, 10 Hz) stays at the coherent levels (250 to 314 bit/s above 8 dB). The 4-group levels with the 8 ms guard measure 352 bit/s on air at 6 dB there, but the receiver changes family at 12 Hz only.
- Level 22 gives 387 bit/s in the link on the flutter channel at 12 dB, but the rate control holds it only part of the time.
- I did not listen to the tone groups. The crest factor of 4 tones is up to 6 dB.

### Received mode under the constellation

Arclamp picked mockup 2 of five: the mode of the last data burst in, as a large
name with the code rate, then tags. Row 1: level, interval (tone or carrier
interval, or the chip rate and spread factor for DSSS) and guard. Row 2:
frames in a burst and the rate on air. The window is 74 pixels taller.

### Short-symbol OFDM on a flutter path (measurement only)

Arclamp asked: "is there something better than MFSK for flutter". `decarq ffofdm`
measures two OFDM receivers with short symbols, QPSK and one long LDPC frame,
with the burst timing given. Levels 23 and 24 use the QPSK+pil receiver (next
section).

- **DQPSK-f:** each carrier carries the phase step from the carrier below it. The receiver needs no channel estimate.
- **QPSK+pil:** a pilot on each third carrier, moved by one carrier each symbol. Linear interpolation in frequency, then a 3-symbol smoothing in time.

SNR for 10 % frame errors, 100 frames for each point. The rate is over the
data part, as in `decarq mfsk`. Crest factor: the 99.9 % point of the power
over the mean, after the band filter. "Peak" is the SNR plus the crest factor.

| Candidate | Rate, bit/s | Crest, dB | AWGN, dB | Flutter (25 Hz), dB | Flutter peak, dB |
|---|---|---|---|---|---|
| MFSK 16x4, 1/2 (level 20) | 363 | 6.0 | -0.2 | 3.8 | 9.8 |
| MFSK 16x4, 4/5 (level 22) | 581 | 6.0 | not measured | 9.6 | 15.6 |
| QPSK+pil, 64 points (5.3 + 1.3 ms, 188 Hz), 1/2 | 1250 | 8.7 | 3.5 | 5.9 | 14.6 |
| QPSK+pil, 64 points, 2/3 | 1672 | 8.6 | 5.0 | 9.7 | 18.3 |
| QPSK+pil, 128 points (10.7 + 2.0 ms, 94 Hz), 1/2 | 1263 | 9.5 | 3.3 | 7.9 | 17.4 |
| DQPSK-f, 64 points, 1/2 | 1730 | 8.1 | 5.8 | 9.3 | 17.4 |
| DQPSK-f, 64 points, 2/3 | 2325 | 8.1 | 7.5 | 12.2 | 20.3 |
| DQPSK-f, 128 points, 1/2 | 1821 | 8.3 | 5.8 | 10.7 | 19.0 |

On the ITU high-latitude moderate (3 ms), high-latitude disturbed (7 ms) and
low-latitude disturbed (6 ms) channels, each candidate fails at all SNR up to
30 dB. The guard is too short for the delay span, and the channel changes too
much from one carrier to the next.

Result:

- On a flutter path with a short delay span, the 64-point QPSK+pil OFDM gives 3.4 times the rate of MFSK 16x4 1/2, for 4.8 dB more peak power. At the same peak power as level 22 (15.6 dB), it gives about 2.2 times the rate.
- On a path with a delay span of 3 ms or more, MFSK stays the only family that works at 10 to 30 Hz.
- To use it in the link: send the tone pattern and header word first, and select it when the Doppler is above 12 Hz and the delay span is below about 1 ms. The receiver must find the symbol timing itself; this measurement gives it.

### Short-symbol OFDM levels (23 and 24)

Arclamp: "Yes, add levels". `decarq_phy::sofdm`: the 64-point QPSK+pil modem of
the measurement above, with a timing search. The window and `decarq levels` call
the mode "OFDM-S QPSK" (Arclamp: "call it OFDM-S QPSK"); the code calls it
`Sofdm`.

| Level | Code | Frames | Rate on air, bit/s | Selected from |
|---|---|---|---|---|
| 23 | LDPC long, 1/2 | 3 | 1257 | 4.5 dB |
| 24 | LDPC long, 2/3 | 4 | 1677 | 8.5 dB |

- **Burst:** the tone pattern and header word, then the OFDM symbols, through the band filter. Out-of-band power: -103.6 dB (-16.9 dB without the filter). Crest factor 8.7 dB (99.9 % point).
- **Header word:** level code 7 is short-symbol OFDM. It has no long guard, so bit 10 tells which of the two levels.
- **Timing:** the tone pattern gives the body start to about 8 samples. The receiver tries -16 to +16 samples in steps of 2 and keeps the timing with the smallest error of the data cells.
- **Doppler reading:** from the correlation of each pilot with itself three symbols later (20 ms), corrected for the noise. It keeps the receiver in the flutter family.
- **Selection:** the receiver asks for a level by SNR, as for MFSK. The sender uses levels 23 and 24 only when its delay span is at most 1 ms and its guard is not long. Else it sends the MFSK level with the same SNR figure or less (level 21 or 22).

Link throughput with rate control, payload bit/s, 400 s for each point, no
wrong byte on all ten channels:

| Channel | 4 dB | 8 dB | 12 dB | 16 dB | 20 dB |
|---|---|---|---|---|---|
| Auroral flutter (25 Hz), MFSK only | 202 | 255 | 338 | 355 | 349 |
| Auroral flutter (25 Hz), now | 202 | 530 | 702 | 752 | 731 |
| High-latitude disturbed (7 ms, 30 Hz) | 104 | 175 | 205 | 220 | 218 |

Fixed level on flutter at 12 dB: level 23 601 bit/s, level 24 802 bit/s
(level 22: 387). The other channels do not use levels 23 and 24, and their
figures are as before. Sessions of 3000 bytes each way on flutter at 12 dB (6
runs): 195 s before, 121 s now. Stream mode at 8 and 12 dB: complete, no
overlap.

Open:

- Nobody has listened to the new levels on a radio. A 30 s WAV of level 24 is in `out/demo` (not in git).
- The 1 ms delay-span limit is a draft figure. A two-path flutter channel with 0.5 to 1 ms between the paths is not measured.
- The receiver does not know the delay span. When the sender reads a short span but the path to the receiver is longer, the first bursts at level 23 fail before the rate control goes down.

### Live mode and constellation

Arclamp: "show the mode the modem is reciving after it heres the preamble and
also show the const diagram real time", and "build up all the symbols in the
frame". `Receiver::peek` reads the header of a data burst that is still coming
in and demodulates the part that is in. It changes no state. The simulated link
calls it each 0.25 s of audio while a burst of the far station plays; the
sound-card station calls it each 0.25 s while its listener holds a burst.

- The mode tags show the mode from the header, before the data is in.
- The title shows the symbols that are in and the part of the burst in per cent.
- The points are in the text colour while the burst comes in, then in the colour of the result (green: all frames decoded).
- The display now keeps all symbols of a burst: up to 8960 OFDM cells (level 15), each MFSK bit and each DSSS symbol. Before, it kept 3000 or 6000.
- The DSSS levels show their mode only when the receiver can identify the scrambling sequence, which needs part of the data.


### Monitor clicks at the high levels

Arclamp: "sometimes there is clicking sound on high modes", "its a rythmic clokc
every 500ms". The cause was the live look. It ran on the audio thread, each
0.25 s of a far burst. A look at the part that is in takes longer as the burst
goes on. The table gives the time of each stop of the audio thread (measured,
level 15, hm channel, 110 s run).

| Stop | Time |
|---|---|
| Live look, start of a burst | 45 ms |
| Live look, end of a burst | 125 to 140 ms |
| Decode at the end of a burst | 130 to 340 ms |

The monitor kept about 270 ms of audio on this computer, so this run had no
gap. With more load on the CPU, the speakers ran dry at each look. Each hard
stop and start of the sound was a click.

The changes:

- The live look runs on a thread of its own (`look.rs`). The audio thread gives the samples and continues. `Looker` holds the two values that the look needs, so the thread does not need the receiver.
- The monitor starts to play with 0.4 s of audio in reserve. This covers the decode at the end of a burst.
- If the monitor runs dry, the sound fades out in 5 ms and fades in again in 5 ms. A gap is then quiet and has no click.
- The simulated clock catches up after a stop of up to 1 s (before: 200 ms), so the reserve comes back.

After the change, a 110 s run had no stop of the audio thread during a far
burst, no gap in the monitor audio and no energy above 5 kHz (the signal ends
at about 2.9 kHz). The test `a_stall_in_the_audio_makes_no_click` feeds a tone
with stops of 20 to 300 ms. The largest step between two output samples stays
at the step of the tone itself.

## CAT control (FT-710 and IC-7300)

Arclamp: "can you add cat control for ft-710 and ic-7300". His answers: PTT plus
frequency and mode, on the USB cable with the default settings of each radio.
He picked layout 1 of five mockups: the radio in the top bar.

### What the station does

- PTT by CAT. The station keys the radio with a CAT command, not with VOX or a serial line.
- At the start it puts the radio in its data mode, if "Set data mode" is on. The radio then takes the audio from the USB sound card.
- Each second, while the station does not send, it reads the dial frequency. The top bar shows it.
- Type a frequency in the top bar, then push Set or Enter. The radio changes frequency at the next time the station does not send.
- The station opens the port with RTS and DTR down. A radio menu can make these lines key the radio.
- If the radio does not answer at the start, the station does not start, and the log gives the cause.

### Commands

| | FT-710 | IC-7300 |
|---|---|---|
| Port | Enhanced COM port of the USB cable | USB COM port |
| Default baud | 38400 | 115200 |
| Frame | ASCII, ends in `;` | CI-V `FE FE 94 E0 cmd data FD` |
| PTT on / off | `TX1;` / `TX0;` | `1C 00 01` / `1C 00 00` |
| Read frequency | `FA;` gives `FA` + 9 digits | `03` gives 5 BCD bytes, low byte first |
| Set frequency | `FA014105000;` | `05` + 5 BCD bytes |
| Data mode | `MD0C;` (DATA-U) | `06 01 01` (USB), then `1A 06 01 01` (data on) |
| Fault reply | `?;` | `FA` (NG) |

The IC-7300 code skips the echo of its own frames and the Transceive frames
that the radio sends by itself (destination not `E0`).

### Radio menus

- FT-710: set DATA MOD SOURCE (DATA mode) to USB.
- IC-7300: set DATA MOD to USB. The CI-V address must be 94h (the default).
- Set the CAT or CI-V baud rate in the radio to the value in Setup. The radio default is the Setup default.

### Checks

- `cat.rs` tests run both protocols against fake radios, also with the CI-V echo and a Transceive frame in the way.
- `decarq-gui-test` and `decarq-gui` take `DECARQ_FAKE_RADIO=1`: the CAT port is then a fake radio, for a check of the window with no radio. With it, the top bar showed "FT-710 7.047.500 Set DATA-U" and "IC-7300 7.047.500 Set USB DATA".
- A test with a real FT-710 or IC-7300 is not done. Radio tests are for the operator.

### Despread symbols in the DSSS diagram

Arclamp: "can you change the symbol diagram on DSS to despead symbols". The data
bursts of the DSSS levels already showed despread symbols after the path
combiner. The ACK, turn and control bursts did not: the diagram showed up to
3000 equalised chips of the preamble. Now it shows:

- one despread symbol for each period of the preamble (63 chips): 32 for the long preamble, 12 for the short one;
- the pilot of an ACK or a turn burst, despread in blocks of 64 chips: 32 for the long ACK, 8 for the fast one;
- the despread symbols of a control frame, complex (before: the soft bits on the real axis only).

The test `the_despread_ack_symbols_sit_at_plus_or_minus_one` gives the mean
distance of these symbols from +1 or -1 (measured): 0.001 at 40 dB, 0.30 at
-12 dB (awgn), 0.25 on the mm channel at 10 dB.

The low DSSS levels show a cloud of data symbols at a low SNR. This is
correct: SF 2 at -6 dB gives about -2 dB per symbol, and the rate 1/4 code
works below 0 dB per symbol.

### All levels in the rate lists

Arclamp: "can you add the other modes to the mode selection drop downs". The
"Max rate out" and "Max rate in" lists held levels 1 to 15 only. They now hold
all levels, the fastest first. A level in the list stands for its net rate:

- The coherent levels (DSSS, OFDM) go up to their highest level at or below that rate. Their rates go up with the level, so a coherent limit works as before.
- The flutter levels (MFSK, OFDM-S) do the same. This was already the rule for them.

Example: with the limit at level 19 (MFSK 16x2, 272 bit/s), the coherent
levels stop at the fastest one at or below 272 bit/s. `--max-out` and
`--max-in` take 1 to 24. The test `a_limit_is_a_rate_for_each_family` checks
the rule. In the test window on flutter at 12 dB, with the limits at 19 and 23,
the level out stayed at 19 and the level in went to 23.

### DSSS data: blocks of 64 chips

Arclamp picked this view: "add the 64-chip block view for DSSS data". After a
DSSS data burst, the diagram shows blocks, not single symbols:

1. The receiver encodes each frame that decoded again, as it does for the bit error count. This gives the sent sign of each soft bit.
2. Each despread symbol is multiplied by the conjugate of the sent symbol. The data is then removed, and the symbol sits near +1.
3. The mean of 64 / SF symbols gives one point: 60 chips for SF 12 and SF 6, 64 chips for SF 2.

The symbols of a frame that did not decode stay out. With no frame decoded,
the diagram shows the symbols one by one. The title says "N blocks of C
chips, data removed". While a burst comes in, the live view shows each symbol,
because the data is not known yet.

The test `the_dsss_blocks_sit_near_plus_one` runs each DSSS level 1 dB above
its SNR figure (awgn). The spread is the rms distance of the points from
their mean. Theory: 1 / sqrt(chip SNR x chips).

| Level | SF | Chips | Spread (measured) | Theory |
|---|---|---|---|---|
| 1 | 12 | 60 | 0.63 | 0.53 |
| 2 | 6 | 60 | 0.40 | 0.39 |
| 3 | 6 | 60 | 0.30 | 0.28 |
| 4 | 2 | 64 | 0.25 | 0.26 |
| 5 | 2 | 64 | 0.20 | 0.18 |
| 6 | 2 | 64 | 0.15 | 0.13 |

### Frame rate of the window

v0.1.5 ran at 26 frames a second (v0.1.4: about 220, measured with
`DECARQ_PACE`). The rate lists sorted all 24 levels by net rate in each frame,
and a net rate finds the burst length. The rates are now worked out one time:
235 frames a second. The rate bar also used the last level (24, 1677 bit/s)
as its full scale; it now uses the fastest level (15, 10594 bit/s).

### Rate lists: level order and the flutter family

Arclamp: with both limits at level 24 the link stayed on OFDM ("doesn't choose
OFDM S"). The lists, in rate order, were "all messed up", and he asked to
"sort them in level order". The changes:

- The lists are in level order: "OFDM and DSSS" with levels 1 to 15, then "OFDM-S and MFSK only (flutter)" with levels 16 to 24.
- A limit at level 16 to 24 now selects the flutter family. The receiver asks for flutter levels only. The sender changes a coherent level that the other station asks for into the fastest flutter level that works at the same SNR or lower.
- A limit at level 1 to 15 works as before: a rate limit for each family.
- In each family the level is the fastest one that is not above the asked level in SNR, and not above the limit in rate. The flutter levels do not go up in SNR with the level number (OFDM-S comes after MFSK).

Check: the test window on AWGN at 16 dB, with both limits at level 24, ran
at level 24 (OFDM-S QPSK) in both directions, with 4 of 4 frames right.

### The station window on a slow processor

Arclamp, on an 8th gen Core: the window ran at 60 frames a second for about
5 s, then stopped for longer and longer times. The processor was not at
100 %. The cause:

1. With no burst, the receiver looks at the last 1.6 s of audio each 0.2 s. A look at noise takes 24 ms on a Ryzen 7 9800X3D (measured): `hop::find` 10 ms and `acquire` 13 ms. That is 12 % of one core.
2. On an older processor, the looks can use all of one core. The other cores stay free, so the total is not 100 %.
3. When the receiver is slower than the sound card, the audio waits, and the next pass takes longer. The waterfall and the monitor were on the same thread, so they stopped too.

The fixes:

- The waterfall and the monitor have their own thread with their own copy of the input. A decode does not stop them.
- With no burst, the gap between two looks gets longer if a look takes long: at most 30 % of one core, with a gap from 0.2 s to 1 s. The buffer keeps 1.6 s plus the gap, so that no preamble is cut.
- If more than 5 s of audio waits, the receiver does not decode the old part. The log says "the receiver fell behind".

`DECARQ_SLOW=N` makes each look N times as long, for a test of a slow processor
on a fast one. Measured with band noise through VB cable A, 40 s for each run:

| Receiver | Code | Longest waterfall stops |
|---|---|---|
| 4x slower | before | 0.6, 0.9, 1.0, 2.1 s, getting longer |
| 8x slower | before | 0.5, 1.3, 3.9, 17 s, getting longer |
| 8x slower | gap only | 0.4 s at each look |
| 8x slower | gap and own thread | 58 ms (60 rows a second) |

Two stations on VB cables A and B, both 4x slower, sent 1500 bytes: all
1500 bytes went through, and the waterfall had no stop longer than 70 ms.

### Processor time of each frame

Arclamp, on the 8th gen Core with the receiver fix: "doesnt lock up but only
stays 60Hz for 5 secounds then is is choppy". A laptop processor often runs
fast for some seconds, then slower. The window must then fit each frame in
16.7 ms with time to spare.

`DECARQ_PACE` now also logs the processor time of parts of each frame. Test
window, AWGN 16 dB, the 20 s after the link starts, Ryzen 7 9800X3D:

| Part | Before (mean) | After (mean) |
|---|---|---|
| Symbol diagram | 1.70 ms | 0.00 ms |
| Waterfall | 0.76 ms (2.2 ms with a new row) | 0.00 ms |
| Whole frame (ui) | 4.51 ms | 0.36 ms |

The causes and the fixes:

- The mode box and the rate bar found the net rate of a level in each frame. One net rate takes about 1.4 ms, because it finds the burst length. All net rates are now found one time (`level_rate`).
- Each new waterfall row drew the full picture again, with a colour calculation for each pixel. The texture is now a ring: a new row writes one texture row, and the window draws the ring in two parts. The colours come from a table.
- The symbol diagram drew each point as a shape in each frame. The points now go into a picture, made again only when the points change.

Check of the ring: a film of the waterfall at 10 frames a second. Each frame
is the frame before, moved down by 5 to 7 rows, with no pixel difference.

### A slow station answers late

Arclamp: "looks like on slower machines the faster machine on the other end
doesnt wait long enough for the ack from the slow end". The sender waited
0.8 s above the length of the ACK. A slow station answered later, and the
sender sent again on top of the ACK. Both bursts were lost.

The rules now:

- The wait starts at 1.5 s. It then follows the time of the answers: the latest answer (with a slow decay) plus 0.5 s, from 0.8 s to 5 s.
- Two answers in sequence that do not come add 1 s. One lost answer adds nothing, because that is usual on a fading channel.
- When a burst comes in at the time of the repeat, the station lets that burst end first.

The receiver had three related faults:

- A look at an incomplete burst searched for the start again each time. It now keeps the place. While a burst comes in, the gap between looks grows with the time of one look.
- A look with the long preamble at a burst with the short one gave a false Doppler spread. A clean link then went to level 24 for each second burst. The spread now counts one time, when the burst is read.
- A station that could not read a burst discarded all samples 9.5 s later. A second call that came then was lost with them. The station now keeps the last 4 s.

Measured between two station windows on virtual audio cables, 12 000 bytes.
The slow receiver makes each look take N times as long (`DECARQ_SLOW`):

| Receiver | v0.1.8 | v0.1.9 |
|---|---|---|
| 1x | 51.6 s, 0 repeats | 18.3 s, 0 repeats |
| 4x | 3892 bytes in 90 s, 4 repeats | 19.3 s, 0 repeats |
| 8x | 3892 bytes in 90 s, 5 repeats | 20.3 s, 0 repeats |

Session time in simulation (`decarq stream`, 1500 and 800 bytes, mean of 24
runs with its standard error):

| Channel | v0.1.8 | v0.1.9 |
|---|---|---|
| `mq` 14 dB | 56.8 ± 3.0 s | 54.4 ± 2.8 s |
| `mm` 14 dB | 48.8 ± 4.6 s | 49.3 ± 4.5 s |
| `flutter` 14 dB | 65.7 ± 1.2 s | 68.2 ± 1.8 s |
| `flutter` 8 dB | 91.6 ± 2.3 s | 93.5 ± 2.6 s |

### Arcs in the OFDM-S diagram

The symbols of levels 23 and 24 made short arcs. The outer carriers have no
pilot on their outer side, so a small delay turned them. A clock difference
between two sound cards makes the delay larger during the burst. The receiver
now finds the delay from the pilots (17 symbols at a time) and removes it
before the channel estimate.

| Delay | Largest phase error before | After |
|---|---|---|
| 0.5 sample | 5.9° | 2.6° |
| 1 sample | 9.2° | 3.9° |

Two paths far apart have no one delay, and the correction then made the
estimate worse. The receiver thus tries each burst start with and without the
correction. Level 24 on `mq` at 8 dB: 451 bit/s before, 595 bit/s after (mean
of 4 seeds). On `mm` and `flutter`: equal or better, but for two `mm` runs of
eight with 9 to 10 % less.

### The waterfall of the own transmission

The picture came up to 0.9 s after the sound (measured from a screenshot). The
station calculated the power of the full burst again for each part, after the
sound started, and the thread lost parts of a sample at each step. Both are
now done one time, before the sound starts. The picture is now about 0.13 s
from the sound.

## The 500 Hz width

The calling station selects the width: 500 or 2400 Hz. A station that waits
listens for calls in the two widths. It answers in the width of the call.
Each burst of the link then has that width.

### Levels

The table has 15 coherent levels and 7 flutter levels (see "Flutter levels
in the 500 Hz width"). The rates are net rates from the simulator
(`decarq levels --profile 500`). The SNR is in 2400 Hz, as for all figures.

| Level | Waveform | Payload, bit/s | Select at, dB |
|---|---|---|---|
| 1 | DSSS BPSK SF4 | 19 | -14 |
| 2, 3 | DSSS BPSK SF2 | 45, 91 | -13, -11 |
| 4 to 6 | DSSS QPSK SF2 | 194, 221, 258 | -7, -5.5, -4 |
| 7, 8 | OFDM QPSK, 8PSK | 440, 494 | -2, -0.5 |
| 9, 10 | OFDM 16QAM, 32QAM | 674, 844 | 1, 4 |
| 11 to 13 | OFDM 64QAM | 987, 1348, 1620 | 6, 9, 11.5 |
| 14, 15 | OFDM 256QAM | 1802, 2168 | 13.5, 16.5 |

- DSSS uses 400 chip/s with a roll-off of 0.25: 500 Hz (derived).
- OFDM has 21 carriers, 23.4 Hz apart, with the long guard (8 ms).
- A filter of its own keeps the OFDM signal in the band: flat to 245 Hz from the centre, stop band from 325 Hz.
- The power more than 330 Hz from the centre is -50 dB or less for each level (measured, the test `the_narrow_bursts_stay_in_500_hz`).

The long guard is the only one in this width. It has the most carriers, and
it was the best on each channel (measured, bit/s at 12 and 24 dB):

| Channel | Short | Medium | Long |
|---|---|---|---|
| `mm` | 260, 548 | 367, 857 | 497, 923 |
| `md` | 25, 9 | 357, 570 | 453, 695 |
| `nvis` | 0, 0 | 0, 0 | 519, 756 |
| `lm` | 18, 18 | 377, 546 | 442, 596 |

### Measured: throughput with rate control

`decarq arq`, 900 s for each figure, seed 9, bit/s. The figures include the
ACKs and the pauses.

| Channel | Width | -6 dB | 2 dB | 10 dB | 18 dB | 26 dB |
|---|---|---|---|---|---|---|
| `awgn` | 500 | 140 | 413 | 815 | 1336 | 1352 |
| `awgn` | 2400 | 135 | 676 | 2220 | 4513 | 7352 |
| `mq` | 500 | 34 | 146 | 400 | 690 | 917 |
| `mq` | 2400 | 41 | 287 | 1331 | 2902 | 5488 |
| `mm` | 500 | 38 | 137 | 489 | 755 | 935 |
| `mm` | 2400 | 47 | 367 | 1539 | 2831 | 5197 |
| `md` | 500 | 24 | 120 | 382 | 714 | 788 |
| `nvis` | 500 | 45 | 144 | 439 | 619 | 773 |

At the same total power, 500 Hz does not reach further than 2400 Hz. Its
advantage is the width: it fits in a narrow segment and a narrow filter, and
it avoids more of the interference.

Full sessions (`decarq stream --profile 500`, 1500 and 800 bytes, 6 runs, a
called station with 2400 Hz selected) took these mean times:

- 6 dB: 83 s on `mq`, 73 s on `mm`.
- 20 dB: 46 s on `mq`, 46 s on `mm`.
- -6 dB: 9 of 11 runs were complete in the limit of 600 s.

Two station windows on audio cables sent 12 000 bytes in 81 s with no repeat.
The 2400 Hz width took 17 s.

### Flutter levels in the 500 Hz width

Arclamp: "looks like we do need a flutter mode for 500HZ". Before, the link
gave 0 to 1 bit/s on the 25 Hz channel `flutter` at each SNR, and 0 bit/s on
`hd` (measured, v0.1.12). A code period of this width is 77.5 ms, and the
channel changes in less time than that.

| Level | Waveform | Payload, bit/s | No repeats on `flutter` from, dB |
|---|---|---|---|
| 16 | MFSK 8x2, 1 frame of 1024 bits | 42 | -6 or lower |
| 17 | MFSK 8x2, 1 frame of 512 bits | 91 | -2.5 |
| 18 | MFSK 8x2, 2 frames of 512 bits | 91 | -2 |
| 19 | OFDM-S QPSK, rate 1/2 | 268 | 2 |
| 20 | OFDM-S QPSK, rate 2/3 | 359 | 8 |

The parts, each with its own figures for this width:

- **Tone preamble.** 4 tones, 125 Hz apart, with a tone period of 8 ms. 64 symbols give the timing and the offset; the receiver needs 39 hits (false alarm 1.3e-9 for each try, derived from the binomial tail). The header word follows as 32 symbols of GF(16). The head is 1.71 s long.
- **MFSK.** 8 tones, 62.5 Hz apart, with a tone period of 16 ms and a guard of 4 ms (level 16: 5.3 ms; 6 ms with the long guard). Two tones go out at a time.
- **OFDM-S.** Symbols of 10.7 ms with a guard of 1.3 ms, and 5 carriers that are 93.75 Hz apart. Each symbol has a pilot.
- **Tone ACK.** The coherent ACK has code periods of 77.5 ms, and it fails on a fast channel. In the flutter family the ACK and the turn burst are a tone pattern of their own with a word of 14 bits (1.7 s). See "Short tone ACK" for the short form.
- **Band.** The power more than 330 Hz from the centre is -102 dB or less for these levels (measured, the test `the_narrow_bursts_stay_in_500_hz`).

Candidates that are not levels (measured):

- OFDM-S with 3 carriers of 187.5 Hz carries 9 % more and works 0.8 dB lower. But 4 % of its power (-14 dB) was outside 500 Hz.
- MFSK with one tone at a time (29 bit/s from -6 dB). Its tones read 3 to 7 Hz on a steady path, so they do not tell if the channel is fast.
- MFSK with 4 tones, and one long LDPC frame: no more than the levels above.

How the link selects the family:

- The receiver enters the family when the soundings read a Doppler spread above 3.5 Hz, or when 3 coherent bursts in sequence get no answer at level 1.
- An MFSK burst then gives its own reading from the tones. In 12 bursts at 10 dB, the tones read 0 to 5.4 Hz on the channels up to 1.5 Hz, and 6.3 Hz or more on the 10 Hz channels (measured, the test `the_narrow_tones_tell_a_fast_channel`). The receiver stays in the family above 5.5 Hz.
- OFDM-S needs a fast reading from the tones first. The soundings on the 1.5 Hz channel `lm` have a median of 1.4 Hz at 8 dB, but some are above the limit. Without this rule the link lost 15 to 20 % there.
- OFDM-S also needs one path. The tone pattern gives the delay span: 0 ms on one path, 2.6 to 3.9 ms on `hd`. Above 1.5 ms, or after 3 lost OFDM-S bursts, the link uses the MFSK levels for 40 bursts.
- A link that leaves the family goes back to its last coherent level.

`decarq arq --profile 500`, 900 s for each figure, seed 9, bit/s:

| Channel | Version | -6 dB | 2 dB | 10 dB | 18 dB | 26 dB |
|---|---|---|---|---|---|---|
| `flutter` (25 Hz, one path) | v0.1.12 | 0 | 0 | 1 | 1 | 0 |
| `flutter` | now | 23 | 99 | 184 | 200 | 200 |
| `hd` (30 Hz, 7 ms) | v0.1.12 | 0 | 0 | 0 | 0 | 0 |
| `hd` | now | 23 | 45 | 47 | 47 | 47 |
| `hm` (10 Hz, 3 ms) | v0.1.12 | 4 | 14 | 14 | 15 | 13 |
| `hm` | now | 22 | 43 | 42 | 44 | 44 |
| `ld` (10 Hz, 6 ms) | v0.1.12 | 5 | 10 | 9 | 10 | 9 |
| `ld` | now | 23 | 47 | 47 | 46 | 46 |
| `fast` (5 Hz, 0.5 ms) | v0.1.12 | 31 | 117 | 109 | 117 | 123 |
| `fast` | now | 29 | 97 | 95 | 117 | 112 |
| `mm` | v0.1.12 | 38 | 135 | 456 | 729 | 913 |
| `mm` | now | 38 | 139 | 443 | 729 | 891 |
| `lm` (1.5 Hz, 2 ms) | v0.1.12 | 22 | 79 | 426 | 555 | 664 |
| `lm` | now | 22 | 87 | 376 | 573 | 617 |

`awgn`, `mq` and `nvis` are the same within 3 %, but `mq` at -6 dB gives 36
in place of 38 bit/s. On `lm` and `md` one seed moves a figure by 15 %. The
mean of four other seeds at 18 and 26 dB is 553 and 655 bit/s on `lm` (v0.1.12:
588 and 661), and 659 and 772 bit/s on `md` (v0.1.12: 621 and 804).

Open: on `fast` at 2 and 10 dB the link is 13 to 17 % slower than v0.1.12. The
tones read 4.0 to 6.6 Hz there, on the two sides of the limit.

Full sessions (`decarq stream --profile 500`, 1500 and 800 bytes, 6 runs each)
were all complete and right. The mean times:

- `flutter` at 10 dB: 200 s. `hd` at 6 dB: 424 s.
- `hm` at 10 and 2 dB: 501 and 472 s. `ld` at 10 dB: 434 s.
- `mq` at 12 and 20 dB, `mm` at 6 dB, `lm` at 14 dB: 62, 46, 83 and 77 s (v0.1.12: 62, 46, 83 and 81 s).

Two station windows on audio cables, with the limit at a flutter level:

- Level 20: 3000 bytes in 130 s, 0 wrong, no repeat.
- Level 18: 800 bytes in 141 s, 0 wrong, no repeat.

The 2400 Hz width did not change: `flutter` and `hd` give the same figures as
v0.1.12 at each SNR (measured).

A station with v0.1.12 or older does not read the new bursts. On a steady
path the two versions work together, because the link stays on the coherent
levels there. Not tested on a radio.

### Short tone ACK

Arclamp: "Shorter tone ACK". The tone ACK was 1.71 s for each data burst of 5
to 7 s. It now has two forms, each with its own pattern:

| Form | Pattern | Word | Length |
|---|---|---|---|
| Long | 64 symbols, 39 hits | 32 symbols of GF(16), 11 hits | 1.71 s |
| Short | 32 symbols, 25 hits | the first 16 of those symbols, 9 hits | 0.85 s |

In noise, the short pattern has 25 hits or more with the probability 5e-10,
and one of the 16384 words has 9 hits or more with 0.003 (derived, binomial
tail).

The receiver of the data selects the form:

- It sends the short form when 93 % or more of the pattern symbols of the last data bursts were hits.
- When it gets a repeat of data that it has, its ACK was lost. Then it sends the long form for 8 good bursts.
- The turn burst always has the long form.

Found of 40 tries, long and short form (the test `the_short_ack_is_found`):

| Channel, SNR | Hits of the data pattern | Long | Short |
|---|---|---|---|
| `awgn`, -8 dB | 0.81 | 40 | 27 |
| `awgn`, -6 dB | 0.91 | 40 | 40 |
| `flutter`, 0 dB | 0.90 | 40 | 40 |
| `hd`, 0 dB | 0.88 | 40 | 38 |
| `hd`, 4 dB | 0.93 | 40 | 40 |
| `flutter`, `hm`, `mm`, 4 dB | 0.95 to 0.96 | 40 | 40 |

The SNR reading is not the measure. On `hd` it stays at 2.9 dB when the SNR
is 10 dB, because the second path is later than the guard.

Other lengths (found of 40 on `hd` at -4, 0, 4 and 10 dB; the short form has
29, 38, 40, 40):

- A pattern of 24 symbols (0.75 s): 12, 34, 39, 40.
- A pattern of 48 symbols (1.07 s): 27, 40, 40, 40.
- The full word after a pattern of 32 symbols (1.28 s): 34, 39, 40, 40.

`decarq arq --profile 500`, 900 s, seed 9, bit/s at -6, 2, 10, 18 and 26 dB:

| Channel | v0.1.13 | With the short ACK |
|---|---|---|
| `flutter` | 23, 99, 184, 200, 200 | 23, 111, 207, 219, 219 |
| `hd` | 23, 45, 47, 47, 47 | 23, 46, 51, 51, 51 |
| `hm` | 22, 43, 42, 44, 44 | 22, 45, 45, 45, 46 |
| `ld` | 23, 47, 47, 46, 46 | 23, 48, 51, 49, 49 |

`mm` and `lm` did not change: the mean of four seeds at 10, 18 and 26 dB is
within 4 % of v0.1.13.

Full sessions (`decarq stream --profile 500`, 6 runs each) were all complete
and right. Mean times, v0.1.13 and now: `flutter` at 10 dB 200 and 182 s, `hd`
at 6 dB 424 and 392 s, `hm` at 10 dB 501 and 470 s, `ld` at 10 dB 434 and
410 s. Two station windows on audio cables with the limit at level 20 sent
3000 bytes in 120 s (v0.1.13: 130 s), with 0 wrong and no repeat.

A station with v0.1.13 does not read the short form. It sends its burst
again, and the newer station then answers with the long form for 8 bursts.

Open: on `hm` the link tries level 19 (OFDM-S), which needs repeats there,
and 6 sessions had 8 bursts on top of another one (v0.1.13: 4).

### DSSS-MFSK (measurement only)

Arclamp: "replace the MFSK modes with the DSSS MFSK if better". Result: it is
not better, and the MFSK levels stay as they are.

A tone offset from a code alone changes nothing: the data bits are scrambled,
so the tone before a symbol is random with or without the code. The form
with a possible gain has tone sets. Tone k is in set k mod 2, and symbol s
selects from set s mod 2 only, with an offset from a fixed code. The echo of
the symbol before is then on tones that the symbol does not use, and the
guard can be 0. Each symbol carries one bit less for each tone.

`decarq mfsk`, 100 frames, rate 1/2, SNR for 10 % frame errors, dB:

| Width | Shape | bit/s | `awgn` | `flutter` | `hd` | `hm` | `ld` |
|---|---|---|---|---|---|---|---|
| 2400 | 16 tones, guard 4 ms (levels 17, 18) | 182 | -4.2 | -1.1 | 2.6 | -1.7 | 0.6 |
| 2400 | 16 tones, 2 sets, no guard | 218 | -4.5 | -2.2 | 1.5 | 0.0 | 1.4 |
| 2400 | 32 tones, guard 4 ms | 140 | -6.2 | -3.8 | -2.2 | -4.1 | -2.4 |
| 2400 | 32 tones, 2 sets, no guard | 145 | -8.1 | -4.2 | -0.4 | -3.2 | -2.1 |
| 2400 | 32x2, guard 4 ms | 224 | -4.2 | -0.4 | 1.7 | -1.2 | -0.2 |
| 2400 | 32x2, 2 sets, no guard | 218 | -4.6 | -2.1 | 3.9 | -0.5 | 1.6 |
| 500 | 8x2, guard 4 ms (levels 17, 18) | 97 | -6.2 | -2.2 | 1.1 | -3.0 | -2.3 |
| 500 | 8x2, 2 sets, no guard | 61 | -8.2 | -4.0 | 5.3 | -4.1 | -0.3 |
| 500 | 8 tones, 2 sets, no guard | 61 | -10.2 | -6.2 | -3.3 | -6.2 | -4.3 |
| 500 | 8 tones, guard 4 ms | 73 | -8.2 | -4.6 | -4.1 | -6.1 | -5.1 |

- 2400 Hz: the sets gain 0.4 to 1.9 dB on one path (`awgn`, `flutter`). On two paths they lose 0.3 to 2.2 dB, because the second path of a symbol is in the next symbol and its power is lost.
- 500 Hz: the guard is only 20 % of a symbol, so no guard gives little. The sets cost 37 % of the rate for about 2 dB.
- Sets that are blocks of tones were the same or worse (16 dB on `hd` at 500 Hz).

The modem keeps the option (`Mfsk::sets`) for the measurement tool.

**A result that was not the question:** at 2400 Hz, 32 tones (75 Hz apart)
with the same guard carry 23 % more than 16 tones at about the same SNR,
because the guard is a smaller part of the symbol.

| Shape | bit/s | `awgn` | `flutter` | `hd` | `hm` | `ld` |
|---|---|---|---|---|---|---|
| 16x2 (level 19) | 272 | -2.2 | 1.6 | no | 1.5 | 3.7 |
| 32x4 | 335 | -2.2 | 1.8 | 5.1 | 1.6 | 1.9 |
| 16x4 (levels 20 to 22) | 363 | -0.2 | 3.8 | no | 3.7 | 6.9 |
| 32x8 | 447 | -0.2 | 5.1 | 8.7 | 3.8 | 5.4 |

Open: no level uses 32 tones in groups. The crest factor with 8 tones at a
time is not measured, and the tone Doppler limits of the link are for 16
tones. At 500 Hz, 16 tones (31 Hz apart) fail on `flutter` and `hd`.

### Differential OFDM: the measurement

Arclamp: "measure D-OFDM". Each carrier carries the phase step from the same
carrier in the symbol before (QPSK). There are no pilots and no channel
estimate, so the guard can be as long as the delay span. The symbol must be
short against the fade time.

`decarq ffofdm`, 60 frames, SNR for 10 % frame errors, dB ("no": not below
10 % at 30 dB):

| Width | Shape | Rate | bit/s | `awgn` | `flutter` | `hd` | `hm` | `ld` | `fast` |
|---|---|---|---|---|---|---|---|---|---|
| 2400 | OFDM-S with pilots (levels 23, 24) | 1/2 | 1250 | 3.5 | 5.9 | no | no | no | 7.1 |
| 2400 | 5.3 ms + guard 4 ms | 1/2 | 1329 | 5.8 | no | no | 10.7 | no | 9.4 |
| 2400 | 5.3 ms + guard 4 ms | 1/4 | 668 | 3.8 | 18.0 | no | 5.8 | no | 5.6 |
| 2400 | 5.3 ms + guard 8 ms | 1/2 | 930 | 5.8 | no | no | 12.4 | 12.4 | 9.6 |
| 2400 | 10.7 ms + guard 4 ms | 1/2 | 1610 | 5.8 | no | no | 15.7 | no | 9.6 |
| 500 | OFDM-S with pilots (levels 19, 20) | 1/2 | 268 | -4.2 | 0.3 | no | no | no | -0.4 |
| 500 | 10.7 ms + guard 4 ms | 1/2 | 328 | -2.2 | no | no | 5.8 | no | 1.9 |
| 500 | 10.7 ms + guard 4 ms | 1/4 | 165 | -4.2 | no | no | -0.2 | 9.3 | -1.7 |
| 500 | 10.7 ms + guard 6 ms | 1/2 | 289 | -2.2 | no | no | 8.4 | no | 1.9 |

- **10 Hz with multipath (`hm`, `ld`):** this is where it gains. MFSK gives 363 bit/s at 2400 Hz and 97 bit/s at 500 Hz there. Differential OFDM gives 1329 bit/s from 10.7 dB on `hm` (3.7 times), 668 bit/s from 5.8 dB, and 930 bit/s from 12.4 dB on `ld`. At 500 Hz: 328 bit/s from 5.8 dB on `hm` (3.4 times).
- **30 Hz with 7 ms (`hd`):** it fails with each shape. A symbol with a guard for 7 ms is longer than the time in which the channel keeps its phase. MFSK stays the only waveform there.
- **25 Hz, one path (`flutter`):** it fails or needs 18 dB. The pilots of OFDM-S are better.
- **5 Hz (`fast`):** about the same as OFDM-S with pilots.
- At 500 Hz, the shapes with 5.3 ms symbols have three wide carriers and do not stay in the band. `ld` then has only the rate 1/4 at 9.3 dB.

The levels of the next section use it.

### Differential OFDM levels

Arclamp: "Yes, build D-OFDM". Each width has two more flutter levels, after
the OFDM-S levels. The burst has the tone pattern and the header word of the
flutter family, then one reference symbol, then the data symbols.

| Width | Level | Symbol + guard | Carriers | Code rate | Frames | Net bit/s |
|---|---|---|---|---|---|---|
| 2400 Hz | 25 | 5.3 ms + 4 ms (or 8 ms) | 13 x 187.5 Hz | 1/4 | 3 | 671 |
| 2400 Hz | 26 | 5.3 ms + 4 ms (or 8 ms) | 13 x 187.5 Hz | 1/2 | 7 | 1341 |
| 500 Hz | 21 | 10.7 ms + 4 ms | 5 x 93.75 Hz | 1/4 | 1 | 165 |
| 500 Hz | 22 | 10.7 ms + 4 ms | 5 x 93.75 Hz | 1/2 | 2 | 329 |

The net rates are from `decarq levels`. The 8 ms guard is the long guard of
the link: the sender uses it when its soundings show a long delay span.

**Header word.** The word of a flutter data burst has 13 bits now. Bit 12
tells differential OFDM; then the level code is 0 or 1 and bit 10 is the long
guard. A word with bit 12 at 0 has the same tones as before. Versions up to
0.1.13 do not read a burst with bit 12, so the two stations need this version
for these levels. All other bursts are the same.

**Timing.** The tone pattern gives the start to some samples. The receiver
tries the starts from -24 to +24 samples in steps of 4 and keeps the one with
the best SNR. It removes a common turn of the phase steps (fourth power), so
a frequency error of some hertz does no harm.

**Level from its own SNR.** The SNR from the tone pattern stays at 7.9 dB on
the 6 ms channel, at each channel SNR. The receiver thus measures the SNR on
the phase steps. It asks for the second level from a reading of 8.2 dB and
goes back to the first level below 7.6 dB. At a reading of 8.5 to 8.8 dB the
second level had 4 % repeats and 1.6 to 1.8 times the rate of the first one;
at 7.6 dB it had 11 % repeats and a lower rate (measured, `decarq arq
--level 26` on `hm` and `ld`).

**Which channel gets these levels.** A burst gets through at 10 Hz and fails
at 25 to 30 Hz. No reading tells the two apart with certainty, so the link
tries, and a failed try makes the next one come later.

- **500 Hz.** The link is in the flutter family on these channels. The sender
  takes the fastest flutter level for the SNR that the receiver asks for.
  After 2 lost differential OFDM bursts it stays off these levels for 40
  bursts, then 80, up to 640. A burst that gets through sets this back to 40.
- **2400 Hz.** The 10 Hz channels are below the limit of the flutter family
  (12 Hz), and the coherent levels work there, but they lose 23 to 60 % of
  their bursts. The receiver keeps a slow mean of the lost part and of the
  rate of the coherent bursts, from level 5 up. A try of differential OFDM
  starts when all of these are true:
  - The Doppler reading from the connect is 3 Hz or more.
  - The coherent levels lose 20 % of their bursts or more.
  - Their rate is below the rate of level 26.

  The levels stay while their mean delivered rate is not below the coherent
  figure by a ratio of 1.15. That figure grows 1 % with each burst, so the
  coherent levels get a new try. A try with no burst through makes the wait
  to the next try two times as long (40 to 640 bursts). The sender uses these
  levels only on this request, and only when its own soundings read 13 Hz or
  less. After 2 lost bursts it goes back to its last coherent level.

**Measured: throughput.** `decarq arq`, 900 s for each figure, bit/s at -6,
2, 10, 18 and 26 dB. The 2400 Hz lines for `hm`, `ld` and `fast` are the mean
of the seeds 1, 9, 21 and 22; the other lines are seed 9.

| Width | Channel | v0.1.13 | Now |
|---|---|---|---|
| 2400 | `hm` (10 Hz, 3 ms) | 34, 278, 592, 676, 684 | 34, 288, 753, 829, 879 |
| 2400 | `ld` (10 Hz, 6 ms) | 33, 282, 327, 245, 258 | 33, 276, 326, 655, 687 |
| 2400 | `fast` (5 Hz, 0.5 ms) | 26, 251, 1634, 2591, 4090 | 26, 236, 1634, 2591, 4090 |
| 2400 | `flutter` (25 Hz) | 26, 131, 702, 752, 711 | 26, 131, 674, 752, 711 |
| 2400 | `hd` (30 Hz, 7 ms) | 25, 90, 214, 217, 227 | the same |
| 2400 | `mm` (0.5 Hz) | 47, 367, 1539, 2831, 5197 | 47, 331, 1539, 2831, 5197 |
| 2400 | `md` (1 Hz) | 62, 344, 1252, 2664, 4280 | 59, 344, 1252, 2664, 4280 |
| 2400 | `lm` (1.5 Hz) | 41, 405, 1528, 2769, 4377 | 41, 408, 1528, 2769, 4377 |
| 500 | `hm` | 22, 43, 42, 44, 44 | 22, 98, 170, 178, 176 |
| 500 | `ld` | 23, 47, 47, 46, 46 | 23, 90, 105, 101, 101 |
| 500 | `flutter` | 23, 99, 184, 200, 200 | 23, 99, 207, 219, 219 |
| 500 | `hd` | 23, 45, 47, 47, 47 | 23, 44, 49, 49, 49 |
| 500 | `fast` | 29, 97, 95, 117, 112 | 29, 97, 105, 109, 118 |
| 500 | `lm` (1.5 Hz) | 22, 87, 376, 573, 617 | 22, 87, 396, 556, 652 |

(The 500 Hz gain on `flutter` and `hd` is the short tone ACK, which came
after v0.1.13.)

- **10 Hz, 6 ms, from 18 dB:** 2.7 times at 2400 Hz. At 500 Hz: 2 times from
  2 dB.
- **10 Hz, 3 ms:** 1.2 to 1.3 times at 2400 Hz from 10 dB. One seed of four
  is lower at 10 dB (512 against 588 bit/s). At 500 Hz: 2.3 times at 2 dB and
  4 times from 10 dB.

Costs, measured:

- At 2 dB the tries fail. `fast` loses 6 % there, and `mm` lost 10 % at the
  one seed (a Doppler reading at a low SNR can be above 3 Hz).
- A session of 2300 bytes ends before the gain pays for the first try: see
  `ld` at 14 dB in the next table against its throughput figure.

**Measured: sessions.** `decarq stream`, 6 sessions of 2300 bytes for each
line. All 48 delivered the right bytes.

| Width | Channel, SNR | Mean time before | Mean time now |
|---|---|---|---|
| 2400 | `hm`, 10 dB | 58 s | 58 s |
| 2400 | `ld`, 14 dB | 145 s | 122 s |
| 2400 | `flutter`, 10 dB | 83 s | 80 s |
| 2400 | `mm`, 12 dB | - | 50 s |
| 500 | `hm`, 10 dB | 470 s | 275 s |
| 500 | `ld`, 10 dB | 410 s | 224 s |
| 500 | `flutter`, 10 dB | 182 s | 185 s |
| 500 | `hd`, 6 dB | 392 s | 428 s |

"Before" is v0.1.13 at 2400 Hz and the build with the short tone ACK at
500 Hz.

**A fault found on the way: bytes delivered two times.** In sessions on `hd`
at 2400 Hz and 8 dB, 4 of 30 delivered 124 or 248 bytes more than the sender
gave, and then did not end. The cause: a decode error in an ACK gave a level
at which the sender did not send. The sender then went to the next sequence
number with no bytes taken from its queue, and sent them again as new data.
The sender now takes such an ACK as no ACK. After the change: 30 of 30
sessions right. The same code was in v0.1.13 (18 sessions there showed no
such fault, but nothing prevented it).

**Measured: audio cables.** Two station windows through two VB-Audio cables,
with the limit at the differential OFDM level: level 26, 12 000 bytes in
110 s, no repeat; level 22 at 500 Hz, 4000 bytes in 164 s, no repeat. No byte
was wrong.

Open:

- No test on a radio.
- The 2400 Hz rule has draft figures (3 Hz, the ratio 1.15, the waits).

### An ACK that went out before the end of the burst

On `hd` at 2400 Hz and 8 dB, 7 of 18 sessions took 251 to 434 s, against 148
to 165 s for the others (measured, v0.1.14). v0.1.13 did the same in 4 of 18
sessions. In each slow session the sender lost about 10 ACKs in sequence.

The cause was not the channel. The receiver got a repeat of data that it had,
because its ACK did not get through. On a stream it then waits for the end of
the burst, and it calculated that end with the 4 ms guard of the MFSK level.
A delay span above 3 ms makes the sender use the 8 ms guard, so the end was
23 % early (measured: 6.7 s of 8.7 s). The ACK went out while the sender
still sent, and the sender did not hear it. The sender sent again, and the
same occurred each time.

The receiver now uses the guard of the burst (the test
`the_answer_to_a_repeat_waits_for_the_end_of_a_long_guard_burst`).

Measured after the change, `decarq stream`, 1500 and 800 bytes, all right:

| Width | Channel | Sessions | Time | Bursts on top of others |
|---|---|---|---|---|
| 2400 Hz | `hd`, 8 dB | 18 | 145 to 182 s, mean 157 s | 0 |
| 2400 Hz | `flutter`, 10 dB | 6 | 72 to 92 s | 0 |
| 500 Hz | `hd`, 6 dB | 6 | 408 to 442 s | 0 |

Before the change, the mean of the 18 sessions on `hd` at 2400 Hz was 224 s.
The 500 Hz sessions did not show the fault, but the same code was there.

### Long bursts

Arclamp: "due tio the low speed there si alot of overahead. for consecutive
good decodes there should be extra longe fromaes like high speeds but for DSSS
modes it doent look like there is. something liike a 5sec 10 sec and 15 sec
burst". Then: "do same with OFDM-S".

At level 2 of the 2400 Hz width, a cycle is 6.7 s and the data part is 3.1 s
(measured on a session log): 46 % of the time carries data. The rest is the
preamble, the ACK and the two switch times.

A DSSS burst or an OFDM-S burst can now have two or three times the frames of
its level. The cycle with three times the frames is 12.8 s for 9.2 s of data:
72 %.

Burst lengths with the preamble (from the test
`the_long_bursts_have_their_lengths`):

| Width | Levels | Usual | Longest |
|---|---|---|---|
| 2400 Hz | 1 to 3 (DSSS) | 4.1 s | 10.2 s (3 times) |
| 2400 Hz | 4 to 6 (DSSS) | 4.5 s | 12.7 s (3 times) |
| 2400 Hz | 23, 24 (OFDM-S) | 3.3 s | 8.1 s (3 times) |
| 500 Hz | 1 to 3 (DSSS) | 6.4 s | 11.5 s (2 times) |
| 500 Hz | 4, 5 (DSSS) | 6.1, 5.5 s | 11.2, 9.9 s (2 times) |
| 500 Hz | 19 (OFDM-S) | 5.4 s | 12.8 s (3 times) |
| 500 Hz | 20 (OFDM-S) | 7.2 s | 12.8 s (2 times) |

The data part of a long burst is 12.5 s or less (draft). Level 6 of the
500 Hz width has no long burst: its data part is 7.7 s.

**The rule** (Arclamp: "on a fail its should step down a mode then if that
good wait one cycle then step back up"):

- Two first bursts that are right in sequence make the next burst one step longer.
- A burst that is not right, or one with no ACK, makes the next sequence number one step shorter.
- A repeat has the length of the burst that it repeats, so the receiver can add its soft bits.
- A long burst is always full. A queue that does not fill it gives the usual bursts.
- The step stays when the turn changes.
- For the turn, a long burst counts as two or three bursts. The turn changes after the same time on the air as before.

**In the header.** The size class has 2 bits. A DSSS burst and an OFDM-S
burst did not use the classes 2 and 3. Now class 2 is a full burst of two
times the frames and class 3 one of three times. The lists of sequence
numbers did not grow, so the receiver does no more work to find a burst.

**Measured: throughput** (`decarq arq`, seed 9, bit/s, v0.1.15 then now).

| Width | Channel | -14 dB | -10 dB | -6 dB | -2 dB | 2 dB |
|---|---|---|---|---|---|---|
| 2400 | `awgn` | 13, 19 | 35, 53 | 135, 189 | 297, 395 | 676, 833 |
| 2400 | `lm` | 2, 2 | 12, 15 | 41, 56 | 148, 166 | 408, 401 |
| 2400 | `mm` | 2, 2 | 12, 18 | 47, 70 | 150, 192 | 331, 455 |
| 2400 | `md` | 3, 3 | 11, 19 | 59, 59 | 150, 199 | 344, 539 |
| 500 | `awgn` | 12, 13 | 49, 62 | 137, 150 | 208, 208 | 413, 413 |
| 500 | `lm` | 1, 1 | 9, 10 | 22, 25 | 40, 48 | 87, 87 |
| 500 | `mm` | 2, 2 | 11, 14 | 38, 42 | 63, 63 | 139, 139 |
| 500 | `md` | 1, 1 | 10, 10 | 22, 26 | 46, 55 | 112, 111 |

| Width | Channel | -6 dB | 2 dB | 10 dB | 18 dB | 26 dB |
|---|---|---|---|---|---|---|
| 2400 | `flutter` | 26, 26 | 131, 131 | 674, 988 | 752, 1126 | 711, 1110 |
| 500 | `flutter` | 23, 23 | 99, 139 | 207, 246 | 219, 269 | 219, 269 |
| 2400 | `fast` | 24, 37 | 250, 278 | 1661, 1661 | 2662, 2662 | 4076, 4076 |
| 2400 | `hm` | 35, 51 | 286, 330 | 866, 866 | 909, 909 | 913, 913 |

No byte was wrong. These runs had the build before the step stayed through a
change of turn; `decarq arq` has no change of turn, so that makes no
difference there.

**Measured: sessions** (`decarq stream`, 1500 bytes one way and 3200 the
other, 3 sessions each, s). All were right, with no burst on top of another.

| Width | Channel | v0.1.15 | Now |
|---|---|---|---|
| 2400 | `awgn`, -8 dB | 501, 540 (2 sessions) | 449, 505, 488 |
| 2400 | `lm`, -4 dB | 533, 405 (2 sessions) | 309, 401, 316 |
| 2400 | `flutter`, 10 dB | 130, 145, 152 | 120, 99, 112 |
| 500 | `flutter`, 10 dB | 297, 327, 299 | 249, 279, 269 |
| 2400 | `hd`, 8 dB | not measured | 316, 290, 298 |
| 500 | `awgn`, -10 dB | not measured | 660, 660, 664 |

A short session gains less than the throughput tables show: the first bursts
have the usual length.

#### Long bursts for MFSK and differential OFDM

Arclamp: "add MFSK and D-OFDM".

The MFSK levels and the differential OFDM levels have the same rule and the
same size classes. Their limit is on the full burst: 13.2 s with the tone
pattern (draft: `MAX_LONG_S` less 0.3 s). The tone pattern of the 500 Hz
width is 1.7 s, so a limit on the data part only gave a burst of 13.75 s.

Burst lengths with the tone pattern (from the same test, medium guard):

| Width | Levels | Usual | Longest |
|---|---|---|---|
| 2400 Hz | 16 (MFSK) | 4.8 s | 12.4 s (3 times) |
| 2400 Hz | 17 (MFSK) | 3.7 s | 9.2 s (3 times) |
| 2400 Hz | 18, 20 (MFSK) | 6.4 s | 11.9 s (2 times) |
| 2400 Hz | 19 (MFSK) | 4.6 s | 11.9 s (3 times) |
| 2400 Hz | 21, 22 (MFSK) | 5.1, 6.1 s | 9.2, 11.2 s (2 times) |
| 2400 Hz | 25, 26 (D-OFDM) | 5.4, 6.1 s | 9.8, 11.3 s (2 times) |
| 500 Hz | 16, 18 (MFSK) | 7.3 s | 13.0 s (2 times) |
| 500 Hz | 17 (MFSK) | 4.5 s | 10.2 s (3 times) |

The levels 21 and 22 of the 500 Hz width (D-OFDM) have no long burst: the
usual burst is 7.7 s, and two times the frames give 13.75 s.

The long guard makes a burst longer, so the count of frames follows the guard
of the burst. A long burst that the sender framed for the medium guard keeps
that guard for its repeats.

**Three more changes came from the measurements.**

- The receiver smooths the SNR one time for each burst. A long burst now
  counts as two or three. Without this, a link at the edge of two levels
  stayed two times as long at the slow MFSK level (measured, 2400 Hz
  `flutter` at 10 dB, mean of 3 runs: 991 bit/s before, 890 with long MFSK
  bursts, 970 with this change).
- The waits before a new try of an OFDM-S or a differential OFDM level are
  counts of usual bursts. A long burst counts as two or three.
- Level 19 of the 500 Hz width (OFDM-S) has the SNR figure 0.5 dB in place
  of 1.5 dB. The receiver reads about 1.0 dB on `flutter` at 2 dB. There
  level 18 alone gives 63 bit/s and level 19 alone gives 204 bit/s with no
  repeats (measured, `decarq arq --level`). Before, the link was at level 19
  there by chance: its long bursts gave few SNR readings, so it stayed.

**Measured: throughput** (`decarq arq`, seed 9, bit/s; before is the build
with long bursts for DSSS and OFDM-S only).

| Width | Channel | | -6 dB | 2 dB | 10 dB | 18 dB | 26 dB |
|---|---|---|---|---|---|---|---|
| 2400 | `flutter` | before | 26 | 131 | 988 | 1126 | 1110 |
| | | now | 40 | 183 | 972 | 1106 | 1118 |
| 2400 | `hd` | before | 25 | 90 | 214 | 217 | 227 |
| | | now | 29 | 104 | 245 | 266 | 273 |
| 2400 | `hm` | before | 51 | 330 | 866 | 909 | 913 |
| | | now | 51 | 340 | 665 | 1076 | 1058 |
| 500 | `flutter` | before | 23 | 139 | 246 | 269 | 269 |
| | | now | 29 | 179 | 249 | 269 | 269 |
| 500 | `hd` | before | 23 | 44 | 49 | 49 | 49 |
| | | now | 28 | 56 | 60 | 60 | 60 |

No byte was wrong. `awgn` (the two widths), `fast` and 500 Hz `lm` did not
change at these five SNR figures.

The 665 bit/s on `hm` at 10 dB is scatter between runs. Three more seeds on
`hm` gave these means: 355 to 439 bit/s at 6 dB, 763 to 858 at 10 dB and 840
to 955 at 14 dB.

500 Hz `flutter` with the seeds 5 and 6, from -4 to 6 dB in steps of 2 dB:

| | -4 dB | -2 dB | 0 dB | 2 dB | 4 dB | 6 dB |
|---|---|---|---|---|---|---|
| before | 25, 25 | 43, 41 | 48, 45 | 154, 129 | 203, 188 | 199, 199 |
| now | 30, 32 | 54, 51 | 61, 63 | 193, 168 | 203, 198 | 201, 201 |

**Measured: sessions** (`decarq stream`, 1500 bytes one way and 3200 the
other, 3 sessions each, s). All 18 were right, with no burst on top of
another.

| Width | Channel | Before | Now |
|---|---|---|---|
| 2400 | `flutter`, 10 dB | 120, 99, 112 | 104, 102, 112 |
| 2400 | `hd`, 8 dB | 316, 290, 298 | 276, 323, 262 |
| 2400 | `hm`, 10 dB | 129, 127, 80 | 112, 134, 80 |
| 500 | `flutter`, 10 dB | 249, 279, 269 | 240, 251, 264 |
| 500 | `flutter`, 2 dB | 658, 703, 724 | 408, 373, 406 |
| 500 | `hd`, 6 dB | 816, 786, 837 | 676, 715, 668 |

Open:

- A station with v0.1.15 or older does not read a long burst.
- The figures 12.5 s, 13.2 s and two bursts are draft figures.
- The differential OFDM levels of the 500 Hz width have no long burst.
- The SNR figures of the other flutter levels have no check against the SNR that the receiver reads.
- No test on a radio.

### The guard of the other width

Arclamp saw a 500 Hz link in the test window with OFDM 64QAM and "guard
medium, 4 ms". The rule for the 500 Hz width is the long guard.

The sender selects the guard at each coherent burst that it hears. There is
no negotiation: the guard is in the header of each burst.

The cause:

- A connect starts a new sender, and it took the guard of the sender before it.
- That sender was of the 2400 Hz width, with the medium guard.
- On a 500 Hz link the ACKs are tone bursts. A tone burst gives no sounding, so the sender did not select the guard again.

The medium guard then stayed for the full link. The new sender now takes the
channel figures only and applies the guard rule of its own width. The test
`the_guard_of_the_other_width_does_not_stay` fails without this change.

The signal did not change. No measurement of the throughput: the long guard
of the 500 Hz width has its measurement in the section "The 500 Hz width".

### False paths in the short preamble

The code of this width has 31 chips. The sign changes in the tail of the short
preamble gave false paths about 16 dB below the true path. On an audio cable
the window showed a delay span of 44 ms. A response after the main path holds
a part of the next period, and a response before it holds a part of the
previous one. Each side now uses only the periods where that neighbour has the
same sign. The span is now 0 ms on `awgn` and 7 ms on `nvis` (measured).

### Load

The receiver looks for the two preambles while it waits. The matched filter of
this width has 601 taps, so the filters now use sums of 8 lanes for the vector
instructions of the processor. The search uses each 5th sample. On white noise
the idle load is the same as with one width: 0.18 of one processor core.

On microphone sound, v0.1.9 and v0.1.10 ran at the same time: 19 and 26 %, then
35 and 45 % (measured).

A sound that is not a call can pass the preamble search (speech in a
microphone did). An idle station then looked at the samples each 0.2 s for
9.5 s, with up to 90 % of a processor core. Now it looks each 0.5 s, and it
lets the samples go after the length of a call plus 1 s. The "RX load" figure
is now the load of the last 30 s. Before, it was the mean since the start.

The first detection limit gave a false preamble in white noise 9 % of the
time. A limit of 4.2 in place of 3.3 gives none in 120 s. It finds 84 of 100
calls at -12 dB on `mq`, where the old limit found 92 (measured).

A 500 Hz session at 20 dB takes about 0.18 of
one processor core (measured on a Ryzen 7 9800X3D), and 2400 Hz takes 0.08.
