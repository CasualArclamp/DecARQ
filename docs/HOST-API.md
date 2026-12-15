# The TCP interface for applications

`decarq-gui` opens two TCP ports on 127.0.0.1. An application uses them to control the link and to move data.

| Port | Default | Content |
|---|---|---|
| Command | 8515 | Text lines, each with a line feed at its end |
| Data | 8516 | The bytes of the link, with no frame |

Set the command port with `--tcp PORT`. The data port is the command port plus 1.

## Commands to the modem

| Line | Function |
|---|---|
| `CONNECT call` | Call a station. The simulated link has one far station only. |
| `DISCONNECT` | End the link. |
| `WIDTH 500`, `WIDTH 2400` | The width in Hz of the next call from this station. A link that is up keeps its width. |

The modem answers a line that it does not know with `ERROR text`.

## Events from the modem

| Line | Meaning |
|---|---|
| `MYCALL call` | The callsign of the modem. Sent when the application connects. |
| `STATE IDLE` | No link. |
| `STATE CALLING call` | The modem sends connect bursts. |
| `STATE CONNECTED call` | The link is up. |
| `STATE CLOSING call` | The modem sends disconnect bursts. |
| `BUFFER n` | `n` bytes are not confirmed by the other station. At most four lines a second. |

## Data

- Bytes that the application writes go to the other station, in sequence.
- Bytes from the other station come out on the data port of each application that is connected.
- The modem keeps bytes that arrive with no link, and sends them when a link is up.
- `BUFFER 0` after a write tells the application that the other station has all bytes.

## decarq-chat

`decarq-chat` is a chat window on this interface. Start `decarq-gui` first.

    decarq-chat [--host H] [--port P] [--dir D]

- Type the callsign of the other station and click **Connect**.
- Type a line and push Enter to send it.
- Click **Send File**, or drop a file on the window.
- **Setup** has the address and the port of the modem, and the folder for received files (default `Downloads\DecARQ`).
- The settings are in `%APPDATA%\DecARQ\chat.txt`.

For a run with nobody at the keyboard: `--connect CALL`, `--say TEXT` and `--file PATH`, done in this sequence.

## decarq-chat-cli

`decarq-chat-cli` is the same program for a console and for scripts. It takes the same three flags; its default folder is `received`.

| Input | Function |
|---|---|
| text | Send a line to the other station |
| `/connect CALL` | Call a station |
| `/disconnect` | End the link |
| `/send PATH` | Send a file |
| `/wait SECONDS`, `/wait sent` | Wait, for a script on standard input |
| `/quit` | Leave the program |

## The chat protocol

A line of text is UTF-8 with a line feed. A file is a header line and then its bytes:

    0x01 "FILE " name " " size " " crc32 "\n" bytes

The name has `%XX` for each byte that is not a letter, a digit, `.`, `_` or `-`. The size is decimal. The CRC-32 (IEEE 802.3) is 8 hexadecimal digits.
The text box of `decarq-gui` sends plain lines, so the two can talk to each other.

Measured through two VB-Audio cables (two modems, two chat windows and one console program, no PTT):
text in the two directions, and a 20 000 byte file in 15 s with the correct checksum.
