//! The core: every tool goes through here, whatever the front end. Blocking code; the MCP layer runs it on a
//! blocking thread. A new Bridge connection per call keeps it simple and survives Bridge restarts.

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::Engine;
use serde::Serialize;
use serde_json::json;

use crate::{
    config::Config,
    imap::{Flag, Imap, Search},
    mail::{self, Mail, Outgoing, Summary},
    policy::{self, MailId, RateLimit, Tool, MAX_LIST, MAX_SEARCH},
    smtp,
};

pub struct Gateway {
    pub cfg: Config,
    /// Calendar ICS text per calendar name, with the time it was fetched (kept 5 minutes).
    cal_cache: Mutex<std::collections::HashMap<String, (std::time::Instant, String)>>,
    drafts: RateLimit,
    sends: RateLimit,
    audit: Mutex<()>,
}

#[derive(Debug, Serialize)]
pub struct MailboxInfo {
    pub index: usize,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct ListResult {
    pub mailbox: MailboxInfo,
    pub mails: Vec<Summary>,
    /// Pass as `before` to get the next older page; absent when there is nothing older.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct DraftResult {
    pub saved: bool,
    /// Opens the draft in Proton's web app (when web_url is configured and Bridge reports it in time).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub note: &'static str,
}

#[derive(Debug, Serialize)]
pub struct SendResult {
    pub sent: bool,
    /// Whether the sent mail got the agent's label (so list_mail shows it).
    pub labelled: bool,
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
}

pub struct DraftRequest {
    pub reply_to_id: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: Option<String>,
    pub body: String,
    pub format: BodyFormat,
    pub attachments: Vec<AttachmentIn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BodyFormat {
    #[default]
    Text,
    /// Markdown, rendered to HTML by proton-mcp.
    Markdown,
    /// HTML from the agent, cleaned before it is used.
    Html,
}

/// One attachment: its content as data_base64, or a path to a file in one of attachments.folders.
pub struct AttachmentIn {
    /// Needed with data_base64; with a path the file's own name is used when left out.
    pub name: Option<String>,
    pub content_type: Option<String>,
    pub data_base64: Option<String>,
    pub path: Option<String>,
}

/// An attachment as read_attachment returns it.
pub struct AttachmentOut {
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Serialize)]
pub struct Changed {
    pub done: bool,
    pub id: String,
    pub what: String,
}

pub type SendRequest = DraftRequest;

/// A unique Message-ID on the sender's domain.
fn new_message_id(from: &str) -> String {
    let mut r = [0u8; 16];
    let _ = getrandom::fill(&mut r);
    let domain = from.rsplit_once('@').map(|(_, d)| d).unwrap_or("proton-mcp.local");
    format!("{}.proton-mcp@{domain}", hex::encode(r))
}

impl Gateway {
    pub fn new(cfg: Config) -> Self {
        Self {
            drafts: RateLimit::per_hour(cfg.drafts.per_hour),
            sends: RateLimit::per_hour(cfg.send.per_hour),
            cfg,
            cal_cache: Mutex::new(std::collections::HashMap::new()),
            audit: Mutex::new(()),
        }
    }

