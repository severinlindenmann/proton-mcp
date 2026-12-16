//! Configuration: one TOML file, readable only by the gateway's own user.
//!
//! Secrets (the Bridge password) live in their own file next to it; clients are stored as SHA-256 hashes of their
//! tokens, so the config file itself never holds a usable credential for the MCP side.

use std::{fs, path::Path};

use serde::Deserialize;

use crate::policy::{self, Tool};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Address the MCP server listens on. Must be a loopback address.
    #[serde(default = "default_listen")]
    pub listen: String,
    pub bridge: Bridge,
    pub read: Read,
    pub drafts: Drafts,
    #[serde(default)]
    pub send: Send,
    /// Proton web address for links to mails and drafts, e.g. "https://mail.proton.me/u/0". Optional.
    #[serde(default)]
    pub web_url: Option<String>,
    /// JSONL audit log of every tool call that changes something, and every refusal.
    pub audit_log: String,
    #[serde(default)]
    pub organize: Organize,
    #[serde(default)]
    pub attachments: Attachments,
    #[serde(default)]
    pub notify: Notify,
    /// Proton calendars, read only, from their share links.
    #[serde(default, rename = "calendar")]
    pub calendars: Vec<CalendarCfg>,
    /// Time zone for calendar times and all-day events.
    #[serde(default = "default_time_zone")]
    pub time_zone: String,
    #[serde(default, rename = "client")]
    pub clients: Vec<Client>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalendarCfg {
    /// Shown to the agent, e.g. "Personal".
    pub name: String,
    /// File holding the calendar's share link (it contains the decryption key: mode 600, gateway user only).
    pub url_file: String,
}

/// What the agent may change on mail it can read. Everything is off unless listed.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Organize {
    /// mark_mail: read/unread and star/unstar.
    #[serde(default)]
    pub mark: bool,
    /// move_mail: the only folders a mail may be moved to, e.g. ["Folders/agent"].
    #[serde(default)]
    pub move_to: Vec<String>,
    /// finish_mail: take the read label (a "Labels/..." mailbox) off a mail; the mail itself stays where it is.
    #[serde(default)]
    pub remove_label: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachments {
    /// Largest attachment read_attachment returns, and largest total of attachments in one draft or mail.
    #[serde(default = "default_attach_mb")]
    pub max_mb: u32,
    /// Folders the agent may attach files from by path (absolute). Empty: attachments only as data_base64.
    #[serde(default)]
    pub folders: Vec<String>,
}

impl Default for Attachments {
    fn default() -> Self {
        Self { max_mb: default_attach_mb(), folders: Vec::new() }
    }
}

