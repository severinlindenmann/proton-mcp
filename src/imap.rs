//! A deliberately tiny IMAP client. It can only do what the gateway needs:
//! LOGIN, EXAMINE (read-only open), SELECT (only to change flags or move), UID SEARCH, UID FETCH with BODY.PEEK
//! (never marks as read), APPEND, UID STORE of \\Seen and \\Flagged only, UID MOVE, UID COPY into a label (adds the
//! label), and removing a mail from a label folder (Bridge then removes only the label), LOGOUT.
//! There is no DELETE, CREATE or RENAME, and no way to delete a mail, so no bug elsewhere can call them.

use std::io::{self, BufRead, BufReader, Read, Write};

use crate::config::{Bridge, Security};
use crate::tls::{self, Conn};

const MAX_LITERAL: usize = 40 * 1024 * 1024;
const MAX_LINE: usize = 1024 * 1024;

#[derive(Debug)]
pub struct Resp {
    /// The response text; each literal is replaced by "{}".
    pub text: String,
    pub literals: Vec<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct Fetched {
    pub uid: u32,
    pub seen: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub enum Flag {
    Seen,
    Flagged,
}

pub enum Search {
    All,
    Unseen,
    Text(String),
    /// The mail with this Message-ID (without <>), e.g. the one we just sent.
    MessageId(String),
}

enum Part<'a> {
    Text(&'a str),
    Literal(&'a [u8]),
}

pub struct Imap {
    s: BufReader<Conn>,
    tag: u32,
    /// The text of the last tagged OK (for response codes such as APPENDUID).
    last_ok: String,
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

/// Reads one line ending in CRLF (or LF), without the line end.
fn read_line<R: BufRead>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let n = r.take(MAX_LINE as u64).read_until(b'\n', &mut line)?;
    if n == 0 {
        return Err(err("Bridge closed the connection"));
    }
    if !line.ends_with(b"\n") {
        return Err(err("IMAP line too long"));
    }
    line.pop();
    if line.ends_with(b"\r") {
        line.pop();
    }
    Ok(line)
}

/// "{123}" at the end of a line announces a literal of 123 bytes.
fn literal_len(line: &[u8]) -> Option<usize> {
    let l = line.strip_suffix(b"}")?;
    let open = l.iter().rposition(|&b| b == b'{')?;
    let num = std::str::from_utf8(&l[open + 1..]).ok()?.trim_end_matches('+');
    num.parse().ok()
}

fn quote(s: &str) -> io::Result<String> {
    if s.chars().any(|c| c.is_control()) {
        return Err(err("control character in an IMAP string"));
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

impl Imap {
    pub fn connect(b: &Bridge, password: &str) -> io::Result<Self> {
        let mut tcp = tls::tcp(&b.host, b.imap_port)?;
        let conn = match b.security {
            Security::Plain => Conn::Plain(tcp),
            Security::Tls => tls::wrap(tcp, &b.host, b.cert_sha256.as_deref().unwrap_or(""))?,
            Security::Starttls => {
                // Greeting and STARTTLS in plain text, unbuffered, then TLS.
                let mut r = BufReader::new(tcp.try_clone()?);
                let greet = read_line(&mut r)?;
                if !greet.starts_with(b"* OK") {
                    return Err(err("Bridge IMAP did not greet"));
                }
                tcp.write_all(b"s1 STARTTLS\r\n")?;
                loop {
                    let l = read_line(&mut r)?;
                    if l.starts_with(b"s1 OK") {
                        break;
                    }
                    if l.starts_with(b"s1 ") {
                        return Err(err("Bridge refused STARTTLS"));
                    }
                }
                if !r.buffer().is_empty() {
                    return Err(err("unexpected data before TLS"));
                }
                tls::wrap(tcp, &b.host, b.cert_sha256.as_deref().unwrap_or(""))?
            }
        };
        let mut me = Imap { s: BufReader::new(conn), tag: 0, last_ok: String::new() };
        if b.security != Security::Starttls {
            let greet = read_line(&mut me.s)?;
            if !greet.starts_with(b"* OK") {
                return Err(err("Bridge IMAP did not greet"));
            }
        }
        me.login(&b.username, password)?;
        Ok(me)
    }

    fn login(&mut self, user: &str, pass: &str) -> io::Result<()> {
        let u = quote(user)?;
        // A quoted string, as mail apps send it; a literal only for passwords a quoted string cannot carry.
        let q;
        let parts = if pass.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
            q = quote(pass)?;
            [Part::Text("LOGIN "), Part::Text(&u), Part::Text(" "), Part::Text(&q)]
        } else {
            [Part::Text("LOGIN "), Part::Text(&u), Part::Text(" "), Part::Literal(pass.as_bytes())]
        };
        self.run(&parts).map(|_| ()).map_err(|e| err(format!("Bridge refused the login ({e}); check the Bridge password")))
    }

    /// Opens a mailbox read-only and returns its UIDVALIDITY.
    pub fn examine(&mut self, mailbox: &str) -> io::Result<u32> {
        self.open("EXAMINE ", mailbox)
    }

    /// Opens a mailbox for changes (flags, move). The gateway calls it only for mailboxes the agent may read.
    pub fn select(&mut self, mailbox: &str) -> io::Result<u32> {
        self.open("SELECT ", mailbox)
    }

    fn open(&mut self, verb: &str, mailbox: &str) -> io::Result<u32> {
        let m = quote(mailbox)?;
        let resps = self.run(&[Part::Text(verb), Part::Text(&m)])?;
        for r in &resps {
            if let Some(i) = r.text.find("[UIDVALIDITY ") {
                let rest = &r.text[i + 13..];
                let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                return num.parse().map_err(|_| err("bad UIDVALIDITY"));
            }
        }
        Err(err("Bridge sent no UIDVALIDITY"))
    }

    pub fn uid_search(&mut self, what: &Search) -> io::Result<Vec<u32>> {
        let resps = match what {
            Search::All => self.run(&[Part::Text("UID SEARCH ALL")])?,
            Search::Unseen => self.run(&[Part::Text("UID SEARCH UNSEEN")])?,
            Search::Text(t) => {
                self.run(&[Part::Text("UID SEARCH CHARSET UTF-8 TEXT "), Part::Literal(t.as_bytes())])?
            }
            Search::MessageId(id) => {
                let q = quote(&format!("<{id}>"))?;
                self.run(&[Part::Text("UID SEARCH HEADER Message-ID "), Part::Text(&q)])?
            }
        };
        let mut uids = Vec::new();
        for r in resps {
            if let Some(rest) = r.text.strip_prefix("* SEARCH") {
                uids.extend(rest.split_whitespace().filter_map(|n| n.parse::<u32>().ok()));
            }
        }
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// Headers of these mails, without marking them read.
    pub fn fetch_headers(&mut self, uids: &[u32]) -> io::Result<Vec<Fetched>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let set = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let cmd = format!("UID FETCH {set} (UID FLAGS BODY.PEEK[HEADER])");
        self.fetch(&cmd)
    }

    /// The received time (INTERNALDATE, Unix seconds) of each mail, to sort by date: Bridge numbers mails in
    /// the order it synced them, not by date.
    pub fn fetch_dates(&mut self, uids: &[u32]) -> io::Result<Vec<(u32, i64)>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let set = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let mut out = Vec::new();
        for r in self.run(&[Part::Text(&format!("UID FETCH {set} (UID INTERNALDATE)"))])? {
            let Some(uid) = after_number(&r.text, "UID ") else { continue };
            let date = r.text.find("INTERNALDATE \"").and_then(|i| {
                let rest = &r.text[i + 14..];
                parse_internaldate(&rest[..rest.find('"')?])
            });
            out.push((uid, date.unwrap_or(0)));
        }
        Ok(out)
    }

    /// Just these header fields of one mail (for example the Proton id of a draft we saved).
    pub fn fetch_header_fields(&mut self, uid: u32, fields: &str) -> io::Result<Option<Vec<u8>>> {
        if !fields.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ' ') {
            return Err(err("bad header field list"));
        }
        let cmd = format!("UID FETCH {uid} (UID BODY.PEEK[HEADER.FIELDS ({fields})])");
        Ok(self.fetch(&cmd)?.into_iter().find(|f| f.uid == uid).map(|f| f.data))
    }

    /// Just these header fields of many mails, without marking them read.
    pub fn fetch_header_fields_many(&mut self, uids: &[u32], fields: &str) -> io::Result<Vec<Fetched>> {
        if !fields.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ' ') {
            return Err(err("bad header field list"));
        }
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let set = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        self.fetch(&format!("UID FETCH {set} (UID BODY.PEEK[HEADER.FIELDS ({fields})])"))
    }

    /// One whole mail, without marking it read.
    pub fn fetch_full(&mut self, uid: u32) -> io::Result<Option<Fetched>> {
        let cmd = format!("UID FETCH {uid} (UID FLAGS BODY.PEEK[])");
        Ok(self.fetch(&cmd)?.into_iter().find(|f| f.uid == uid))
    }

    fn fetch(&mut self, cmd: &str) -> io::Result<Vec<Fetched>> {
        let mut out = Vec::new();
        for mut r in self.run(&[Part::Text(cmd)])? {
            if !r.text.starts_with("* ") || !r.text.contains(" FETCH (") {
                continue;
            }
            let Some(uid) = after_number(&r.text, "UID ") else { continue };
            let seen = r
                .text
                .find("FLAGS (")
                .map(|i| r.text[i..].split(')').next().unwrap_or("").contains("\\Seen"))
                .unwrap_or(false);
            if r.literals.is_empty() {
                continue;
            }
            out.push(Fetched { uid, seen, data: r.literals.swap_remove(0) });
        }
        Ok(out)
    }

    /// Saves a message into a mailbox (only ever the drafts mailbox) with the given flags.
    /// Returns its UID when the server says it (APPENDUID, RFC 4315).
    pub fn append(&mut self, mailbox: &str, flags: &str, msg: &[u8]) -> io::Result<Option<u32>> {
        let m = quote(mailbox)?;
        let head = format!("APPEND {m} ({flags}) ");
        self.run(&[Part::Text(&head), Part::Literal(msg)])?;
        let ok = std::mem::take(&mut self.last_ok);
        Ok(ok.find("[APPENDUID ").and_then(|i| {
            let mut it = ok[i + 11..].split(|c: char| c == ' ' || c == ']');
            let _validity = it.next()?;
            it.next()?.parse().ok()
        }))
    }

    /// Sets or clears \\Seen (read) or \\Flagged (starred). No other flag can be passed.
    pub fn set_flag(&mut self, uid: u32, flag: Flag, on: bool) -> io::Result<()> {
        let f = match flag {
            Flag::Seen => "\\Seen",
            Flag::Flagged => "\\Flagged",
        };
        let op = if on { "+" } else { "-" };
        self.run(&[Part::Text(&format!("UID STORE {uid} {op}FLAGS.SILENT ({f})"))]).map(|_| ())
    }

    /// Copies one mail into a label folder. With Proton Bridge this adds the label; the mail stays where it is.
    /// The gateway calls it only to label a mail the agent itself just sent.
    pub fn uid_copy(&mut self, uid: u32, to: &str) -> io::Result<()> {
        let t = quote(to)?;
        self.run(&[Part::Text(&format!("UID COPY {uid} ")), Part::Text(&t)]).map(|_| ())
    }

    /// Moves one mail to another mailbox (RFC 6851).
    pub fn uid_move(&mut self, uid: u32, to: &str) -> io::Result<()> {
        let t = quote(to)?;
        self.run(&[Part::Text(&format!("UID MOVE {uid} ")), Part::Text(&t)]).map(|_| ())
    }

    /// Takes one mail out of the selected label folder. With Proton Bridge this removes only the label: the mail
    /// stays where it is. The gateway calls it only for "Labels/..." mailboxes. UID EXPUNGE (RFC 4315) limits the
    /// expunge to this one mail.
    pub fn remove_from_label(&mut self, uid: u32) -> io::Result<()> {
        self.run(&[Part::Text(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"))])?;
        self.run(&[Part::Text(&format!("UID EXPUNGE {uid}"))]).map(|_| ())
    }

    pub fn logout(mut self) {
        let _ = self.run(&[Part::Text("LOGOUT")]);
    }

    /// Sends one command, waits for its tagged answer, returns the untagged responses.
    fn run(&mut self, parts: &[Part]) -> io::Result<Vec<Resp>> {
        self.tag += 1;
        let tag = format!("a{}", self.tag);
        let mut untagged = Vec::new();
        self.s.get_mut().write_all(tag.as_bytes())?;
        self.s.get_mut().write_all(b" ")?;
        for p in parts {
            match p {
                Part::Text(t) => self.s.get_mut().write_all(t.as_bytes())?,
                Part::Literal(bytes) => {
                    self.s.get_mut().write_all(format!("{{{}}}\r\n", bytes.len()).as_bytes())?;
                    self.s.get_mut().flush()?;
                    // Wait for the go-ahead; untagged data may come first.
                    loop {
                        let r = self.read_resp()?;
                        if r.text.starts_with('+') {
                            break;
                        }
                        if r.text.starts_with(&format!("{tag} ")) {
                            return Err(err(format!("IMAP refused: {}", r.text)));
                        }
                        untagged.push(r);
                    }
                    self.s.get_mut().write_all(bytes)?;
                }
            }
        }
        self.s.get_mut().write_all(b"\r\n")?;
        self.s.get_mut().flush()?;
        loop {
            let r = self.read_resp()?;
            if let Some(rest) = r.text.strip_prefix(&format!("{tag} ")) {
                if rest.starts_with("OK") {
                    self.last_ok = rest.to_string();
                    return Ok(untagged);
                }
                return Err(err(format!("IMAP refused: {rest}")));
            }
            untagged.push(r);
        }
    }

    /// One response: a line, plus any literals it announces and the line pieces after them.
    fn read_resp(&mut self) -> io::Result<Resp> {
        let mut text = String::new();
        let mut literals = Vec::new();
        loop {
            let line = read_line(&mut self.s)?;
            match literal_len(&line) {
                Some(n) if n <= MAX_LITERAL => {
                    let open = line.iter().rposition(|&b| b == b'{').unwrap();
                    text.push_str(&String::from_utf8_lossy(&line[..open]));
                    text.push_str("{}");
                    let mut buf = vec![0u8; n];
                    self.s.read_exact(&mut buf)?;
                    literals.push(buf);
                }
                Some(_) => return Err(err("mail too large")),
                None => {
                    text.push_str(&String::from_utf8_lossy(&line));
                    return Ok(Resp { text, literals });
                }
            }
        }
    }
}

/// "11-Dec-2026 08:19:46 +0000" to Unix seconds.
fn parse_internaldate(s: &str) -> Option<i64> {
    let mut it = s.trim().split_whitespace();
    let (date, time, zone) = (it.next()?, it.next()?, it.next()?);
    let mut d = date.split('-');
    let day: i64 = d.next()?.trim().parse().ok()?;
    let mon_name = d.next()?;
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter()
        .position(|m| m.eq_ignore_ascii_case(mon_name))? as i64
        + 1;
    let year: i64 = d.next()?.parse().ok()?;
    let mut t = time.split(':').map(|x| x.parse::<i64>().ok());
    let (h, mi, se) = (t.next()??, t.next()??, t.next()??);
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    let z: i64 = zone.get(1..)?.parse().ok()?;
    let offset = sign * ((z / 100) * 3600 + (z % 100) * 60);
    // days from civil (Howard Hinnant)
    let y = if mon <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mon + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se - offset)
}

fn after_number(text: &str, key: &str) -> Option<u32> {
    let mut from = 0;
    while let Some(i) = text[from..].find(key) {
        let at = from + i;
        // "UID " must be a whole word (not part of e.g. "XUID ").
        let ok_before = at == 0 || !text.as_bytes()[at - 1].is_ascii_alphanumeric();
        let digits: String = text[at + key.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if ok_before && !digits.is_empty() {
            return digits.parse().ok();
        }
        from = at + key.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_lengths() {
        assert_eq!(literal_len(b"* 1 FETCH (BODY[] {12}"), Some(12));
        assert_eq!(literal_len(b"{3+}"), Some(3));
        assert_eq!(literal_len(b"* OK done"), None);
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("Labels/agent").unwrap(), "\"Labels/agent\"");
        assert_eq!(quote("a\"b\\c").unwrap(), "\"a\\\"b\\\\c\"");
        assert!(quote("a\r\nb").is_err());
    }

    #[test]
    fn internaldates() {
        assert_eq!(parse_internaldate("11-Dec-2026 08:19:46 +0000"), Some(1796977186));
        assert_eq!(parse_internaldate(" 1-Jan-1970 01:00:00 +0100"), Some(0));
        assert_eq!(parse_internaldate("bad"), None);
    }

    #[test]
    fn uid_number() {
        assert_eq!(after_number("* 3 FETCH (FLAGS (\\Seen) UID 42 BODY[] {}", "UID "), Some(42));
        assert_eq!(after_number("* 3 FETCH (XUID 9 UID 7)", "UID "), Some(7));
        assert_eq!(after_number("* 3 FETCH (FLAGS ())", "UID "), None);
    }
}
