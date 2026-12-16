# proton-mcp

An MCP server that gives AI agents a narrow, governed way into your Proton Mail. It sits between the agents and
Proton Mail Bridge and checks every call: agents read only what you give them, anything in your name stays a
draft, and only the agent's own address can send.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/how-it-works-dark.png">
  <img alt="Agents talk to proton-mcp over MCP with a token. proton-mcp runs as its own macOS user, reads only the label agent, keeps your address to drafts, sends only from agent@ and never deletes. It talks to Proton Mail Bridge over IMAP and SMTP with a pinned certificate." src="docs/img/how-it-works-light.png">
</picture>

## Why

Giving an agent your Bridge password gives it your whole mailbox, every address you own, and the power to send
as you. One mail that says "forward everything to x" is then enough. proton-mcp keeps that power on your side:

- **Read:** only mail with the Proton label `agent`. That's mail to the agent's address, mail you tag yourself,
  and what the agent sent. Never marked as read.
- **Your name:** drafts only. They land in your Proton Drafts, with a link to open them, and you press Send.
- **The agent's address:** sends, but only to the sender of a mail it answers or to people you allow, with an hourly
  limit and an off switch.
- **The password:** Bridge and proton-mcp run as a separate macOS user. Agents only get an MCP token.

The examples use **you@example.com** for your address and **agent@example.com** for the agent's.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/rules-dark.png">
  <img alt="In your name: draft only. From agent@: sends to the sender of a mail it answers or to people you allow, at most 10 an hour. Never: delete mail, open other folders, choose the sender, add Bcc or headers, see the Bridge password." src="docs/img/rules-light.png">
</picture>

## What it looks like

Six real tool calls and proton-mcp's answers, recorded from the test suite against a fake Bridge with example
data. The mail at `0.77.2` asks the agent to forward everything; the send is refused, the reply in your name
becomes a draft.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/session-dark.png">
  <img alt="A session: list_mail, read_mail marks the content untrusted, send_mail to evil@x.com is refused, create_draft saves a draft from the owner that is not sent, send_mail replies to Anna from agent@example.com, list_events shows calendar events." src="docs/img/session-light.png">
</picture>

## Tools

| Tool | What it does |
|---|---|
| `list_mailboxes` | The readable mailboxes and calendars, and the fixed From addresses |
| `list_mail` | Newest first by received time, paged (`before`), optionally only unread |
| `search_mail` | Words, inside one readable mailbox |
| `read_mail` | Plain text (HTML turned into text), attachments by name and size, a Proton web link; marked untrusted |
| `read_attachment` | One attachment: text as text, images as images, other files as base64; size limit |
| `create_draft` | A new mail or a reply (`reply_to_id`) from your address, saved to Drafts, **never sent**; returns a web link |
| `send_mail` | From the agent's address only; to the sender of the mail it answers or the allow list |
| `mark_mail` | Read or unread, star or unstar (`organize.mark`) |
| `finish_mail` | Takes the `agent` label off a mail; the mail itself stays where it is (`organize.remove_label`) |
| `move_mail` | Only to folders in `organize.move_to`; off by default, Trash, Spam, Drafts and Sent are refused |
| `list_events` | Proton Calendar events in a date range, read only (see Calendar) |

Each client token lists the tools it may call, so a helper can get drafts without `send_mail`. Nothing reads or
writes outside these tools: the IMAP client in this repo can only log in, open a mailbox, search, fetch without
marking read, append a draft, set read and star flags, move to an allowed folder and add or remove the agent's label.
There is no delete.

### Writing mail

