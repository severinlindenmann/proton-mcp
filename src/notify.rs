//! New-mail notification: every few seconds look at the read mailboxes and tell a webhook which new mail ids
//! arrived. Only ids and a count leave this program, never a sender, subject or text (those are untrusted and
//! may be private); the agent then reads the mail through the tools as usual.
//!
//! "New" means a mail whose Proton id (X-Pm-Internal-Id) was never reported before. Bridge renumbers a mailbox
//! when it rebuilds its cache (new UIDVALIDITY) and then refills it in steps; going by UIDs alone made every
//! step look like new mail (16 Dec 2026: about 25 webhooks of old mail). The Proton ids already seen are kept in
//! a small file next to the audit log, so a restart or a rebuild reports nothing old.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::json;

use crate::{gateway::Gateway, policy::MailId};

/// One look: per mailbox index, its UIDVALIDITY and all UIDs.
pub type Snapshot = HashMap<usize, (u32, HashSet<u32>)>;

/// Seen Proton ids are forgotten after this long, so the file stays small.
const KEEP_SECONDS: u64 = 2 * 365 * 24 * 3600;

/// UIDs to check, per label mailbox: the ones added since the last look, or all of them when there was no
/// last look or the mailbox got a new UIDVALIDITY (then only their Proton ids tell what is new).
/// The bool says whether these are only the added UIDs.
pub fn candidates(before: Option<&Snapshot>, now: &Snapshot, labels: &[usize]) -> Vec<(usize, u32, Vec<u32>, bool)> {
    let mut out = Vec::new();
    for (mb, (validity, uids)) in now {
        // Only labels bring new mail; a folder the agent moves mail into is its own work, not news.
        if !labels.contains(mb) {
            continue;
        }
        let (mut list, added): (Vec<u32>, bool) = match before.and_then(|b| b.get(mb)) {
            Some((old_validity, old)) if old_validity == validity => (uids.difference(old).copied().collect(), true),
            _ => (uids.iter().copied().collect(), false),
        };
        if list.is_empty() {
            continue;
        }
        list.sort_unstable();
        out.push((*mb, *validity, list, added));
    }
    out.sort_by_key(|c| c.0);
    out
}

/// The Proton ids already reported, with the time each was first seen.
#[derive(Default)]
pub struct Seen {
    path: Option<PathBuf>,
    ids: HashMap<String, u64>,
}

impl Seen {
    pub fn load(path: Option<PathBuf>) -> Self {
        let ids = path
            .as_deref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<HashMap<String, u64>>(&s).ok())
            .unwrap_or_default();
        Self { path, ids }
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    fn save(&mut self, now: u64) {
        self.ids.retain(|_, t| now.saturating_sub(*t) < KEEP_SECONDS);
        let Some(p) = &self.path else { return };
        let tmp = p.with_extension("tmp");
        if fs::write(&tmp, serde_json::to_string(&self.ids).unwrap_or_default()).is_ok() {
            let _ = fs::rename(&tmp, p);
        }
    }

    /// Which of these mails to report, and remember them all. A mail without a Proton id is reported only
    /// when it was really added since the last look (as before), never on a full re-check. With `baseline`
    /// nothing is reported: the first look of a fresh install only learns what is there.
    pub fn pick(&mut self, mails: &[(String, Option<String>, bool)], baseline: bool, now: u64) -> Vec<String> {
        let mut out = Vec::new();
        let mut changed = false;
        for (id, proton, added) in mails {
            match proton {
                Some(p) => {
                    if !self.ids.contains_key(p) {
                        self.ids.insert(p.clone(), now);
                        changed = true;
                        if !baseline {
                            out.push(id.clone());
                        }
                    }
                }
                None if *added && !baseline => out.push(id.clone()),
                None => {}
            }
        }
        if changed {
            self.save(now);
        }
        out
    }
}