/// Checks the read mailboxes every few seconds and tells a webhook which new mail ids arrived (never content).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notify {
    #[serde(default)]
    pub webhook_url: Option<String>,
    #[serde(default)]
    pub every_seconds: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bridge {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_imap_port")]
    pub imap_port: u16,
    #[serde(default = "default_smtp_port")]
    pub smtp_port: u16,
    /// "starttls" (Bridge default), "tls", or "plain" (only for tests on loopback).
    #[serde(default = "default_security")]
    pub security: Security,
    /// The Bridge login name (usually the main address), not a secret by itself.
    pub username: String,
    /// File holding the Bridge password (one line). Mode 600, owned by the gateway user.
    pub password_file: String,
    /// SHA-256 of the Bridge certificate (hex). Required unless security = "plain".
    #[serde(default)]
    pub cert_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    Starttls,
    Tls,
    Plain,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// IMAP mailboxes the agent may read, e.g. ["Labels/agent"]. Nothing else is ever opened for reading.
    pub mailboxes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drafts {
    /// The From address of every draft. Fixed; the agent cannot choose it.
    pub from: String,
    #[serde(default)]
    pub from_name: Option<String>,
    #[serde(default = "default_drafts_mailbox")]
    pub mailbox: String,
    #[serde(default = "default_drafts_per_hour")]
    pub per_hour: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Send {
    /// Kill switch. Off means send_mail always refuses.
    #[serde(default)]
    pub enabled: bool,
    /// The only address mail is ever sent from.
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub from_name: Option<String>,
    /// Who may receive without being the sender of the mail being answered: exact addresses or "@domain".
    #[serde(default)]
    pub allow: Vec<String>,
    /// Replying to the sender of a mail in a read mailbox is allowed when true.
    #[serde(default = "default_true")]
    pub allow_reply_to_sender: bool,
    #[serde(default = "default_sends_per_hour")]
    pub per_hour: u32,
    #[serde(default = "default_max_recipients")]
    pub max_recipients: usize,
    /// After sending, find exactly that mail in this folder and give it the agent's label (the first
    /// "Labels/..." in read.mailboxes), so the agent sees its own sent mail. Empty: off.
    #[serde(default = "default_sent_mailbox")]
    pub label_sent_in: String,
}

impl Default for Send {
    fn default() -> Self {
        Self {
            enabled: false,
            from: String::new(),
            from_name: None,
            allow: Vec::new(),
            allow_reply_to_sender: true,
            per_hour: default_sends_per_hour(),
            max_recipients: default_max_recipients(),
            label_sent_in: default_sent_mailbox(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub name: String,
    /// Hex SHA-256 of the client's bearer token (`proton-mcp token <name>` prints both).
    pub token_sha256: String,
    /// The tools this client may call. Leave out send_mail for clients that must only draft.
    pub tools: Vec<Tool>,
}

fn default_listen() -> String {
    "127.0.0.1:8025".into()
}
fn default_host() -> String {
    "127.0.0.1".into()
}
fn default_imap_port() -> u16 {
    1143
}
fn default_smtp_port() -> u16 {
    1025
}
fn default_security() -> Security {
    Security::Starttls
}
fn default_drafts_mailbox() -> String {
    "Drafts".into()
}
fn default_drafts_per_hour() -> u32 {
    20
}
fn default_sends_per_hour() -> u32 {
    10
}
fn default_max_recipients() -> usize {
    10
}
fn default_time_zone() -> String {
    "Europe/Zurich".into()
}
fn default_sent_mailbox() -> String {
    "Sent".into()
}
fn default_attach_mb() -> u32 {
    15
}
fn default_true() -> bool {
    true
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let cfg: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), String> {
        let listen: std::net::SocketAddr =
            self.listen.parse().map_err(|_| format!("listen: not an address: {}", self.listen))?;
        if !listen.ip().is_loopback() {
            return Err("listen: must be a loopback address (127.0.0.1 or ::1)".into());
        }
        if let Some(w) = &self.web_url {
            if !w.starts_with("https://mail.proton.me/") || w.chars().any(|c| c.is_whitespace() || c == '"') {
                return Err("web_url: must start with https://mail.proton.me/".into());
            }
        }
        if self.read.mailboxes.is_empty() {
            return Err("read.mailboxes: name at least one mailbox, e.g. \"Labels/agent\"".into());
        }
        for m in &self.read.mailboxes {
            policy::check_mailbox_name(m).map_err(|e| format!("read.mailboxes: {e}"))?;
            if m.eq_ignore_ascii_case("INBOX") || m.eq_ignore_ascii_case(&self.drafts.mailbox) {
                return Err(format!("read.mailboxes: {m} is not allowed; use a label such as Labels/agent"));
            }
        }
        policy::check_mailbox_name(&self.drafts.mailbox).map_err(|e| format!("drafts.mailbox: {e}"))?;
        policy::parse_address(&self.drafts.from).map_err(|e| format!("drafts.from: {e}"))?;
        if self.send.enabled {
            policy::parse_address(&self.send.from).map_err(|e| format!("send.from: {e}"))?;
            if self.send.from.eq_ignore_ascii_case(&self.drafts.from) {
                return Err("send.from must differ from drafts.from: mail in the owner's name is drafts only".into());
            }
        }
        for a in &self.send.allow {
            policy::check_allow_entry(a).map_err(|e| format!("send.allow: {e}"))?;
        }
        match self.bridge.security {
            Security::Plain => {
                let ip: std::net::IpAddr = self
                    .bridge
                    .host
                    .parse()
                    .map_err(|_| "bridge.security = plain needs a loopback IP as bridge.host".to_string())?;
                if !ip.is_loopback() {
                    return Err("bridge.security = plain is only allowed on loopback".into());
                }
            }
            _ => {
                let pin = self.bridge.cert_sha256.as_deref().unwrap_or("");
                if pin.len() != 64 || hex::decode(pin).is_err() {
                    return Err("bridge.cert_sha256: give the SHA-256 of the Bridge certificate (64 hex chars)".into());
                }
            }
        }
        for m in &self.organize.move_to {
            policy::check_mailbox_name(m).map_err(|e| format!("organize.move_to: {e}"))?;
            let l = m.to_ascii_lowercase();
            if ["trash", "spam", "drafts", "sent", "all mail", "outbox"].contains(&l.as_str()) {
                return Err(format!("organize.move_to: {m} is not allowed (no deleting, no sending through folders)"));
            }
        }
        if self.attachments.max_mb == 0 || self.attachments.max_mb > 25 {
            return Err("attachments.max_mb: 1 to 25 (Proton's limit)".into());
        }
        // The gateway's own files (Bridge password, calendar links, audit log) must never be attachable.
        let own: Vec<&str> = [self.bridge.password_file.as_str(), self.audit_log.as_str()]
            .into_iter()
            .chain(self.calendars.iter().map(|c| c.url_file.as_str()))
            .collect();
        for f in &self.attachments.folders {
            let p = Path::new(f);
            if !p.is_absolute() || p.parent().is_none() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                return Err(format!("attachments.folders: {f} must be an absolute folder below /, without .."));
            }
            if own.iter().any(|o| Path::new(o).starts_with(p)) {
                return Err(format!("attachments.folders: {f} holds the gateway's own files"));
            }
        }
        if let Some(u) = &self.notify.webhook_url {
            if !u.starts_with("https://") || u.chars().any(char::is_whitespace) {
                return Err("notify.webhook_url: must be an https:// address".into());
            }
            if self.notify.every_seconds.unwrap_or(60) < 15 {
                return Err("notify.every_seconds: at least 15".into());
            }
        }
        if self.time_zone.parse::<chrono_tz::Tz>().is_err() {
            return Err(format!("time_zone: unknown zone {}", self.time_zone));
        }
        let mut cal_names = std::collections::HashSet::new();
        for c in &self.calendars {
            if c.name.trim().is_empty() || c.name.len() > 60 || c.name.chars().any(char::is_control) {
                return Err("calendar: give each calendar a short name".into());
            }
            if !cal_names.insert(c.name.to_lowercase()) {
                return Err(format!("calendar {}: name used twice", c.name));
            }
        }
        let mut names = std::collections::HashSet::new();
        for c in &self.clients {
            if !names.insert(c.name.as_str()) {
                return Err(format!("client {}: name used twice", c.name));
            }
            if c.token_sha256.len() != 64 || hex::decode(&c.token_sha256).is_err() {
                return Err(format!("client {}: token_sha256 must be 64 hex chars", c.name));
            }
            if c.tools.contains(&Tool::SendMail) && !self.send.enabled {
                return Err(format!("client {}: send_mail listed but send.enabled is false", c.name));
            }
            if c.tools.contains(&Tool::ListEvents) && self.calendars.is_empty() {
                return Err(format!("client {}: list_events listed but no [[calendar]] is set", c.name));
            }
            if c.tools.contains(&Tool::MarkMail) && !self.organize.mark {
                return Err(format!("client {}: mark_mail listed but organize.mark is false", c.name));
            }
            if c.tools.contains(&Tool::MoveMail) && self.organize.move_to.is_empty() {
                return Err(format!("client {}: move_mail listed but organize.move_to is empty", c.name));
            }
            if c.tools.contains(&Tool::FinishMail) && !self.organize.remove_label {
                return Err(format!("client {}: finish_mail listed but organize.remove_label is false", c.name));
            }
        }
        Ok(())
    }

    pub fn bridge_password(&self) -> Result<String, String> {
        let p = fs::read_to_string(&self.bridge.password_file)
            .map_err(|e| format!("cannot read bridge.password_file: {e}"))?;
        let p = p.trim_end_matches(['\r', '\n']).to_string();
        if p.is_empty() {
            return Err("bridge.password_file is empty".into());
        }
        Ok(p)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn sample() -> Config {
        toml::from_str(SAMPLE).unwrap()
    }

    pub const SAMPLE: &str = r#"
audit_log = "/tmp/audit.jsonl"
[bridge]
username = "owner@example.com"
password_file = "/tmp/pw"
cert_sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
[read]
mailboxes = ["Labels/agent"]
[drafts]
from = "owner@example.com"
[send]
enabled = true
from = "agent@example.com"
allow = ["friend@example.org", "@example.net"]
[[client]]
name = "claude"
token_sha256 = "1111111111111111111111111111111111111111111111111111111111111111"
tools = ["list_mail", "search_mail", "read_mail", "create_draft", "send_mail"]
"#;

    #[test]
    fn sample_is_valid() {
        sample().validate().unwrap();
    }

    #[test]
    fn send_from_owner_is_refused() {
        let mut c = sample();
        c.send.from = "OWNER@example.com".into();
        assert!(c.validate().unwrap_err().contains("drafts only"));
    }

    #[test]
    fn inbox_and_drafts_cannot_be_read() {
        for m in ["INBOX", "Drafts"] {
            let mut c = sample();
            c.read.mailboxes = vec![m.into()];
            assert!(c.validate().is_err(), "{m}");
        }
    }

    #[test]
    fn listen_must_be_loopback() {
        let mut c = sample();
        c.listen = "0.0.0.0:8025".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn plain_only_on_loopback_and_pin_needed_otherwise() {
        let mut c = sample();
        c.bridge.cert_sha256 = None;
        assert!(c.validate().is_err());
        c.bridge.security = Security::Plain;
        c.validate().unwrap();
        c.bridge.host = "10.0.0.5".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn send_tool_needs_send_enabled() {
        let mut c = sample();
        c.send.enabled = false;
        assert!(c.validate().unwrap_err().contains("send_mail"));
    }

    #[test]
    fn organize_rules() {
        let mut c = sample();
        c.organize.move_to = vec!["Trash".into()];
        assert!(c.validate().is_err());
        c.organize.move_to = vec!["Folders/agent".into()];
        c.validate().unwrap();
        c.clients[0].tools.push(Tool::MarkMail);
        assert!(c.validate().unwrap_err().contains("organize.mark"));
        c.organize.mark = true;
        c.validate().unwrap();
        c.notify.webhook_url = Some("http://insecure".into());
        assert!(c.validate().is_err());
    }

    #[test]
    fn attachment_folders_are_checked() {
        let mut c = sample();
        c.attachments.folders = vec!["/Users/Shared/outbox".into()];
        c.validate().unwrap();
        for bad in ["outbox", "/", "/Users/Shared/../x", "/tmp"] {
            c.attachments.folders = vec![bad.into()];
            assert!(c.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn unknown_keys_are_refused() {
        let bad = SAMPLE.replace("[read]", "[read]\nextra = 1");
        assert!(toml::from_str::<Config>(&bad).is_err());
    }
}
