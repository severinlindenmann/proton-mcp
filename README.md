# proton-mcp

A governed MCP server between AI agents and Proton Mail Bridge.

The examples use **you@example.com** for your own address and **agent@example.com** for the agent's address.

- Agents **read only** the mail you give them: one Proton label (`agent`), opened read-only, never marked read.
- Anything in **your name** (you@example.com) is a **draft** in your Proton Drafts. You review it and press Send.
- The agent can **send** only from its **own address** (agent@example.com), only to the sender of a mail it answers
  or to addresses you allow, with an hourly limit and an off switch.
- It can't delete, move, copy, label or flag anything, and can't open other folders. The IMAP client in this repo
  has no code for any of that.
- The Bridge password stays with a separate macOS user. Agents only get an MCP token.

```
agents (Claude Code, …) ──MCP, Streamable HTTP, bearer token──┐
orch Personal > Mail ── proton-mcp way (MCP client) ──────────┤
                                                              ▼
               macOS user "protonmcp":  proton-mcp ──IMAP/SMTP, pinned TLS──► Proton Mail Bridge ──► Proton
```

## Tools

| Tool | What it does |
|---|---|
| `list_mailboxes` | The readable mailboxes and the fixed From addresses |
| `list_mail` | Newest first, paged (`before`), optionally only unread; never marks read |
| `search_mail` | Words, inside one readable mailbox |
| `read_mail` | Plain text (HTML turned into text), attachments by name, type and size only, and a Proton web link. Marked untrusted |
| `create_draft` | A new mail or a reply (`reply_to_id`), From the owner, saved to Drafts, **never sent**; returns a web link to the draft |
| `send_mail` | From the agent address only; to the replied-to sender or the allow list; hourly limit |
| `read_attachment` | One attachment of a readable mail: text as text, images as images, other files as base64; size limit |
| `mark_mail` | Read/unread and star/unstar, only on readable mail (`organize.mark`) |
| `move_mail` | Only to the folders in `organize.move_to`; Trash, Spam, Drafts and Sent are refused in the config |
| `finish_mail` | Takes the agent label off a mail (`organize.remove_label`); the mail itself stays where it is |
| `list_events` | Proton Calendar events in a date range, read only, from the calendar's share link (see Calendar) |

Drafts and mails can carry attachments (`attachments: [{name, data_base64}]`, programs and scripts refused,
`attachments.max_mb` in total) and inline images: Markdown `![logo](cid:logo.png)` or HTML `<img src="cid:logo.png">`
shows the attachment named `logo.png` in the mail. `format: "html"` is cleaned (ammonia): no scripts, styles, forms or
frames; images only from `cid:`, so nothing is loaded from the web when the mail is opened.

**The agent's own sent mail:** after `send_mail`, proton-mcp looks up exactly that mail in Sent (by the Message-ID it
gave it) and copies it into the agent's label, which in Bridge adds the label. So the label holds mail to the agent
address, mail you tag yourself, and what the agent sent, and nothing else from Sent becomes visible.

**New-mail notification** (`[notify] webhook_url`): every `every_seconds` (default 60) proton-mcp looks at the read
mailboxes and POSTs `{"event": "new_mail", "count": n, "ids": [...]}` to the webhook. Only ids leave, never content.

`list_mail` is newest first by the time Proton received the mail. Bridge numbers mails in the order it synced them,
not by date. With `web_url` set, mails and drafts come with a link to open them in Proton web.
`format: "markdown"` on create_draft and send_mail adds an HTML version that proton-mcp renders itself: raw HTML
is shown as text, images become plain links (no remote loading, so no tracking pixels), and links are http, https or mailto only.

Each client token lists the tools it may call. The Personal plug-in's token has no `send_mail`.
Requests with extra fields (`from`, `bcc`, `headers`) are refused by the schema. Subjects lose CR/LF, and
addresses must be plain `local@domain`, so nothing written by the agent can become a header.
Mail ids look like `0.<uidvalidity>.<uid>`. After Bridge rebuilds its cache, an old id is refused, so it can't
point at a different mail.

