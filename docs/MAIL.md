# Mail

DecARQ mail has three parts. All three are built. Part 2 is not tested with a real mail account.

| Part | Function | Status |
|---|---|---|
| 1 | Mail between stations through a mailbox station | Built, tested through audio cables |
| 2 | An internet gateway at the mailbox, for real email addresses | Built, tested with local test servers only |
| 3 | A mail window (`decarq-mail`) | Built, tested through audio cables |

## Part 1: the mailbox station

A mailbox station keeps mail for a callsign until that callsign connects. It needs no internet.

- `decarq-mailbox` runs next to the modem of the mailbox station.
- `decarq-mail-cli` is the program of a user station.
- The two programs use the TCP interface of the modem ([HOST-API.md](HOST-API.md)).

### Commands of a user station

    decarq-mail-cli write --to CALL[,CALL] --subject TEXT (--body TEXT | --file PATH)
    decarq-mail-cli sync MAILBOX-CALL
    decarq-mail-cli list [inbox|outbox|sent]
    decarq-mail-cli read ID

- `write` puts a message in the outbox.
- `sync` connects to the mailbox, sends the outbox, gets the new mail, and disconnects.
- The mail is in `%APPDATA%\DecARQ\mail`. Change the folder with `--dir`.

### Start of a mailbox station

    decarq-mailbox [--port P] [--dir D]

The mail is in `%APPDATA%\DecARQ\mailbox`, with one folder for each callsign.

### A message

A message is a text file: header lines, an empty line, and the body.

    Message-ID: AB1CDE-6b1cd199-543f4f1d
    From: AB1CDE
    To: CD2EFG
    Date: 2026-12-12 04:46 UTC
    Subject: Net on Sunday

    The net is on 7.050 MHz at 09:00 UTC.

The largest message is 256 kB.

### The protocol on the link

Each unit is a header line and a body:

    0x02 "M " VERB { " " argument } " " length " " crc32 "\n" body

- An argument has `%XX` for each byte that is not a letter, a digit, `.`, `_` or `-`.
- The body has `length` bytes. The CRC-32 (IEEE 802.3) is that of the body.
- A message body is compressed with deflate (RFC 1951).
- The byte 0x02 marks a mail line, so chat and mail can use one link. The chat programs do not show mail lines.

| From the user station | Answer of the mailbox |
|---|---|
| `HELLO 1` | `HELLO call 1` |
| `AUTH key time signature` | `AUTHOK`, or `AUTHERR reason` |
| `SEND` with a message | `OK id`, or `ERR reason` |
| `LIST` | `LISTING count`, with one line for each message: id, size, sender, subject |
| `GET id` | `MSG id` with the message, or `ERR reason` |
| `DEL id` | `OK id`, or `ERR reason` |
| `BYE` | `BYE` |

A visit has three groups of commands, because each turn of the link costs air time:

1. `HELLO`, `AUTH`, one `SEND` for each message of the outbox, and `LIST`.
2. One `GET` for each message of the listing.
3. One `DEL` for each message that is on the disk of the user station, and `BYE`.

The mailbox answers the commands in their sequence.

### Rules of the mailbox

- The callsign of the link is the identity of the user station, and `AUTH` is the proof of it.
- Without an accepted `AUTH`, the mailbox refuses `SEND`, `LIST`, `GET` and `DEL`.
- The mailbox writes that callsign into the `From` line. A message cannot give a different sender.
- A station sees and deletes only the mail for its own callsign.
- A message for an address with `@` gets `ERR no internet gateway at this mailbox`, if the mailbox has no `gateway.txt`.

### Measured

Through two VB-Audio cables, with three callsigns and no PTT:
AB1CDE left a message for CD2EFG at the mailbox XY9ZZZ. CD2EFG then connected and got the message, and the mailbox deleted it.

### Proof of identity

A station can type any callsign into its modem. Thus the mailbox needs a proof.

- Each user station has an Ed25519 key. The first visit makes it, in the file `identity.key` of the mail folder.
- At each visit the station signs three items: the callsign of the mailbox, its own callsign, and the time in milliseconds.
- `AUTH` carries the public key, the time and the signature, in base64 with the URL alphabet. That is about 150 bytes for each visit.
- The mailbox keeps the first public key that it sees for a callsign, in its folder `keys`.
- After that, only a station with that key can use the callsign at this mailbox.
- The mailbox refuses a time that is not later than the time of the last visit. Thus a recorded `AUTH` does not work a second time.
- The mailbox refuses a time that differs from its own clock by more than 15 minutes.
- The signature tells who the sender is. It hides nothing, and the messages stay in clear.

Rules for the operators:

- Keep a copy of `identity.key`. A station with no key cannot use its callsign at a mailbox that knows the old key.
- To accept a new key for a callsign, the mailbox operator deletes `keys\CALL.txt`.
- The first station that uses a callsign at a mailbox gets that callsign there. The mailbox operator must look at the log line "first key of this callsign".

Measured through two VB-Audio cables, with three visits of the callsign AB1CDE:

1. The owner visited. The mailbox kept its key, and the owner sent and got mail.
2. A station with a different key visited. The mailbox refused its `AUTH`, its `SEND` and its `LIST`.
3. The owner visited again, and the mailbox accepted it.

### Open items of part 1

- A visit that stops in the middle starts again from the first message.
- No mail from mailbox to mailbox.
- No attachments.
- The proof is for the mail only. The connect burst of the modem and the chat have no proof.

## Part 2: real email addresses

The aim: a user station writes to `someone@example.com`, and that person can answer.

