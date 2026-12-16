//! The rules, as plain functions with no I/O, so every one of them is unit-tested.

use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Every tool that exists. A client may call only the ones listed for it in the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    ListMail,
    SearchMail,
    ReadMail,
    CreateDraft,
    SendMail,
    ReadAttachment,
    MarkMail,
    MoveMail,
    FinishMail,
    ListEvents,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::ListMail => "list_mail",
            Tool::SearchMail => "search_mail",
            Tool::ReadMail => "read_mail",
            Tool::CreateDraft => "create_draft",
            Tool::SendMail => "send_mail",
            Tool::ReadAttachment => "read_attachment",
            Tool::MarkMail => "mark_mail",
            Tool::MoveMail => "move_mail",
            Tool::FinishMail => "finish_mail",
            Tool::ListEvents => "list_events",
        }
    }
}

pub const MAX_SUBJECT: usize = 300;
pub const MAX_BODY: usize = 20_000;
pub const MAX_SEARCH: usize = 200;
pub const MAX_LIST: u32 = 50;

/// A plain address `local@domain`, lower-cased. No display names, no comments, no groups, no CR/LF.
pub fn parse_address(s: &str) -> Result<String, String> {
    let a = s.trim();
    if a.is_empty() || a.len() > 254 {
        return Err(format!("not an e-mail address: {s:?}"));
    }
    if a.chars().any(|c| c.is_whitespace() || c.is_control() || "<>()[],;:\"\\".contains(c)) {
        return Err(format!("not a plain e-mail address: {s:?}"));
    }
    let (local, domain) = a.rsplit_once('@').ok_or_else(|| format!("not an e-mail address: {s:?}"))?;
    if local.is_empty() || local.contains('@') || domain.len() < 3 || !domain.contains('.') {
        return Err(format!("not an e-mail address: {s:?}"));
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") || local.starts_with('.') {
        return Err(format!("not an e-mail address: {s:?}"));
    }
    if !domain.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err(format!("domain must be plain ASCII: {s:?}"));
    }
    Ok(a.to_ascii_lowercase())
}

/// An allow entry: an exact address, "@domain" for a whole domain (no subdomains), or "*" for everyone.
pub fn check_allow_entry(s: &str) -> Result<(), String> {
    if s == "*" {
        return Ok(());
    }
    match s.strip_prefix('@') {
        Some(d) => parse_address(&format!("x@{d}")).map(|_| ()),
        None => parse_address(s).map(|_| ()),
    }
}

/// Mailbox names are ASCII (Bridge labels like "Labels/agent"); nothing that needs IMAP quoting tricks.
pub fn check_mailbox_name(s: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > 200 {
        return Err("empty or too long mailbox name".into());
    }
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || " /-_.".contains(c)) {
        return Err(format!("mailbox name may hold only letters, digits, space and / - _ . : {s:?}"));
    }
    Ok(())
}

/// Removes CR, LF and other control characters from a one-line header value, and caps its length.
pub fn clean_line(s: &str, max: usize) -> String {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(max).collect()
}

/// A mail as the agent sees it: which read mailbox, which UIDVALIDITY, which UID. "0.1712345.42".
/// The UIDVALIDITY makes an id from before a Bridge resync stale instead of pointing at another mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailId {
    pub mailbox: usize,
    pub validity: u32,
    pub uid: u32,
}

impl MailId {
    pub fn parse(s: &str, mailboxes: usize) -> Result<Self, String> {
        let bad = || format!("unknown mail id {s:?}; list the mail again");
        let mut it = s.trim().split('.');
        let (Some(a), Some(b), Some(c), None) = (it.next(), it.next(), it.next(), it.next()) else {
            return Err(bad());
        };
        let mailbox: usize = a.parse().map_err(|_| bad())?;
        let validity: u32 = b.parse().map_err(|_| bad())?;
        let uid: u32 = c.parse().map_err(|_| bad())?;
        if mailbox >= mailboxes || uid == 0 {
            return Err(bad());
        }
        Ok(Self { mailbox, validity, uid })
    }
}

impl std::fmt::Display for MailId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.mailbox, self.validity, self.uid)
    }
}

