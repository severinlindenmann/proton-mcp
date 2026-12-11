//! Proton Calendar, read only. Proton has no CalDAV and no calendar in Bridge; the only official way out is a
//! calendar's share link ("Share with anyone"), which serves the calendar as an ICS file. Full view gives titles
//! and details, limited view only busy times. The link holds the calendar's decryption key, so it is a secret:
//! it lives in a file only the gateway user can read and is never shown to agents.
//!
//! Parsing is deliberately small: VEVENTs with DTSTART/DTEND/DURATION, SUMMARY, LOCATION, DESCRIPTION, STATUS,
//! RRULE/EXDATE (expanded with the rrule crate) and RECURRENCE-ID overrides.

use std::{collections::HashMap, str::FromStr};

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Serialize;

use crate::policy::clean_line;

pub const MAX_DAYS: i64 = 92;
pub const MAX_EVENTS: usize = 500;

#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct Event {
    pub calendar: String,
    pub title: String,
    /// RFC 3339 in the configured time zone; for all-day events the date ("2026-12-24").
    pub start: String,
    pub end: String,
    pub all_day: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub location: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub status: String,
    pub recurring: bool,
    #[serde(skip)]
    pub sort: i64,
}

/// One property line: name, parameters, value.
#[derive(Debug, Clone)]
struct Prop {
    params: HashMap<String, String>,
    value: String,
}

#[derive(Debug, Default, Clone)]
struct RawEvent {
    props: HashMap<String, Vec<Prop>>,
}

impl RawEvent {
    fn one(&self, name: &str) -> Option<&Prop> {
        self.props.get(name).and_then(|v| v.first())
    }
    fn text(&self, name: &str, max: usize) -> String {
        self.one(name).map(|p| unescape(&p.value)).map(|t| t.chars().take(max).collect()).unwrap_or_default()
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Splits "NAME;A=b;C=d:value" (parameter values may be quoted and contain ':' or ';').
fn split_line(line: &str) -> Option<(String, Prop)> {
    let mut in_q = false;
    let mut cut = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_q = !in_q,
            ':' if !in_q => {
                cut = Some(i);
                break;
            }
            _ => {}
        }
    }
    let cut = cut?;
    let (head, value) = (&line[..cut], &line[cut + 1..]);
    let mut parts = head.split(';');
    let name = parts.next()?.trim().to_ascii_uppercase();
    let params = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().trim_matches('"').to_string()))
        .collect();
    Some((name, Prop { params, value: value.to_string() }))
}

fn parse_ics(text: &str) -> Vec<RawEvent> {
    // Unfold: a line starting with a space or tab continues the previous one.
    let mut lines: Vec<String> = Vec::new();
    for l in text.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        if (l.starts_with(' ') || l.starts_with('\t')) && !lines.is_empty() {
            lines.last_mut().unwrap().push_str(&l[1..]);
        } else {
            lines.push(l.to_string());
        }
    }
    let mut out = Vec::new();
    let mut cur: Option<RawEvent> = None;
    let mut depth = 0; // nested components inside a VEVENT (VALARM) are skipped
    for l in lines {
        let up = l.trim().to_ascii_uppercase();
        if up == "BEGIN:VEVENT" {
            cur = Some(RawEvent::default());
            depth = 0;
            continue;
        }
        if up == "END:VEVENT" {
            if let Some(e) = cur.take() {
                out.push(e);
            }
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        if up.starts_with("BEGIN:") {
            depth += 1;
            continue;
        }
        if up.starts_with("END:") {
            depth -= 1;
            continue;
        }
        if depth > 0 {
            continue;
        }
        if let Some((name, p)) = split_line(&l) {
            e.props.entry(name).or_default().push(p);
        }
    }
    out
}

/// A DTSTART-like value as a UTC instant. All-day dates and floating times use `zone`.
fn instant(p: &Prop, zone: Tz) -> Option<(DateTime<Utc>, bool)> {
    let v = p.value.trim();
    if v.len() == 8 || p.params.get("VALUE").is_some_and(|x| x.eq_ignore_ascii_case("DATE")) {
        let d = NaiveDate::parse_from_str(&v[..8], "%Y%m%d").ok()?;
        let local = zone.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest()?;
        return Some((local.with_timezone(&Utc), true));
    }
    if let Some(z) = v.strip_suffix('Z') {
        let n = NaiveDateTime::parse_from_str(z, "%Y%m%dT%H%M%S").ok()?;
        return Some((Utc.from_utc_datetime(&n), false));
    }
    let n = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
    let tz = p.params.get("TZID").and_then(|t| Tz::from_str(t).ok()).unwrap_or(zone);
    Some((tz.from_local_datetime(&n).earliest()?.with_timezone(&Utc), false))
}

