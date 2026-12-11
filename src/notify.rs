//! New-mail notification: every few seconds look at the read mailboxes and tell a webhook which new mail ids
//! arrived. Only ids and a count leave this program, never a sender, subject or text (those are untrusted and
//! may be private); the agent then reads the mail through the tools as usual.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use serde_json::json;

use crate::{gateway::Gateway, policy::MailId};

/// One look: per mailbox index, its UIDVALIDITY and all UIDs.
pub type Snapshot = HashMap<usize, (u32, HashSet<u32>)>;

/// Ids that are new since the last look. A mailbox seen for the first time, or with a new UIDVALIDITY (Bridge
/// rebuilt its cache), only sets the baseline: no flood of "new" mail after a restart.
pub fn new_ids(before: &Snapshot, now: &Snapshot, labels: &[usize]) -> Vec<String> {
    let mut out = Vec::new();
    for (mb, (validity, uids)) in now {
        // Only labels bring new mail; a folder the agent moves mail into is its own work, not news.
        if !labels.contains(mb) {
            continue;
        }
        let Some((old_validity, old)) = before.get(mb) else { continue };
        if old_validity != validity {
            continue;
        }
        let mut fresh: Vec<u32> = uids.difference(old).copied().collect();
        fresh.sort_unstable();
        out.extend(fresh.into_iter().map(|uid| MailId { mailbox: *mb, validity: *validity, uid }.to_string()));
    }
    out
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
    let mut last: Option<Snapshot> = None;
    loop {
        let g = gw.clone();
        match tokio::task::spawn_blocking(move || g.snapshot()).await {
            Ok(Ok(now)) => {
                if let Some(before) = &last {
                    let labels: Vec<usize> =
                        gw.cfg.read.mailboxes.iter().enumerate().filter(|(_, m)| m.starts_with("Labels/")).map(|(i, _)| i).collect();
                    let ids = new_ids(before, &now, &labels);
                    if !ids.is_empty() {
                        let body = json!({"event": "new_mail", "count": ids.len(), "ids": ids});
                        let ok = http.post(&url).json(&body).send().await.map(|r| r.status().is_success()).unwrap_or(false);
                        gw.log("notify", crate::policy::Tool::ListMail, json!({"notified": ids, "ok": ok}));
                    }
                }
                last = Some(now);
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
    fn only_new_ids_and_no_flood_after_a_resync() {
        let l = [0];
        let a = snap(&[(0, 7, &[1, 2]), (1, 9, &[])]);
        assert!(new_ids(&Snapshot::new(), &a, &l).is_empty(), "first look is the baseline");
        let b = snap(&[(0, 7, &[1, 2, 5, 3]), (1, 9, &[4])]);
        assert_eq!(new_ids(&a, &b, &l), ["0.7.3", "0.7.5"], "the agent folder is not news");
        let c = snap(&[(0, 8, &[1, 2, 3, 4, 5, 6])]);
        assert!(new_ids(&b, &c, &l).is_empty(), "new UIDVALIDITY only resets");
        let d = snap(&[(0, 7, &[2])]);
        assert!(new_ids(&a, &d, &l).is_empty(), "mail that left is not news");
    }
}