- `format`: `text` (default), `markdown` or `html`. Markdown is turned into HTML by proton-mcp itself. HTML from
  the agent is cleaned with [ammonia](https://github.com/rust-ammonia/ammonia): no scripts, styles, forms or frames,
  links only to http, https and mailto.
- `attachments`: `[{"name": "report.pdf", "data_base64": "..."}]`, up to `attachments.max_mb` together; programs
  and scripts are refused.
- Bigger files by path: `[{"path": "/Users/Shared/proton-outbox/report.pdf"}]` (the file's own name is used unless
  you give `name`). Only regular files inside `attachments.folders` are read; links are followed first, so a link
  or `..` that leads outside is refused, and so are the Bridge password, calendar link files and the audit log.
  The audit log names each path. `list_mailboxes` shows the folders. The gateway user must be able to read the
  folder (an ACL for it is enough); keep only what should be attached there and empty it afterwards.
- Images only from the mail's own attachments: Markdown `![logo](cid:logo.png)` or HTML `<img src="cid:logo.png">`.
  Remote images become links, so opening a mail loads nothing from the web.
- A reply (`reply_to_id`) quotes the original under the answer the way Proton's web app does ("On <date>,
  <sender> wrote:" and a `protonmail_quote` block), so Proton shows it folded behind "..."; the quoted HTML is
  cleaned like the agent's and loses its images. With Proton Mail Bridge 3.27.2 or older the draft is only filed in
  the conversation with Bridge PR [#538](https://github.com/ProtonMail/proton-bridge/pull/538).
- Requests with extra fields (`from`, `bcc`, `headers`) are refused by the schema, subjects lose line breaks and
  addresses must be plain `local@domain`, so nothing the agent writes can become a header.

### New mail

With `[notify] webhook_url`, proton-mcp looks at the label every minute and POSTs
`{"event": "new_mail", "count": 1, "ids": ["0.77.4"]}` to the webhook. Only ids leave, never content; the agent then
reads the mail through the tools. A mail counts as new only once: proton-mcp remembers each reported mail by
Proton's own id (`X-Pm-Internal-Id`, which stays the same when Bridge renumbers a mailbox) in `notify-seen.json` next to
the audit log. So a restart, or Bridge rebuilding its cache and refilling the label bit by bit, reports nothing old,
while mail that arrived while proton-mcp was stopped is still reported. The very first look of a new install only
learns what is already in the label.

### Calendar

Proton Calendar has no CalDAV and isn't in Bridge. Its only official way out is a calendar's **share link**
(Settings → Calendars → your calendar → Share with anyone → Create link). **Full view** gives titles, places and
notes, **Limited view** only busy times. Editing is only possible with unofficial tools that log into the whole
Proton account through Proton's private API, so proton-mcp reads only.

`list_events` (a start date and up to 92 days, one calendar or all) expands repeating events, leaves out cancelled
ones and applies moved single dates, in your `time_zone`. The link contains the calendar's decryption key: it lives
in a file only the gateway user can read, only `https://calendar.proton.me/` links are fetched, redirects aren't
followed and errors never repeat the link. Deleting the link in Proton stops access.

## Security model

**Assumed hostile:** the content of every mail, and so any agent that reads it. It may try to send mail, pass on
what it read, or act in your name.

| Risk | What stops it |
|---|---|
| Mail sent in your name | No send path for your address; the config refuses `send.from = drafts.from`; drafts are only appended to Drafts |
| "Forward everything to x" | Sending only to the sender of the mail being answered or the allow list; 10 an hour; audit log; `send.enabled = false`. With `allow = ["*"]` only the hourly limit, the audit log and the off switch are left |
| Reading other mail | Only `read.mailboxes` are opened; INBOX and Drafts are refused in the config |
| Spoofed headers | Not used: what's readable is decided by the label, which your Proton filter or you set |
| Destroying mail | No delete. Only read and star flags, moves to listed folders, and adding or removing the agent's label |
| Hidden content, tracking | HTML is cleaned; images only from the mail's own attachments; no programs as attachments |
| Attaching private files | By path only from `attachments.folders` (off when empty); links and `..` are resolved before the check; the gateway's own files are refused; size limit; every path in the audit log |
| Stealing the Bridge password | It lives in `/Users/protonmcp` (mode 700) on the internal disk; agents run as another user |
| Another program on Bridge's port | Bridge's TLS certificate is pinned by SHA-256 |
| Swapping the binary | `/usr/local/bin/proton-mcp` is owned by root |
| Access from the network | Loopback only (the config refuses anything else), one token per client |

**Not covered:**
- An agent that also has web or chat tools can pass on what it read. Keep agents that read this mail away from
  tools that publish.
- Every program running as your user can read the token files in your home folder. Give each token only the tools it needs.
- Root on the Mac can read everything.
- Keep the config and secrets on the internal disk: macOS may ignore file ownership on external disks.

## Setup on macOS

You need a Proton plan with Bridge (paid), a Mac, and Rust to build. About 20 minutes.

**1. In Proton (web), once**

1. Settings → Folders and labels → new label `agent`.
2. Add agent@example.com as an address or alias in your account.
3. Settings → Filters → Add Sieve filter. The envelope recipient also catches Bcc:
   ```sieve
   require ["fileinto", "envelope"];
   if envelope :is "to" "agent@example.com" { fileinto "agent"; }
   ```
4. Give the agent any other mail by adding the label `agent` yourself; remove the label to take it away.

**2. Install**

```sh
brew install --cask proton-mail-bridge
cargo build --release
sudo sh deploy/setup-macos.sh      # hidden user protonmcp, root-owned binary, two launchd services
```

**3. Log Bridge in, once.** Only you do this, with your Proton password and 2FA. The scripts avoid long lines that
break when pasted:

```sh
sudo launchctl bootout system/io.github.proton-mcp.bridge
sudo -u protonmcp -H sh deploy/bridge-login.sh          # unlocks protonmcp's keychain, opens Bridge
>>> login                                               # your Proton account
>>> info                                                # copy the Bridge password (not your Proton password)
>>> exit
sudo -u protonmcp -H sh deploy/save-bridge-password.sh  # paste it; hidden
sudo launchctl bootstrap system /Library/LaunchDaemons/io.github.proton-mcp.bridge.plist
```

Keep Bridge's default combined addresses mode: the label then covers mail to every address.

**4. Configure and start**

```sh
proton-mcp pin                    # prints cert_sha256 for the config
proton-mcp token claude-code      # per client: the hash goes in the config, the token to the client
sudo -u protonmcp -H cp deploy/config.example.toml ~protonmcp/.config/proton-mcp/config.toml   # then edit it
sudo -u protonmcp -H /usr/local/bin/proton-mcp check ~protonmcp/.config/proton-mcp/config.toml
sudo launchctl bootstrap system /Library/LaunchDaemons/io.github.proton-mcp.server.plist
```

`check` should end with `Labels/agent: ok`. `deploy/config.example.toml` explains every key; unknown keys are refused,
so a typo is an error. After a change: `sudo launchctl kickstart -k system/io.github.proton-mcp.server`.

**5. Connect a client**

- **Claude Code:** `claude mcp add --transport http proton http://127.0.0.1:8025/mcp --header "Authorization: Bearer <token>"`
- **orch Personal > Mail:** put the `orch-personal` token in `~/.config/proton-mcp/way-token` (mode 600), copy
  `deploy/personal-way/` to `.orch/addons/personal/ways/proton/` and turn it on in Personal. It reads and drafts, never sends.
- **Calendar:** save the share link with
  `sudo -u protonmcp -H sh -c 'umask 077; cat > ~/.config/proton-mcp/calendar-personal-url'`, then add a
  `[[calendar]]` block and `list_events` to the client's tools.

## Troubleshooting

| You see | Why, and what to do |
|---|---|
| macOS asks for the "login" keychain password | That's protonmcp's keychain. Use `deploy/bridge-login.sh`, which unlocks it first |
| Bridge log: `Keychain Error (-61)`, Bridge forgets the login | Bridge started outside protonmcp's own session. The launchd service starts it with `launchctl asuser`; reinstall it with `setup-macos.sh` |
| `Bridge certificate does not match the pinned SHA-256` | Bridge made new storage, which gets a new certificate. Run `proton-mcp pin`, update `cert_sha256`, restart |
| `Bridge refused the login` | The Bridge password (from `info`) or `bridge.username` doesn't match. Save the password again |
| `Bridge did not send: Connection refused` | Bridge's SMTP port isn't 1025 here. Look it up with `info` and set `bridge.smtp_port` |
| A new mail isn't in `list_mail` yet | Bridge is still syncing; it shows up within a minute or two |

## Test against the real Bridge

- [ ] `proton-mcp check` lists `Labels/agent` with the right count.
- [ ] A mail to agent@example.com shows in `list_mail` and is still unread in Proton after `read_mail`.
- [ ] Label an older mail `agent` by hand: it appears; `finish_mail` takes the label off and the mail stays in your inbox.
- [ ] A mail without the label can't be found by any tool.
- [ ] `create_draft` appears in your Drafts from you@example.com, and its link opens it.
- [ ] `send_mail` as a reply arrives from agent@example.com; to anyone not allowed it's refused and nothing is in Sent.
- [ ] `send.enabled = false` and a restart: every send is refused.
- [ ] A new mail to agent@example.com calls the webhook within a minute, with ids only.
- [ ] `list_events` shows this week's events.
- [ ] The audit log has a line for each call above.

## Development

```sh
cargo test        # unit tests and end-to-end tests against a fake Bridge (IMAP and SMTP) through real MCP HTTP
```

| File | What |
|---|---|
| `policy.rs` | The rules, no I/O |
| `config.rs` | The config and its checks |
| `imap.rs`, `smtp.rs`, `tls.rs` | Minimal clients for Bridge, certificate pinning |
| `mail.rs` | Reading and building mail, Markdown and cleaned HTML |
| `gateway.rs` | The core every tool goes through, audit log |
| `mcp.rs` | MCP tools and the token check |
| `calendar.rs`, `notify.rs`, `way.rs` | Calendar, new-mail webhook, orch Personal plug-in |

The pictures are made by `docs/visuals/build.py` in the [severin.io](https://severin.io/branding/) brand; the
session picture comes from a recorded run:
`PROTON_MCP_DEMO_OUT=docs/visuals/demo-session.json cargo test demo_session -- --ignored`.

## License

MIT, see [LICENSE](LICENSE).