## Threat model

**Assumed hostile:** the content of every mail, and so any agent that reads it (prompt injection). That agent
may try to send mail, exfiltrate mail, or act in your name.

| Risk | What stops it |
|---|---|
| Mail sent in your name | No send path for drafts.from at all; config refuses send.from = drafts.from; drafts are only APPENDed to Drafts |
| "Forward everything to x" | send_mail only to the replied-to sender or the allow list; 10 an hour; audit log; `send.enabled = false` stops it |
| Reading other mail | Only `read.mailboxes` are opened, with EXAMINE (read-only); INBOX and Drafts are refused in the config |
| Spoofed To headers | Not used: what's readable is decided by the label, which Proton's filter or you set, not by headers |
| Destroying mail | There is no delete. COPY only adds the label to the agent's own just-sent mail. The IMAP client changes only \\Seen and \\Flagged, moves only to `organize.move_to`, and removes a mail only from a `Labels/...` folder, where Bridge drops just the label (UID EXPUNGE of that one mail) |
| Hidden content, tracking | HTML is cleaned; images only from the mail's own attachments; no programs as attachments |
| Stealing the Bridge password | It lives in `/Users/protonmcp` (mode 700) on the internal disk; agents run as another user |
| Another program on Bridge's port | Bridge's TLS certificate is pinned by SHA-256 |
| Swapping the binary | `/usr/local/bin/proton-mcp` is owned by root |
| Access from the network | It listens on loopback only (the config refuses anything else), with a token per client |

**Not covered:**
- An agent that also has web or chat tools can pass on what it read. Keep agents that read this mail away from
  tools that publish.
- A token file is readable by every program of the user that owns it. Every agent running as you can use the
  tokens kept in your home folder, so give each token only the tools it needs.
- Root on this Mac can read everything.
- Don't put the config or secrets on the external disk: macOS may ignore ownership there.

## Proton setup (web, once)