/// The seen file sits next to the audit log (a folder this program may write and that attachments may not use).
pub fn seen_file(audit_log: &str) -> Option<PathBuf> {
    let dir = Path::new(audit_log).parent()?;
    (!dir.as_os_str().is_empty()).then(|| dir.join("notify-seen.json"))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// One look's new mail ids, or None when a mailbox changed in the middle (try again next time).
fn look(gw: &Gateway, before: Option<&Snapshot>, now: &Snapshot, labels: &[usize], seen: &mut Seen) -> Result<Option<Vec<String>>, String> {
    let baseline = before.is_none() && seen.is_empty();
    let mut mails = Vec::new();
    for (mb, validity, uids, added) in candidates(before, now, labels) {
        let Some(ids) = gw.proton_ids(mb, validity, &uids)? else { return Ok(None) };
        mails.extend(ids.into_iter().map(|(uid, p)| (MailId { mailbox: mb, validity, uid }.to_string(), p, added)));
    }
    Ok(Some(seen.pick(&mails, baseline, unix_now())))
}

pub async fn watch(gw: Arc<Gateway>) {
    let Some(url) = gw.cfg.notify.webhook_url.clone() else { return };
    let every = Duration::from_secs(gw.cfg.notify.every_seconds.unwrap_or(60));
    let http = match reqwest::Client::builder().timeout(Duration::from_secs(15)).build() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("proton-mcp: notify is off: {e}");
            return;
        }
    };
    let labels: Vec<usize> =
        gw.cfg.read.mailboxes.iter().enumerate().filter(|(_, m)| m.starts_with("Labels/")).map(|(i, _)| i).collect();
    let mut seen = Seen::load(seen_file(&gw.cfg.audit_log));
    let mut last: Option<Snapshot> = None;
    loop {
        let g = gw.clone();
        match tokio::task::spawn_blocking(move || g.snapshot()).await {
            Ok(Ok(now)) => {
                let g = gw.clone();
                let (before, l, mut s) = (last.take(), labels.clone(), std::mem::take(&mut seen));
                let snap = now.clone();
                let res = tokio::task::spawn_blocking(move || {
                    let r = look(&g, before.as_ref(), &snap, &l, &mut s);
                    (r, before, s)
                })
                .await;
                match res {
                    Ok((r, before, s)) => {
                        seen = s;
                        match r {
                            Ok(Some(ids)) => {
                                if !ids.is_empty() {
                                    let body = json!({"event": "new_mail", "count": ids.len(), "ids": ids});
                                    let ok = http.post(&url).json(&body).send().await.map(|r| r.status().is_success()).unwrap_or(false);
                                    gw.log("notify", crate::policy::Tool::ListMail, json!({"notified": ids, "ok": ok}));
                                }
                                last = Some(now);
                            }
                            // A mailbox changed while we looked: keep the old look and try again.
                            Ok(None) => last = before,
                            Err(e) => {
                                eprintln!("proton-mcp: notify could not look at the mail: {e}");
                                last = before;
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("proton-mcp: notify: {e}");
                        seen = Seen::load(seen_file(&gw.cfg.audit_log));
                    }
                }
            }
            Ok(Err(e)) => eprintln!("proton-mcp: notify could not look at the mail: {e}"),
            Err(e) => eprintln!("proton-mcp: notify: {e}"),
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(v: &[(usize, u32, &[u32])]) -> Snapshot {
        v.iter().map(|(m, val, u)| (*m, (*val, u.iter().copied().collect()))).collect()
    }

    #[test]
    fn candidates_are_added_uids_or_all_after_a_resync() {
        let l = [0];
        let a = snap(&[(0, 7, &[1, 2]), (1, 9, &[])]);
        assert_eq!(candidates(None, &a, &l), [(0, 7, vec![1, 2], false)], "first look checks all");
        let b = snap(&[(0, 7, &[1, 2, 5, 3]), (1, 9, &[4])]);
        assert_eq!(candidates(Some(&a), &b, &l), [(0, 7, vec![3, 5], true)], "the agent folder is not news");
        let c = snap(&[(0, 8, &[1, 2, 3])]);
        assert_eq!(candidates(Some(&b), &c, &l), [(0, 8, vec![1, 2, 3], false)], "new UIDVALIDITY checks all");
        let d = snap(&[(0, 7, &[2])]);
        assert!(candidates(Some(&a), &d, &l).is_empty(), "mail that left is not news");
    }

    fn m(id: &str, proton: Option<&str>, added: bool) -> (String, Option<String>, bool) {
        (id.into(), proton.map(String::from), added)
    }

    #[test]
    fn a_rebuild_and_stepwise_refill_reports_only_truly_new_mail() {
        let mut seen = Seen::default();
        // Fresh install: the first look learns the label and reports nothing.
        assert!(seen.pick(&[m("0.7.1", Some("A"), false), m("0.7.2", Some("B"), false)], true, 1).is_empty());
        // A new mail arrives.
        assert_eq!(seen.pick(&[m("0.7.3", Some("C"), true)], false, 2), ["0.7.3"]);
        // Bridge rebuilds: new UIDVALIDITY, the label comes back in steps under new numbers.
        assert!(seen.pick(&[m("0.8.1", Some("C"), false)], false, 3).is_empty());
        assert!(seen.pick(&[m("0.8.2", Some("A"), true), m("0.8.3", Some("B"), true)], false, 4).is_empty());
        // A truly new mail during the refill is still reported.
        assert_eq!(seen.pick(&[m("0.8.4", Some("D"), true), m("0.8.5", Some("A"), true)], false, 5), ["0.8.4"]);
    }

    #[test]
    fn mail_without_a_proton_id_counts_only_when_really_added() {
        let mut seen = Seen::default();
        assert_eq!(seen.pick(&[m("0.7.9", None, true)], false, 1), ["0.7.9"]);
        assert!(seen.pick(&[m("0.8.9", None, false)], false, 2).is_empty(), "a full re-check does not report it");
        assert!(seen.pick(&[m("0.7.9", None, true)], true, 3).is_empty(), "never on the baseline");
    }

    #[test]
    fn seen_ids_survive_a_restart_and_old_ones_are_forgotten() {
        let dir = std::env::temp_dir().join(format!("proton-mcp-seen-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("notify-seen.json");
        let mut seen = Seen::load(Some(file.clone()));
        seen.pick(&[m("0.7.1", Some("A"), true)], false, 100);
        let mut again = Seen::load(Some(file.clone()));
        assert!(!again.is_empty());
        assert!(again.pick(&[m("0.9.1", Some("A"), false)], false, 200).is_empty(), "known after a restart");
        again.pick(&[m("0.9.2", Some("B"), true)], false, 100 + KEEP_SECONDS + 1);
        assert!(!Seen::load(Some(file.clone())).ids.contains_key("A"), "forgotten after KEEP_SECONDS");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn seen_file_is_next_to_the_audit_log() {
        assert_eq!(seen_file("/var/log/proton-mcp/audit.jsonl"), Some(PathBuf::from("/var/log/proton-mcp/notify-seen.json")));
        assert_eq!(seen_file("audit.jsonl"), None);
    }
}