/// "P1D", "PT1H30M", "P2W", "-PT15M".
fn duration(s: &str) -> Option<Duration> {
    let (neg, s) = match s.trim().strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.trim().strip_prefix('+').unwrap_or(s.trim())),
    };
    let s = s.strip_prefix('P')?;
    let (mut total, mut num, mut in_time) = (0i64, String::new(), false);
    for c in s.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => num.push(c),
            _ => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += n * match (c, in_time) {
                    ('W', false) => 604_800,
                    ('D', false) => 86_400,
                    ('H', true) => 3600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
            }
        }
    }
    Some(Duration::seconds(if neg { -total } else { total }))
}

/// The DTSTART line rrule understands, in the event's own zone (all-day and floating in `zone`).
fn rrule_start(p: &Prop, zone: Tz) -> Option<String> {
    let v = p.value.trim();
    if v.len() == 8 {
        return Some(format!("DTSTART;TZID={}:{}T000000", zone.name(), v));
    }
    if v.ends_with('Z') {
        return Some(format!("DTSTART:{v}"));
    }
    let tz = p.params.get("TZID").and_then(|t| Tz::from_str(t).ok()).unwrap_or(zone);
    Some(format!("DTSTART;TZID={}:{v}", tz.name()))
}

fn fmt(t: DateTime<Utc>, all_day: bool, zone: Tz) -> String {
    let l = t.with_timezone(&zone);
    if all_day {
        l.format("%Y-%m-%d").to_string()
    } else {
        l.to_rfc3339()
    }
}

fn make(cal: &str, e: &RawEvent, start: DateTime<Utc>, end: DateTime<Utc>, all_day: bool, recurring: bool, zone: Tz) -> Event {
    // An all-day event's DTEND is exclusive; show the last day it covers.
    let shown_end = if all_day && end > start { end - Duration::days(1) } else { end };
    Event {
        calendar: cal.to_string(),
        title: {
            let t = clean_line(&e.text("SUMMARY", 300), 300);
            if t.is_empty() { "(busy)".into() } else { t }
        },
        start: fmt(start, all_day, zone),
        end: fmt(shown_end, all_day, zone),
        all_day,
        location: clean_line(&e.text("LOCATION", 300), 300),
        description: e.text("DESCRIPTION", 2000),
        status: clean_line(&e.text("STATUS", 20), 20).to_ascii_lowercase(),
        recurring,
        sort: start.timestamp(),
    }
}

/// The events of one calendar's ICS text that overlap [from, to).
pub fn events_between(cal: &str, ics: &str, from: DateTime<Utc>, to: DateTime<Utc>, zone: Tz) -> Vec<Event> {
    let raws = parse_ics(ics);
    // Single changed occurrences of a series: (UID, original start) -> replaced.
    let mut overridden: HashMap<String, Vec<DateTime<Utc>>> = HashMap::new();
    for e in &raws {
        if let (Some(rid), Some(uid)) = (e.one("RECURRENCE-ID"), e.one("UID")) {
            if let Some((t, _)) = instant(rid, zone) {
                overridden.entry(uid.value.clone()).or_default().push(t);
            }
        }
    }
    let mut out = Vec::new();
    for e in &raws {
        if e.text("STATUS", 20).eq_ignore_ascii_case("CANCELLED") {
            continue;
        }
        let Some(sp) = e.one("DTSTART") else { continue };
        let Some((start, all_day)) = instant(sp, zone) else { continue };
        let len = match (e.one("DTEND").and_then(|p| instant(p, zone)), e.one("DURATION").and_then(|p| duration(&p.value))) {
            (Some((end, _)), _) => end - start,
            (None, Some(d)) => d,
            _ if all_day => Duration::days(1),
            _ => Duration::zero(),
        };
        let rrule = e.one("RRULE").filter(|_| e.one("RECURRENCE-ID").is_none());
        let Some(rr) = rrule else {
            if start < to && start + len.max(Duration::seconds(1)) > from {
                out.push(make(cal, e, start, start + len, all_day, false, zone));
            }
            continue;
        };
        let mut spec = format!("{}\nRRULE:{}", rrule_start(sp, zone).unwrap_or_default(), rr.value.trim());
        for ex in e.props.get("EXDATE").into_iter().flatten() {
            for v in ex.value.split(',') {
                let p = Prop { params: ex.params.clone(), value: v.to_string() };
                if let Some(s) = rrule_start(&p, zone) {
                    spec.push_str(&format!("\nEXDATE{}", &s["DTSTART".len()..]));
                }
            }
        }
        let Ok(set) = spec.parse::<rrule::RRuleSet>() else { continue };
        let utc = rrule::Tz::UTC;
        let after = (from - len - Duration::seconds(1)).with_timezone(&utc);
        let before = to.with_timezone(&utc);
        let skip = e.one("UID").and_then(|u| overridden.get(&u.value));
        for occ in set.after(after).before(before).all(MAX_EVENTS as u16).dates {
            let s = occ.with_timezone(&Utc);
            if skip.is_some_and(|v| v.contains(&s)) || s >= to || s + len.max(Duration::seconds(1)) <= from {
                continue;
            }
            out.push(make(cal, e, s, s + len, all_day, true, zone));
        }
    }
    out.sort_by(|a, b| a.sort.cmp(&b.sort).then(a.title.cmp(&b.title)));
    out.truncate(MAX_EVENTS);
    out
}