    /// Events of the configured calendars between `from` (a date, default today) and `days` later.
    pub async fn list_events(&self, client: &str, from: Option<&str>, days: Option<i64>, calendar: Option<&str>) -> Result<Vec<crate::calendar::Event>, String> {
        use chrono::{NaiveDate, TimeZone};
        self.allowed(client, Tool::ListEvents)?;
        let zone: chrono_tz::Tz = self.cfg.time_zone.parse().map_err(|_| "bad time_zone".to_string())?;
        let days = days.unwrap_or(7).clamp(1, crate::calendar::MAX_DAYS);
        let day = match from {
            Some(d) => NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").map_err(|_| "from: use YYYY-MM-DD".to_string())?,
            None => chrono::Utc::now().with_timezone(&zone).date_naive(),
        };
        let start = zone
            .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap())
            .earliest()
            .ok_or("bad date")?
            .with_timezone(&chrono::Utc);
        let end = start + chrono::Duration::days(days);
        let wanted: Vec<_> = self
            .cfg
            .calendars
            .iter()
            .filter(|c| calendar.is_none_or(|n| n.eq_ignore_ascii_case(&c.name)))
            .collect();
        if wanted.is_empty() {
            return Err(format!(
                "no such calendar; there are: {}",
                self.cfg.calendars.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        let mut out = Vec::new();
        for c in wanted {
            let ics = self.fetch_calendar(c).await?;
            out.extend(crate::calendar::events_between(&c.name, &ics, start, end, zone));
        }
        out.sort_by(|a, b| a.sort.cmp(&b.sort));
        out.truncate(crate::calendar::MAX_EVENTS);
        self.log(client, Tool::ListEvents, json!({"from": day.to_string(), "days": days, "events": out.len()}));
        Ok(out)
    }

    #[cfg(test)]
    pub fn cache_calendar(&self, name: &str, ics: &str) {
        self.cal_cache.lock().unwrap().insert(name.to_string(), (std::time::Instant::now(), ics.to_string()));
    }

    async fn fetch_calendar(&self, c: &crate::config::CalendarCfg) -> Result<String, String> {
        if let Some((at, text)) = self.cal_cache.lock().unwrap().get(&c.name) {
            if at.elapsed() < std::time::Duration::from_secs(300) {
                return Ok(text.clone());
            }
        }
        let url = std::fs::read_to_string(&c.url_file)
            .map_err(|_| format!("calendar {}: its link file cannot be read", c.name))?;
        let url = url.trim().to_string();
        crate::calendar::check_link(&url)?;
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        // Errors never repeat the link: it holds the calendar's key.
        let resp = http.get(&url).send().await.map_err(|_| format!("calendar {}: Proton did not answer", c.name))?;
        if !resp.status().is_success() {
            return Err(format!("calendar {}: Proton answered {} (link deleted?)", c.name, resp.status().as_u16()));
        }
        let bytes = resp.bytes().await.map_err(|_| format!("calendar {}: download failed", c.name))?;
        if bytes.len() > 20 * 1024 * 1024 {
            return Err(format!("calendar {}: too large", c.name));
        }
        let text = String::from_utf8_lossy(&bytes).to_string();
        if !text.contains("BEGIN:VCALENDAR") {
            return Err(format!("calendar {}: the link did not return a calendar", c.name));
        }
        self.cal_cache.lock().unwrap().insert(c.name.clone(), (std::time::Instant::now(), text.clone()));
        Ok(text)
    }

    pub fn mailboxes(&self) -> Vec<MailboxInfo> {
        self.cfg.read.mailboxes.iter().enumerate().map(|(index, name)| MailboxInfo { index, name: name.clone() }).collect()
    }

    /// Whether this client may call this tool. Checked before anything else.
    pub fn allowed(&self, client: &str, tool: Tool) -> Result<(), String> {
        let ok = self.cfg.clients.iter().any(|c| c.name == client && c.tools.contains(&tool));
        if ok {
            Ok(())
        } else {
            self.log(client, tool, json!({"refused": "tool not allowed for this client"}));
            Err(format!("{} is not allowed for this client", tool.name()))
        }
    }

    pub fn log(&self, client: &str, tool: Tool, detail: serde_json::Value) {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let line = json!({"ts": ts, "client": client, "tool": tool.name(), "detail": detail});
        let _g = self.audit.lock().unwrap();
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.cfg.audit_log) {
            let _ = writeln!(f, "{line}");
        }
    }

    fn imap(&self) -> Result<Imap, String> {
        let pw = self.cfg.bridge_password()?;
        Imap::connect(&self.cfg.bridge, &pw).map_err(|e| format!("Bridge is not reachable: {e}"))
    }

    fn mailbox(&self, index: usize) -> Result<&str, String> {
        self.cfg
            .read
            .mailboxes
            .get(index)
            .map(String::as_str)
            .ok_or_else(|| format!("mailbox {index} does not exist; see the mailboxes list"))
    }

    pub fn list(&self, client: &str, mailbox: usize, unread_only: bool, limit: u32, before: Option<u32>) -> Result<ListResult, String> {
        self.allowed(client, Tool::ListMail)?;
        let name = self.mailbox(mailbox)?.to_string();
        let mut imap = self.imap()?;
        let res = (|| {
            let validity = imap.examine(&name).map_err(|e| e.to_string())?;
            let what = if unread_only { Search::Unseen } else { Search::All };
            let uids = imap.uid_search(&what).map_err(|e| e.to_string())?;
            self.page(&mut imap, mailbox, &name, validity, uids, limit, before)
        })();
        imap.logout();
        self.log(client, Tool::ListMail, json!({"mailbox": name, "ok": res.is_ok()}));
        res
    }

    pub fn search(&self, client: &str, mailbox: usize, words: &str, limit: u32) -> Result<ListResult, String> {
        self.allowed(client, Tool::SearchMail)?;
        let words = policy::clean_line(words, MAX_SEARCH);
        if words.is_empty() {
            return Err("say what to look for".into());
        }
        let name = self.mailbox(mailbox)?.to_string();
        let mut imap = self.imap()?;
        let res = (|| {
            let validity = imap.examine(&name).map_err(|e| e.to_string())?;
            let uids = imap.uid_search(&Search::Text(words.clone())).map_err(|e| e.to_string())?;
            self.page(&mut imap, mailbox, &name, validity, uids, limit, None)
        })();
        imap.logout();
        self.log(client, Tool::SearchMail, json!({"mailbox": name, "ok": res.is_ok()}));
        res
    }

    #[allow(clippy::too_many_arguments)]
    fn page(
        &self,
        imap: &mut Imap,
        mailbox: usize,
        name: &str,
        validity: u32,
        mut uids: Vec<u32>,
        limit: u32,
        before: Option<u32>,
    ) -> Result<ListResult, String> {
        let limit = limit.clamp(1, MAX_LIST) as usize;
        // Newest first by the time Proton received the mail (Bridge's UIDs follow its sync order, not the date).
        let mut dated = imap.fetch_dates(&uids).map_err(|e| e.to_string())?;
        dated.retain(|(u, _)| uids.contains(u));
        dated.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
        uids = dated.into_iter().map(|(u, _)| u).collect();
        if let Some(b) = before {
            match uids.iter().position(|u| *u == b) {
                Some(i) => uids.drain(..=i).for_each(drop),
                None => return Err("that page marker is no longer valid; list again from the start".into()),
            }
        }
        let more = uids.len() > limit;
        uids.truncate(limit);
        let got = imap.fetch_headers(&uids).map_err(|e| e.to_string())?;
        let web = self.cfg.web_url.as_deref();
        let mails = uids
            .iter()
            .filter_map(|u| got.iter().find(|f| f.uid == *u))
            .map(|f| {
                let mut s = mail::summary(MailId { mailbox, validity, uid: f.uid }.to_string(), &f.data, f.seen);
                s.link = mail::web_link(web, "all-mail", &f.data);
                s
            })
            .collect();
        Ok(ListResult {
            mailbox: MailboxInfo { index: mailbox, name: name.to_string() },
            mails,
            before: if more { uids.last().copied() } else { None },
        })
    }

    /// Fetches one mail from a read mailbox. Stale or foreign ids are refused.
    fn fetch(&self, imap: &mut Imap, id: &str) -> Result<Mail, String> {
        let mid = MailId::parse(id, self.cfg.read.mailboxes.len())?;
        let name = self.mailbox(mid.mailbox)?;
        let validity = imap.examine(name).map_err(|e| e.to_string())?;
        if validity != mid.validity {
            return Err("this mail id is from before Bridge rebuilt its cache; list the mail again".into());
        }
        let f = imap.fetch_full(mid.uid).map_err(|e| e.to_string())?.ok_or("no such mail (it may have left the label)")?;
        let mut m = mail::full(mid.to_string(), &f.data).ok_or_else(|| "the mail could not be read".to_string())?;
        m.link = mail::web_link(self.cfg.web_url.as_deref(), "all-mail", &f.data);
        Ok(m)
    }

    /// For the new-mail notification: UIDVALIDITY and UIDs of every read mailbox.
    pub fn snapshot(&self) -> Result<crate::notify::Snapshot, String> {
        let mut imap = self.imap()?;
        let res = (|| {
            let mut out = crate::notify::Snapshot::new();
            for (i, name) in self.cfg.read.mailboxes.iter().enumerate() {
                let v = imap.examine(name).map_err(|e| e.to_string())?;
                let uids = imap.uid_search(&Search::All).map_err(|e| e.to_string())?;
                out.insert(i, (v, uids.into_iter().collect()));
            }
            Ok(out)
        })();
        imap.logout();
        res
    }

    /// Proton's own id of each of these mails (it stays the same when Bridge renumbers a mailbox), or None
    /// when the mailbox got a new UIDVALIDITY in the meantime.
    pub fn proton_ids(&self, mailbox: usize, validity: u32, uids: &[u32]) -> Result<Option<Vec<(u32, Option<String>)>>, String> {
        let name = self.mailbox(mailbox)?.to_string();
        let mut imap = self.imap()?;
        let res = (|| {
            if imap.examine(&name).map_err(|e| e.to_string())? != validity {
                return Ok(None);
            }
            let mut out = Vec::new();
            for chunk in uids.chunks(200) {
                let got = imap.fetch_header_fields_many(chunk, "X-PM-INTERNAL-ID").map_err(|e| e.to_string())?;
                let by_uid: HashMap<u32, Option<String>> = got.into_iter().map(|f| (f.uid, mail::proton_id(&f.data))).collect();
                out.extend(chunk.iter().map(|u| (*u, by_uid.get(u).cloned().flatten())));
            }
            Ok(Some(out))
        })();
        imap.logout();
        res
    }

    pub fn read(&self, client: &str, id: &str) -> Result<Mail, String> {
        self.allowed(client, Tool::ReadMail)?;
        let mut imap = self.imap()?;
        let res = self.fetch(&mut imap, id);
        imap.logout();
        self.log(client, Tool::ReadMail, json!({"id": id, "ok": res.is_ok()}));
        res
    }

    fn addresses(list: &[String]) -> Result<Vec<String>, String> {
        list.iter().map(|a| policy::parse_address(a)).collect()
    }

    fn subject_and_body(req: &DraftRequest, orig: Option<&Mail>) -> Result<(String, String), String> {
        let subject = match (&req.subject, orig) {
            (Some(s), _) if !s.trim().is_empty() => policy::clean_line(s, policy::MAX_SUBJECT),
            (_, Some(o)) => mail::reply_subject(&o.subject),
            _ => return Err("give a subject".into()),
        };
        if req.body.trim().is_empty() {
            return Err("the text is empty".into());
        }
        if req.body.chars().count() > policy::MAX_BODY {
            return Err(format!("the text can be at most {} characters", policy::MAX_BODY));
        }
        Ok((subject, req.body.clone()))
    }

    /// Text body, optional HTML body and decoded attachments, within the limits.
    fn prepare(&self, req: &DraftRequest) -> Result<(String, Option<String>, Vec<mail::OutAttachment>), String> {
        let (text, html) = match req.format {
            BodyFormat::Text => (req.body.clone(), None),
            BodyFormat::Markdown => (req.body.clone(), Some(mail::markdown_to_html(&req.body))),
            BodyFormat::Html => {
                let h = mail::clean_html(&req.body);
                (mail_parser::decoders::html::html_to_text(&h), Some(h))
            }
        };
        if req.attachments.len() > 20 {
            return Err("at most 20 attachments".into());
        }
        let max = self.cfg.attachments.max_mb as usize * 1024 * 1024;
        let mut total = 0usize;
        let mut out = Vec::new();
        for a in &req.attachments {
            let (name, data) = match (&a.data_base64, &a.path) {
                (Some(b64), None) => {
                    let name = policy::check_attachment_name(a.name.as_deref().unwrap_or(""))?;
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(b64.trim())
                        .map_err(|_| format!("{name}: data_base64 is not base64"))?;
                    (name, data)
                }
                (None, Some(path)) => {
                    let (file, data) = self.read_allowed_file(path, max - total)?;
                    (policy::check_attachment_name(a.name.as_deref().unwrap_or(&file))?, data)
                }
                _ => return Err("give each attachment either data_base64 or path".into()),
            };
            if out.iter().any(|o: &mail::OutAttachment| o.name == name) {
                return Err(format!("{name}: two attachments with the same name"));
            }
            total += data.len();
            if total > max {
                return Err(format!("attachments are larger than {} MB together", self.cfg.attachments.max_mb));
            }
            let ct = match &a.content_type {
                Some(c) if !c.trim().is_empty() => policy::clean_line(c, 100).to_ascii_lowercase(),
                _ => policy::content_type_for(&name).to_string(),
            };
            if !ct.contains('/') || ["javascript", "x-sh", "x-msdownload", "x-executable", "x-mach-binary", "x-apple-diskimage"].iter().any(|b| ct.contains(b)) {
                return Err(format!("{name}: content type {ct} is not allowed"));
            }
            out.push(mail::OutAttachment { name, content_type: ct, data });
        }
        if let Some(h) = &html {
            for c in mail::cids(h) {
                if !out.iter().any(|o| o.name == c) {
                    return Err(format!("the HTML shows cid:{c}, but no attachment has that name"));
                }
            }
        }
        Ok((text, html, out))
    }

    /// The attachment paths of a request, for the audit log.
    fn paths(req: &DraftRequest) -> Vec<&str> {
        req.attachments.iter().filter_map(|a| a.path.as_deref()).collect()
    }

    /// A regular file inside one of attachments.folders (after resolving links), at most `room` bytes.
    /// Returns its file name and content.
    fn read_allowed_file(&self, path: &str, room: usize) -> Result<(String, Vec<u8>), String> {
        let refused = || format!("{path}: not a file in the folders attachments may come from");
        if !Path::new(path).is_absolute() {
            return Err(format!("{path}: give an absolute path"));
        }
        let real = fs::canonicalize(path).map_err(|_| refused())?;
        let inside = self
            .cfg
            .attachments
            .folders
            .iter()
            .filter_map(|f| fs::canonicalize(f).ok())
            .any(|f| real.starts_with(&f) && real != f);
        let own = [&self.cfg.bridge.password_file, &self.cfg.audit_log]
            .into_iter()
            .chain(self.cfg.calendars.iter().map(|c| &c.url_file))
            .filter_map(|o| fs::canonicalize(o).ok())
            .any(|o| o == real);
        if !inside || own {
            return Err(refused());
        }
        let file = real.file_name().and_then(|n| n.to_str()).ok_or_else(refused)?.to_string();
        let mut f = fs::File::open(&real).map_err(|e| format!("{file}: cannot read it: {e}"))?;
        let meta = f.metadata().map_err(|e| format!("{file}: {e}"))?;
        if !meta.is_file() {
            return Err(refused());
        }
        if meta.len() as usize > room {
            return Err(format!("attachments are larger than {} MB together", self.cfg.attachments.max_mb));
        }
        let mut data = Vec::new();
        Read::by_ref(&mut f).take(room as u64 + 1).read_to_end(&mut data).map_err(|e| format!("{file}: cannot read it: {e}"))?;
        if data.len() > room {
            return Err(format!("attachments are larger than {} MB together", self.cfg.attachments.max_mb));
        }
        Ok((file, data))
    }

    /// Opens the mailbox of a mail for changes and checks the id is still valid.
    fn select_mail(&self, imap: &mut Imap, id: &str) -> Result<(MailId, String), String> {
        let mid = MailId::parse(id, self.cfg.read.mailboxes.len())?;
        let name = self.mailbox(mid.mailbox)?.to_string();
        let validity = imap.select(&name).map_err(|e| e.to_string())?;
        if validity != mid.validity {
            return Err("this mail id is from before Bridge rebuilt its cache; list the mail again".into());
        }
        if !imap.uid_search(&Search::All).map_err(|e| e.to_string())?.contains(&mid.uid) {
            return Err("no such mail (it may have left the label)".into());
        }
        Ok((mid, name))
    }

    pub fn mark(&self, client: &str, id: &str, read: Option<bool>, starred: Option<bool>) -> Result<Changed, String> {
        self.allowed(client, Tool::MarkMail)?;
        if read.is_none() && starred.is_none() {
            return Err("say read and/or starred".into());
        }
        let mut imap = self.imap()?;
        let res = (|| {
            let (mid, _) = self.select_mail(&mut imap, id)?;
            if let Some(r) = read {
                imap.set_flag(mid.uid, Flag::Seen, r).map_err(|e| e.to_string())?;
            }
            if let Some(st) = starred {
                imap.set_flag(mid.uid, Flag::Flagged, st).map_err(|e| e.to_string())?;
            }
            let mut what = Vec::new();
            if let Some(r) = read {
                what.push(if r { "read" } else { "unread" });
            }
            if let Some(st) = starred {
                what.push(if st { "starred" } else { "not starred" });
            }
            Ok(Changed { done: true, id: id.to_string(), what: what.join(", ") })
        })();
        imap.logout();
        self.log(client, Tool::MarkMail, json!({"id": id, "read": read, "starred": starred, "ok": res.is_ok()}));
        res
    }

    pub fn move_mail(&self, client: &str, id: &str, to: &str) -> Result<Changed, String> {
        self.allowed(client, Tool::MoveMail)?;
        if !self.cfg.organize.move_to.iter().any(|m| m == to) {
            self.log(client, Tool::MoveMail, json!({"id": id, "refused": "folder not allowed", "to": to}));
            return Err(format!("{to} is not an allowed folder; allowed: {}", self.cfg.organize.move_to.join(", ")));
        }
        let mut imap = self.imap()?;
        let res = (|| {
            let (mid, _) = self.select_mail(&mut imap, id)?;
            imap.uid_move(mid.uid, to).map_err(|e| format!("Bridge did not move it: {e}"))?;
            Ok(Changed { done: true, id: id.to_string(), what: format!("moved to {to}") })
        })();
        imap.logout();
        self.log(client, Tool::MoveMail, json!({"id": id, "to": to, "ok": res.is_ok()}));
        res
    }

    pub fn finish(&self, client: &str, id: &str) -> Result<Changed, String> {
        self.allowed(client, Tool::FinishMail)?;
        let mut imap = self.imap()?;
        let res = (|| {
            let mid = MailId::parse(id, self.cfg.read.mailboxes.len())?;
            // Only a label folder: removing a mail from a real folder would delete it.
            if !self.mailbox(mid.mailbox)?.starts_with("Labels/") {
                return Err("finish_mail works only on a label (Labels/...); use move_mail for folders".to_string());
            }
            let (mid, name) = self.select_mail(&mut imap, id)?;
            imap.remove_from_label(mid.uid).map_err(|e| format!("Bridge did not remove the label: {e}"))?;
            Ok(Changed { done: true, id: id.to_string(), what: format!("label {} removed; the mail itself stays", name.trim_start_matches("Labels/")) })
        })();
        imap.logout();
        self.log(client, Tool::FinishMail, json!({"id": id, "ok": res.is_ok()}));
        res
    }

    pub fn read_attachment(&self, client: &str, id: &str, index: usize) -> Result<AttachmentOut, String> {
        self.allowed(client, Tool::ReadAttachment)?;
        let mut imap = self.imap()?;
        let res = (|| {
            let mid = MailId::parse(id, self.cfg.read.mailboxes.len())?;
            let name = self.mailbox(mid.mailbox)?.to_string();
            if imap.examine(&name).map_err(|e| e.to_string())? != mid.validity {
                return Err("this mail id is from before Bridge rebuilt its cache; list the mail again".to_string());
            }
            let f = imap.fetch_full(mid.uid).map_err(|e| e.to_string())?.ok_or("no such mail")?;
            let (name, content_type, data) = mail::attachment(&f.data, index).ok_or("no attachment with that index")?;
            if data.len() > self.cfg.attachments.max_mb as usize * 1024 * 1024 {
                return Err(format!("{name} is larger than {} MB", self.cfg.attachments.max_mb));
            }
            Ok(AttachmentOut { name, content_type, data })
        })();
        imap.logout();
        self.log(client, Tool::ReadAttachment, json!({"id": id, "index": index, "ok": res.is_ok()}));
        res
    }

    pub fn draft(&self, client: &str, req: DraftRequest) -> Result<DraftResult, String> {
        self.allowed(client, Tool::CreateDraft)?;
        let mut imap = self.imap()?;
        let res = (|| {
            let orig = match &req.reply_to_id {
                Some(id) => Some(self.fetch(&mut imap, id)?),
                None => None,
            };
            let mut to = Self::addresses(&req.to)?;
            if to.is_empty() {
                to = orig.as_ref().map(|o| o.reply_addresses.iter().take(1).cloned().collect()).unwrap_or_default();
            }
            if to.is_empty() {
                return Err("give at least one recipient".to_string());
            }
            let cc = Self::addresses(&req.cc)?;
            if to.len() + cc.len() > 50 {
                return Err("at most 50 recipients".into());
            }
            let (subject, _) = Self::subject_and_body(&req, orig.as_ref())?;
            let (body, html, atts) = self.prepare(&req)?;
            self.drafts.take()?;
            let raw = mail::build(&Outgoing {
                message_id: None,
                from: &self.cfg.drafts.from,
                from_name: self.cfg.drafts.from_name.as_deref(),
                to: &to,
                cc: &cc,
                subject: &subject,
                body: &body,
                html,
                attachments: &atts,
                in_reply_to: orig.as_ref(),
                time_zone: self.cfg.time_zone.parse().unwrap_or(chrono_tz::UTC),
            })?;
            let uid = imap
                .append(&self.cfg.drafts.mailbox, "\\Draft \\Seen", &raw)
                .map_err(|e| format!("Bridge did not save the draft: {e}"))?;
            let link = match (uid, self.cfg.web_url.as_deref()) {
                (Some(uid), Some(_)) => self.draft_link(&mut imap, uid),
                _ => None,
            };
            Ok(DraftResult {
                saved: true,
                link,
                from: self.cfg.drafts.from.clone(),
                to,
                subject,
                note: "Saved in Drafts. It is not sent; the owner reviews and sends it.",
            })
        })();
        imap.logout();
        match &res {
            Ok(d) => self.log(client, Tool::CreateDraft, json!({"to": d.to, "subject": d.subject, "reply_to": req.reply_to_id, "files": Self::paths(&req)})),
            Err(e) => self.log(client, Tool::CreateDraft, json!({"refused": e})),
        }
        res
    }

    /// Gives the mail we just sent the agent's label: found in Sent by its own Message-ID, nothing else is
    /// touched. Bridge files the sent mail a moment after SMTP, so it tries for a few seconds.
    fn label_sent(&self, message_id: &str) -> bool {
        let Some(label) = self.cfg.read.mailboxes.iter().find(|m| m.starts_with("Labels/")) else { return false };
        if self.cfg.send.label_sent_in.is_empty() {
            return false;
        }
        let Ok(mut imap) = self.imap() else { return false };
        let mut ok = false;
        for _ in 0..10 {
            if imap.examine(&self.cfg.send.label_sent_in).is_err() {
                break;
            }
            if let Ok(uids) = imap.uid_search(&Search::MessageId(message_id.to_string())) {
                if let [uid] = uids[..] {
                    ok = imap.uid_copy(uid, label).is_ok();
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(700));
        }
        imap.logout();
        ok
    }

    /// The draft we just saved, looked up by its UID in the drafts mailbox: only its Proton id header is read.
    /// Bridge uploads the draft to Proton first, so the id may take a moment.
    fn draft_link(&self, imap: &mut Imap, uid: u32) -> Option<String> {
        imap.examine(&self.cfg.drafts.mailbox).ok()?;
        for _ in 0..5 {
            if let Ok(Some(h)) = imap.fetch_header_fields(uid, "X-PM-INTERNAL-ID") {
                if let Some(l) = mail::web_link(self.cfg.web_url.as_deref(), "drafts", &h) {
                    return Some(l);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        None
    }

    pub fn send(&self, client: &str, req: SendRequest) -> Result<SendResult, String> {
        self.allowed(client, Tool::SendMail)?;
        let s = &self.cfg.send;
        if !s.enabled {
            self.log(client, Tool::SendMail, json!({"refused": "sending is off"}));
            return Err("sending is turned off; make a draft instead".into());
        }
        let res = (|| {
            let orig = match &req.reply_to_id {
                Some(id) => {
                    let mut imap = self.imap()?;
                    let m = self.fetch(&mut imap, id);
                    imap.logout();
                    Some(m?)
                }
                None => None,
            };
            let mut to = Self::addresses(&req.to)?;
            if to.is_empty() {
                to = orig.as_ref().map(|o| o.reply_addresses.iter().take(1).cloned().collect()).unwrap_or_default();
            }
            let cc = Self::addresses(&req.cc)?;
            let all: Vec<String> = to.iter().chain(cc.iter()).cloned().collect();
            let reply_sender = orig.as_ref().map(|o| o.reply_addresses.clone()).unwrap_or_default();
            policy::check_send_recipients(&all, &s.allow, &reply_sender, s.allow_reply_to_sender, s.max_recipients)?;
            let (subject, _) = Self::subject_and_body(&req, orig.as_ref())?;
            let (body, html, atts) = self.prepare(&req)?;
            self.sends.take()?;
            let message_id = new_message_id(&s.from);
            let raw = mail::build(&Outgoing {
                message_id: Some(message_id.clone()),
                from: &s.from,
                from_name: s.from_name.as_deref(),
                to: &to,
                cc: &cc,
                subject: &subject,
                body: &body,
                html,
                attachments: &atts,
                in_reply_to: orig.as_ref(),
                time_zone: self.cfg.time_zone.parse().unwrap_or(chrono_tz::UTC),
            })?;
            let pw = self.cfg.bridge_password()?;
            smtp::send(&self.cfg.bridge, &pw, &s.from, &all, &raw).map_err(|e| format!("Bridge did not send: {e}"))?;
            let labelled = self.label_sent(&message_id);
            Ok(SendResult { sent: true, from: s.from.clone(), to: all, subject, labelled })
        })();
        match &res {
            Ok(r) => self.log(client, Tool::SendMail, json!({"to": r.to, "subject": r.subject, "reply_to": req.reply_to_id, "files": Self::paths(&req)})),
            Err(e) => self.log(client, Tool::SendMail, json!({"refused": e})),
        }
        res
    }
}