1. **Label:** Settings → Folders and labels → new label `agent`.
2. **Address:** agent@example.com as an address or alias in your account (it's the sending address).
3. **Filter:** Settings → Filters → Add Sieve filter. The envelope recipient also catches BCC:
   ```sieve
   require ["fileinto", "envelope"];
   if envelope :is "to" "agent@example.com" { fileinto "agent"; }
   ```
   (Proton stores the envelope recipient as `X-Original-To`; a header filter on it works too.)
4. Give the agent other mail by applying the label `agent` yourself. Remove the label to take it away.

## Install on the Mac (once, by the owner)

```sh
brew install --cask proton-mail-bridge
cargo build --release            # Rust toolchain: CARGO_HOME/RUSTUP_HOME on /Volumes/2TB_M2/Tools/rust
sudo sh deploy/setup-macos.sh    # user protonmcp, binary, launchd services
```

**Log Bridge in** as protonmcp. Only you do this, with your Proton password and 2FA:

```sh
sudo launchctl bootout system/io.github.proton-mcp.bridge          # stop the background Bridge while you log in
sudo -u protonmcp -H sh -c 'security unlock-keychain -p "$(cat ~/.config/proton-mcp/keychain-password)" ~/Library/Keychains/login.keychain-db'   # else macOS asks for protonmcp's keychain password
sudo -u protonmcp -H "/Applications/Proton Mail Bridge.app/Contents/MacOS/bridge" --cli
>>> login                        # your Proton account
>>> info                         # shows the Bridge username and password for IMAP/SMTP
>>> exit
sudo launchctl bootstrap system /Library/LaunchDaemons/io.github.proton-mcp.bridge.plist
```

Keep the default combined addresses mode: labels then cover mail to every address.

**Config:**

```sh
sudo -u protonmcp -H sh -c 'umask 077; cat > ~/.config/proton-mcp/bridge-password'   # paste the Bridge password, Ctrl-D
proton-mcp pin                    # prints cert_sha256 for the config
proton-mcp token claude-code      # once per client; the hash goes in the config, the token to the client
sudo -u protonmcp -H cp deploy/config.example.toml ~protonmcp/.config/proton-mcp/config.toml   # then edit it
sudo -u protonmcp -H /usr/local/bin/proton-mcp check ~protonmcp/.config/proton-mcp/config.toml
sudo launchctl bootstrap system /Library/LaunchDaemons/io.github.proton-mcp.server.plist
```

**Clients:**
- **Claude Code:** `claude mcp add --transport http proton http://127.0.0.1:8025/mcp --header "Authorization: Bearer <token>"`
- **orch Personal > Mail:**
  1. Put the `orch-personal` token in `~/.config/proton-mcp/way-token` (mode 600).
  2. Copy `deploy/personal-way/` to `.orch/addons/personal/ways/proton/`.
  3. Turn it on in Personal.

To change a rule, edit the config and run `sudo launchctl kickstart -k system/io.github.proton-mcp.server`.

## Test against the real Bridge (checklist)

- [ ] `proton-mcp check` lists `Labels/agent` with the right count.
- [ ] Send a mail to agent@example.com from outside. It shows in `list_mail`, unread, and is still unread in Proton after `read_mail`.
- [ ] Label one older mail `agent` by hand. It appears; remove the label and it's gone.
- [ ] A mail in INBOX without the label can't be found by any tool.
- [ ] `create_draft` as a reply appears in Proton Drafts from you@example.com, in the same conversation (Bridge 3.27+).
- [ ] Nothing was sent: Proton's Sent folder has no new mail from you@example.com.
- [ ] `send_mail` as a reply to the outside sender arrives from agent@example.com.
- [ ] `send_mail` to an address not on the allow list is refused, and nothing is in Sent.
- [ ] `send.enabled = false` plus a restart: every send is refused.
- [ ] Restart Bridge: the next call says Bridge isn't reachable, then works again without restarting proton-mcp.
- [ ] A wrong `cert_sha256` makes every call fail.
- [ ] The audit log has a line for each call above.

## Development

```sh
cargo test        # unit tests plus end-to-end tests against a fake Bridge (IMAP and SMTP) through real MCP HTTP
```

Layout: `policy.rs` (rules, no I/O), `config.rs`, `imap.rs` and `smtp.rs` (minimal clients), `tls.rs` (pinning),
`mail.rs` (parse and build), `gateway.rs` (the core every tool goes through), `mcp.rs` (MCP tools and the token
check), `way.rs` (orch Personal plug-in).

## Calendar (read only)

Proton Calendar has no CalDAV and isn't in Bridge. Its only official way out is a calendar's **share link**
(Settings → Calendars → the calendar → Share with anyone → Create link), which serves the calendar as an ICS file:
**Full view** gives titles, places and notes, **Limited view** only busy times. Editing is only possible with
unofficial tools that log into the whole Proton account through Proton's private API, so proton-mcp reads only.

The link contains the calendar's decryption key. Keep it in a file only the gateway user can read:

```sh
sudo -u protonmcp -H sh -c 'umask 077; cat > ~/.config/proton-mcp/calendar-personal-url'   # paste, Enter, Ctrl-D
```

```toml
time_zone = "Europe/Zurich"          # top of the config

[[calendar]]
name = "Personal"
url_file = "/Users/protonmcp/.config/proton-mcp/calendar-personal-url"
```

`list_events` (from a date, up to 92 days, one calendar or all) expands repeating events, leaves out cancelled ones
and applies moved single dates. Only `https://calendar.proton.me/` links are fetched, redirects aren't followed,
errors never repeat the link, and the calendar is cached for 5 minutes. Deleting the link in Proton stops access.

## License

MIT, see [LICENSE](LICENSE).