### What is necessary

1. **Out:** the gateway sends the message with SMTP through a service that the large mail providers accept.
2. **In:** the answer comes back to an address that tells the gateway which callsign it is for.
3. **Control of incoming mail:** each message from the internet costs air time, and the amateur rules limit internet traffic on the air.

A mail server at the gateway itself is not practical. Most home internet providers block port 25, and the large mail providers reject mail from home addresses.

### Options for free (checked on the web in December 2026)

| Option | Cost | Limit | Address of the radio user |
|---|---|---|---|
| A. One free mailbox with an app password (IMAP and SMTP) | 0 | About 500 recipients each day for Gmail | `box+CALL@gmail.com` |
| B. A free SMTP relay service | 0, but your own domain is necessary | Brevo 300 each day, Mailjet 200, SMTP2GO 200, Resend 100 | `CALL@your-domain` |
| C. Your own domain with Cloudflare Email Routing for incoming mail | The domain, about 10 USD each year | Incoming is free | `CALL@your-domain` |

- The figures of options A and B come from comparison pages, not from the providers. Check the page of the provider before a decision.
- Option A needs 2-step verification on the account. The app password stays on the gateway computer and never goes on the air.
- With Cloudflare, free accounts can send only to verified addresses. Thus Cloudflare is for incoming mail only, and option B does the outgoing mail.

### The plan

- **First:** option A. It is free, it needs no domain, and each gateway operator can set it up in some minutes.
- **Later, for a gateway with its own name:** options B and C together. The users then get `CALL@your-domain`.
- The gateway code is the same for the two: SMTP out and IMAP in, with the server names in a settings file.

### How the gateway works

The gateway is a part of `decarq-mailbox`. It starts when the mail folder has a file `gateway.txt`.

- **Out:** a message for an address with `@` goes into a queue. The gateway sends it through SMTP with `Reply-To: box+AB1CDE@gmail.com`. Lines at the end of the body tell the reader that the message came by amateur radio, in clear.
- **In:** the gateway reads the unseen messages of the mailbox with IMAP. The part after `+` is the callsign. The message then waits for that callsign.
- **Accept list:** the gateway accepts incoming mail only from an address that the radio user wrote to before. Winlink uses the same rule. All other mail stays in the mailbox on the internet and does not go on the air.
- **Size:** the gateway keeps only the plain text part, removes the quoted earlier message, and cuts the text at `max_bytes`.
- **Refused mail:** if the mail server refuses a message, the radio user gets a note at the next visit.
- **Limit:** not more than `max_per_day` messages go out in 24 hours.

### Setup of the gateway

1. Make a mail account that is only for the gateway.
2. Set 2-step verification on, and make an app password for the account.
3. Start `decarq-mailbox` one time. It writes `gateway-example.txt` into the mail folder.
4. Copy `gateway-example.txt` to `gateway.txt`.
5. Type the address and the app password into `gateway.txt`.
6. Start `decarq-mailbox` again. The first lines tell you if the gateway is on.

| Setting | Default | Function |
|---|---|---|
| `address` | | The address of the mailbox on the internet |
| `user` | the address | The name for the sign-in |
| `password` | | The app password |
| `smtp_host`, `smtp_port` | port 587 | The SMTP server. Port 465 uses TLS from the start; other ports use STARTTLS |
| `imap_host`, `imap_port` | port 993 | The IMAP server, with TLS |
| `poll` | 120 | Seconds between two rounds |
| `max_bytes` | 8000 | The largest text of an incoming message |
| `max_per_day` | 100 | The largest number of outgoing messages in 24 hours |

The password is in a text file on the gateway computer. It never goes on the air.

### Measured

- Unit tests with an SMTP server and an IMAP server on the same computer: the message goes out with the correct `Reply-To`, the answer of the accepted address comes in, and the mail of a stranger does not.
- Through two VB-Audio cables with the same test servers: a radio user sent a message to an address, and got the answer at its next visit.
- **Not tested:** a real mail account, TLS, and STARTTLS.

### Limits

- The message is in clear on the air. The gateway operator is responsible for third-party traffic under the rules of the country.
- No business content.
- A free mailbox can stop the account if it sees automatic use that it does not like. One source reports blocks far below the published limit.
- The gateway holds a password. It must be an app password of an account that is only for the gateway.

## Part 3: the mail window

`decarq-mail` is a window with three panes: the folders, the list of messages, and the message.

- **Write** opens a message. **Put in Outbox** keeps it until the next visit.
- Type the callsign of the mailbox in **Mailbox** and click **Send / Receive**. That is one visit.
- A new message is green in the inbox until you select it. A message in the outbox is amber.
- **Delete** moves a message to the folder **Deleted**. **Delete** in that folder removes the file.
- The window and `decarq-mail-cli` use the same mail folder.

## Sources

- [Gmail SMTP limits](https://serversmtp.com/limits-of-gmail-smtp-server/)
- [Gmail SMTP setup](https://tomba.io/blog/gmail-smtp-setup)
- [Free transactional email plans](https://hackceleration.com/labs/free/transactional-email)
- [Best transactional email services](https://www.smtp2go.com/blog/best-transactional-email-services/)
- [Cloudflare Email Routing limits](https://developers.cloudflare.com/email-routing/limits/)
- [Cloudflare Email Service limits](https://developers.cloudflare.com/email-service/platform/limits/)
- [Winlink: how to send email to a Winlink address](https://winlink.org/HELP)
- [Winlink spam control](https://catalog.winlink.org/spam-control.txt)
