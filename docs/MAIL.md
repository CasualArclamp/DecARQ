# Mail

DecARQ mail has three parts. Part 1 is built. Parts 2 and 3 are the plan.

| Part | Function | Status |
|---|---|---|
| 1 | Mail between stations through a mailbox station | Built, tested through audio cables |
| 2 | An internet gateway at the mailbox, for real email addresses | Design |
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
| `SEND` with a message | `OK id`, or `ERR reason` |
| `LIST` | `LISTING count`, with one line for each message: id, size, sender, subject |
| `GET id` | `MSG id` with the message, or `ERR reason` |
| `DEL id` | `OK id`, or `ERR reason` |
| `BYE` | `BYE` |

A visit has three groups of commands, because each turn of the link costs air time:

1. `HELLO`, one `SEND` for each message of the outbox, and `LIST`.
2. One `GET` for each message of the listing.
3. One `DEL` for each message that is on the disk of the user station, and `BYE`.

The mailbox answers the commands in their sequence.

### Rules of the mailbox

- The callsign of the link is the identity of the user station.
- The mailbox writes that callsign into the `From` line. A message cannot give a different sender.
- A station sees and deletes only the mail for its own callsign.
- A message for an address with `@` gets `ERR no internet gateway at this mailbox`, until part 2 is built.

### Measured

Through two VB-Audio cables, with three callsigns and no PTT:
AB1CDE left a message for CD2EFG at the mailbox XY9ZZZ. CD2EFG then connected and got the message, and the mailbox deleted it.

### Open items of part 1

- **No proof of identity.** A station can use the callsign of a different station. The plan is a signed answer to a challenge of the mailbox, with a key for each callsign. Amateur rules permit that, because the message stays in clear.
- A visit that stops in the middle starts again from the first message.
- No mail from mailbox to mailbox.
- No attachments.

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

### How option A works

- **Out:** the gateway sends through SMTP with `Reply-To: box+AB1CDE@gmail.com`. A line at the end of the body tells the reader that the message came by amateur radio, in clear.
- **In:** the gateway reads the mailbox with IMAP. The part after `+` is the callsign. The gateway puts the message in the folder of that callsign.
- **Accept list:** the gateway accepts incoming mail only from an address that the radio user wrote to before. Winlink uses the same rule. All other mail stays in the mailbox on the internet and does not go on the air.
- **Size:** the gateway keeps only the plain text part, removes quoted text of earlier messages, and refuses a message that is too large.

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