/// Decides whether `send_mail` may go to these recipients.
/// `reply_sender` is the From/Reply-To of the mail being answered, when the agent answers one from a read mailbox.
pub fn check_send_recipients(
    recipients: &[String],
    allow: &[String],
    reply_sender: &[String],
    allow_reply_to_sender: bool,
    max: usize,
) -> Result<(), String> {
    if recipients.is_empty() {
        return Err("no recipient".into());
    }
    if recipients.len() > max {
        return Err(format!("at most {max} recipients"));
    }
    for r in recipients {
        let ok_reply = allow_reply_to_sender && reply_sender.iter().any(|s| s == r);
        let ok_allow = allow.iter().any(|a| a == "*" || match a.strip_prefix('@') {
            Some(d) => r.rsplit_once('@').is_some_and(|(_, rd)| rd.eq_ignore_ascii_case(d)),
            None => a.eq_ignore_ascii_case(r),
        });
        if !ok_reply && !ok_allow {
            return Err(format!(
                "{r} is not allowed: send only answers the sender of a mail you read, or goes to the allowed list. \
                 Make a draft instead; the owner reviews it."
            ));
        }
    }
    Ok(())
}

/// File types that are never attached: programs and scripts.
const BLOCKED_EXT: &[&str] = &[
    "exe", "com", "bat", "cmd", "scr", "pif", "msi", "msp", "dll", "cpl", "jar", "js", "jse", "vbs", "vbe", "wsf",
    "wsh", "ps1", "psm1", "sh", "bash", "zsh", "command", "app", "pkg", "dmg", "apk", "lnk", "reg", "hta", "iso",
    "img", "vhd", "scpt", "applescript", "workflow", "py", "pl", "rb", "php",
];

/// An attachment name the agent may use: a plain file name, not a program.
pub fn check_attachment_name(name: &str) -> Result<String, String> {
    let n = clean_line(name, 120);
    if n.is_empty() || n.contains('/') || n.contains('\\') || n.starts_with('.') {
        return Err(format!("not a plain file name: {name:?}"));
    }
    let ext = n.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if BLOCKED_EXT.contains(&ext.as_str()) {
        return Err(format!("{n}: programs and scripts cannot be attached"));
    }
    Ok(n)
}