/// Only Proton's own calendar links are fetched.
pub fn check_link(url: &str) -> Result<(), String> {
    let u = url.trim();
    if !u.starts_with("https://calendar.proton.me/") || u.chars().any(char::is_whitespace) {
        return Err("the calendar link must be a Proton share link (https://calendar.proton.me/...)".into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const ICS: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Europe/Zurich:20261214T090000\r\nDTEND;TZID=Europe/Zurich:20261214T100000\r\nSUMMARY:Standup\\, team\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE;TZID=Europe/Zurich:20261216T090000\r\nBEGIN:VALARM\r\nSUMMARY:alarm-not-an-event\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID;TZID=Europe/Zurich:20261215T090000\r\nDTSTART;TZID=Europe/Zurich:20261215T110000\r\nDTEND;TZID=Europe/Zurich:20261215T113000\r\nSUMMARY:Standup (moved)\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART;VALUE=DATE:20261224\r\nDTEND;VALUE=DATE:20261226\r\nSUMMARY:Christmas\r\nLOCATION:Gais\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:c\r\nDTSTART:20261214T150000Z\r\nDURATION:PT45M\r\nSUMMARY:Call with\r\n  Anna\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:d\r\nDTSTART:20261214T160000Z\r\nDTEND:20261214T170000Z\r\nSTATUS:CANCELLED\r\nSUMMARY:Gone\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:e\r\nDTSTART:20261218T080000Z\r\nDTEND:20261218T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn day(s: &str) -> DateTime<Utc> {
        Utc.from_utc_datetime(&NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap().and_hms_opt(0, 0, 0).unwrap())
    }

    #[test]
    fn expands_series_with_exceptions_and_overrides() {
        let z = Tz::Europe__Zurich;
        let ev = events_between("Personal", ICS, day("2026-12-14"), day("2026-12-31"), z);
        let titles: Vec<(&str, &str)> = ev.iter().map(|e| (e.start.as_str(), e.title.as_str())).collect();
        assert_eq!(
            titles,
            [
                ("2026-12-14T09:00:00+01:00", "Standup, team"),
                ("2026-12-14T16:00:00+01:00", "Call with Anna"),
                ("2026-12-15T11:00:00+01:00", "Standup (moved)"),
                ("2026-12-17T09:00:00+01:00", "Standup, team"),
                ("2026-12-18T09:00:00+01:00", "(busy)"),
                ("2026-12-18T09:00:00+01:00", "Standup, team"),
                ("2026-12-24", "Christmas"),
            ]
        );
        let xmas = ev.iter().find(|e| e.title == "Christmas").unwrap();
        assert!(xmas.all_day && xmas.end == "2026-12-25" && xmas.location == "Gais");
        assert!(!ev.iter().any(|e| e.title.contains("alarm") || e.title == "Gone"));
        assert_eq!(ev.iter().find(|e| e.title.starts_with("Call")).unwrap().end, "2026-12-14T16:45:00+01:00");
    }

    #[test]
    fn window_is_respected() {
        let ev = events_between("P", ICS, day("2026-12-17"), day("2026-12-18"), Tz::Europe__Zurich);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].start, "2026-12-17T09:00:00+01:00");
    }

    #[test]
    fn durations_and_links() {
        assert_eq!(duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(duration("P1W"), Some(Duration::days(7)));
        assert_eq!(duration("-PT15M"), Some(Duration::minutes(-15)));
        assert!(duration("1H").is_none());
        check_link("https://calendar.proton.me/api/calendar/v1/url/abc/calendar.ics?CacheKey=x").unwrap();
        assert!(check_link("http://calendar.proton.me/x").is_err());
        assert!(check_link("https://evil.example/calendar.proton.me/").is_err());
    }
}