/// A content type for a file name, from its extension.
pub fn content_type_for(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("txt") => "text/plain",
        Some("md") => "text/markdown",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("html" | "htm") => "text/html",
        Some("ics") => "text/calendar",
        Some("zip") => "application/zip",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

/// Sliding one-hour window.
pub struct RateLimit {
    per_hour: u32,
    window: Duration,
    hits: Mutex<VecDeque<Instant>>,
}

impl RateLimit {
    pub fn per_hour(n: u32) -> Self {
        Self { per_hour: n, window: Duration::from_secs(3600), hits: Mutex::new(VecDeque::new()) }
    }

    #[cfg(test)]
    fn with_window(n: u32, window: Duration) -> Self {
        Self { per_hour: n, window, hits: Mutex::new(VecDeque::new()) }
    }

    /// Takes one slot, or says how long to wait.
    pub fn take(&self) -> Result<(), String> {
        let now = Instant::now();
        let mut hits = self.hits.lock().unwrap();
        while hits.front().is_some_and(|t| now.duration_since(*t) >= self.window) {
            hits.pop_front();
        }
        if hits.len() as u32 >= self.per_hour {
            let wait = self.window.saturating_sub(now.duration_since(*hits.front().unwrap()));
            return Err(format!("limit of {} an hour reached; try again in {} minutes", self.per_hour, wait.as_secs() / 60 + 1));
        }
        hits.push_back(now);
        Ok(())
    }
}

pub fn token_sha256(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Compares two equal-length hex digests without an early exit.
pub fn same_digest(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(parse_address(" Agent@Example.COM ").unwrap(), "agent@example.com");
        for bad in [
            "",
            "a",
            "a@b",
            "a@@b.c",
            "Name <a@b.c>",
            "a@b.c\r\nBcc: x@y.z",
            "a b@c.d",
            "a@b.c,d@e.f",
            "a@-.",
            "a@b..c",
            "a@bü.c",
            "\"q\"@b.c",
        ] {
            assert!(parse_address(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn allow_entries() {
        check_allow_entry("@example.org").unwrap();
        check_allow_entry("x@example.org").unwrap();
        assert!(check_allow_entry("@").is_err());
        assert!(check_allow_entry("example.org").is_err());
        check_allow_entry("*").unwrap();
        assert!(check_allow_entry("**").is_err());
    }

    #[test]
    fn mailbox_names() {
        check_mailbox_name("Labels/agent").unwrap();
        check_mailbox_name("Folders/Agent Mail").unwrap();
        for bad in ["", "a\"b", "a\r\nb", "a{3}", "Lab*", "x%"] {
            assert!(check_mailbox_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn lines_lose_control_chars() {
        assert_eq!(clean_line("Hi\r\nBcc: evil@x.y", 300), "Hi Bcc: evil@x.y");
        assert_eq!(clean_line("abcdef", 3), "abc");
    }

    #[test]
    fn mail_ids() {
        let id = MailId::parse("1.77.42", 2).unwrap();
        assert_eq!(id, MailId { mailbox: 1, validity: 77, uid: 42 });
        assert_eq!(id.to_string(), "1.77.42");
        for bad in ["2.77.42", "0.77.0", "0.77", "0.77.42.1", "x.1.2", "-1.1.1", ""] {
            assert!(MailId::parse(bad, 2).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn send_rules() {
        let allow = vec!["friend@example.org".to_string(), "@example.net".to_string()];
        let sender = vec!["writer@else.com".to_string()];
        let ok = |r: &[&str], rs: &[String], reply: bool| {
            let r: Vec<String> = r.iter().map(|s| s.to_string()).collect();
            check_send_recipients(&r, &allow, rs, reply, 3)
        };
        ok(&["friend@example.org"], &[], true).unwrap();
        ok(&["anyone@example.net"], &[], true).unwrap();
        ok(&["writer@else.com"], &sender, true).unwrap();
        assert!(ok(&["writer@else.com"], &sender, false).is_err());
        assert!(ok(&["writer@else.com"], &[], true).is_err());
        assert!(ok(&["x@sub.example.net"], &[], true).is_err());
        assert!(ok(&["stranger@evil.com"], &sender, true).is_err());
        assert!(ok(&["friend@example.org", "stranger@evil.com"], &[], true).is_err());
        assert!(ok(&[], &[], true).is_err());
        assert!(ok(&["a@example.net", "b@example.net", "c@example.net", "d@example.net"], &[], true).is_err());
    }

    #[test]
    fn send_rules_everyone() {
        let allow = vec!["*".to_string()];
        let ok = |r: &[&str]| {
            let r: Vec<String> = r.iter().map(|s| s.to_string()).collect();
            check_send_recipients(&r, &allow, &[], false, 3)
        };
        ok(&["stranger@evil.com"]).unwrap();
        ok(&["a@x.org", "b@y.org", "c@z.org"]).unwrap();
        assert!(ok(&[]).is_err());
        assert!(ok(&["a@x.org", "b@x.org", "c@x.org", "d@x.org"]).is_err());
    }

    #[test]
    fn attachment_names() {
        assert_eq!(check_attachment_name("Report 2026.pdf").unwrap(), "Report 2026.pdf");
        for bad in ["run.exe", "x.SH", "a/b.pdf", "../x.txt", ".hidden", "", "Install.app", "evil.js"] {
            assert!(check_attachment_name(bad).is_err(), "{bad:?}");
        }
        assert_eq!(content_type_for("a.PNG"), "image/png");
        assert_eq!(content_type_for("a.unknown"), "application/octet-stream");
    }

    #[test]
    fn rate_limit() {
        let r = RateLimit::with_window(2, Duration::from_millis(50));
        r.take().unwrap();
        r.take().unwrap();
        assert!(r.take().is_err());
        std::thread::sleep(Duration::from_millis(60));
        r.take().unwrap();
    }

    #[test]
    fn digests() {
        let d = token_sha256("abc");
        assert_eq!(d, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(same_digest(&d, &token_sha256("abc")));
        assert!(!same_digest(&d, &token_sha256("abd")));
        assert!(!same_digest(&d, "short"));
    }
}
