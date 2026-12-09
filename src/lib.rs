#![forbid(unsafe_code)]
//! SigmaOS-dpkg-parsechangelog: parser for Debian `debian/changelog`
//! format, compatible with `dpkg-parsechangelog` output semantics.
//!
//! Format (per Debian Policy 4.4):
//! ```text
//! package (version) distribution; urgency=urgency
//!   [ optional header fields, indented ]
//!
//!   * change description
//!     continuation line
//!   -- Maintainer Name <email>  Day Mon DD HH:MM:SS YYYY +ZZZZ
//! ```
//! Entries are separated by blank lines; `-- ` lines close an entry.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    pub package: String,
    pub version: String,
    pub distribution: String,
    pub urgency: Option<String>,
    /// Extra header fields found between the header line and the first
    /// blank line or `* ` bullet (e.g. `bug`, custom fields).
    pub fields: BTreeMap<String, String>,
    /// Change bullets — `* ` markers stripped, continuation lines joined.
    pub changes: Vec<String>,
    /// Trailer after `-- `, verbatim (maintainer + date).
    pub trailer: Option<String>,
    /// Maintainer name+email parsed from the trailer.
    pub maintainer: Option<String>,
    /// Date string parsed from the trailer.
    pub date: Option<String>,
    /// Unix timestamp computed from the trailer date.
    pub timestamp: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for ParseError {}

/// Parse the header line: `pkg (version) distribution[; key=value ...]`.
/// Returns (package, version, distribution, extra fields).
fn parse_header(line: &str) -> Result<(String, String, String, BTreeMap<String, String>), String> {
    let line = line.trim_end();
    let open = line.find('(').ok_or("missing '(' after package name")?;
    let package = line[..open].trim().to_string();
    if package.is_empty() || package.contains(char::is_whitespace) {
        return Err("bad package name".into());
    }
    let close = line[open..].find(')').ok_or("missing ')' after version")? + open;
    let version = line[open + 1..close].trim().to_string();
    if version.is_empty() {
        return Err("empty version".into());
    }
    // Debian versions always begin with a digit — rejects bullet and
    // prose lines that happen to contain parentheses
    if !version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Err("version must start with a digit".into());
    }
    let rest = line[close + 1..].trim();
    let (dist_part, semi_fields) = match rest.split_once(';') {
        Some((d, f)) => (d.trim(), f),
        None => (rest, ""),
    };
    let distribution = dist_part.to_string();
    let mut fields = BTreeMap::new();
    for kv in semi_fields.split(';') {
        if let Some((k, v)) = kv.split_once('=') {
            fields.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    Ok((package, version, distribution, fields))
}

/// Parse a full Debian changelog into entries, newest first.
pub fn parse_changelog(text: &str) -> Result<Vec<ChangelogEntry>, ParseError> {
    let mut entries = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;

    while i < lines.len() {
        // Skip leading blank lines and comments.
        while i < lines.len() && (lines[i].trim().is_empty() || lines[i].starts_with('#')) {
            i += 1;
        }
        if i >= lines.len() {
            break;
        }
        let header_line = i + 1;
        let mut header = parse_header(lines[i]).map_err(|m| ParseError {
            line: header_line,
            message: m,
        })?;
        i += 1;

        let mut entry = ChangelogEntry {
            package: header.0,
            version: header.1,
            distribution: header.2,
            urgency: header.3.remove("urgency"),
            fields: header.3,
            changes: Vec::new(),
            trailer: None,
            maintainer: None,
            date: None,
            timestamp: None,
        };

        // Body: header fields (indented, before first blank/`*`/`--`),
        // then `* ` bullets with continuations, then `-- ` trailer.
        let mut seen_blank = false;
        let mut in_bullets = false;
        let mut current_bullet: Option<String> = None;
        let mut trailer_lines: Vec<String> = Vec::new();
        let mut in_trailer = false;

        while i < lines.len() {
            let raw = lines[i];
            let trimmed = raw.trim_end();
            i += 1;

            if trimmed.trim().is_empty() {
                seen_blank = true;
                // Blank ends the current bullet; keep scanning (entries may
                // have multiple paragraphs of bullets).
                if let Some(b) = current_bullet.take() {
                    entry.changes.push(b);
                }
                continue;
            }

            if let Some(rest) = trimmed.trim_start().strip_prefix("-- ") {
                in_trailer = true;
                trailer_lines.push(rest.trim().to_string());
                continue;
            }
            if in_trailer {
                // Trailer continuation lines are indented.
                if raw.starts_with(' ') || raw.starts_with('\t') {
                    if let Some(last) = trailer_lines.last_mut() {
                        last.push(' ');
                        last.push_str(raw.trim());
                    }
                    continue;
                }
                // Non-indented line after trailer: end of entry.
                i -= 1;
                break;
            }

            // A column-0 line that parses as a header begins the next
            // entry — required for entries lacking a `-- ` trailer,
            // which would otherwise swallow the header as a change.
            if !raw.starts_with(' ') && !raw.starts_with('\t') && parse_header(trimmed).is_ok() {
                i -= 1;
                break;
            }

            let body_start = trimmed.trim_start();
            if let Some(bullet) = body_start.strip_prefix("* ") {
                if let Some(b) = current_bullet.take() {
                    entry.changes.push(b);
                }
                current_bullet = Some(bullet.trim().to_string());
                in_bullets = true;
                continue;
            }
            if in_bullets || seen_blank {
                // Continuation of current bullet (indented text).
                if let Some(b) = current_bullet.as_mut() {
                    if !b.is_empty() {
                        b.push(' ');
                    }
                    b.push_str(trimmed.trim());
                } else if in_bullets {
                    // Bullet-less indented text after bullets started —
                    // treat as continuation of previous entry body.
                    entry.changes.push(trimmed.trim().to_string());
                }
                continue;
            }

            // Header field lines: "  key=value" or "  Field-Name: value".
            let body = trimmed.trim();
            if let Some((k, v)) = body.split_once('=') {
                let k = k.trim();
                if !k.is_empty()
                    && k.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    && !seen_blank
                {
                    entry.fields.insert(k.to_string(), v.trim().to_string());
                    continue;
                }
            }
            if let Some(colon) = body.find(':') {
                let k = body[..colon].trim();
                let v = body[colon + 1..].trim();
                if !k.is_empty()
                    && k.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    entry.fields.insert(k.to_string(), v.to_string());
                    continue;
                }
            }
            // Unrecognized indented line — skip.
        }
        if let Some(b) = current_bullet.take() {
            entry.changes.push(b);
        }
        if !trailer_lines.is_empty() {
            let t = trailer_lines.join(" ");
            let (maintainer, date, timestamp) = parse_trailer(&t);
            entry.maintainer = maintainer;
            entry.date = date;
            entry.timestamp = timestamp;
            entry.trailer = Some(t);
        }
        entries.push(entry);
    }

    Ok(entries)
}

/// Parse a `-- ` trailer: `Name <email>  Day Mon DD HH:MM:SS YYYY +ZZZZ`.
/// Returns (maintainer, date, unix-timestamp).
pub fn parse_trailer(t: &str) -> (Option<String>, Option<String>, Option<i64>) {
    // Split on run of 2+ spaces between maintainer and date.
    let mut parts = t.splitn(2, "  ");
    let maintainer = parts.next().map(str::trim).filter(|s| !s.is_empty());
    let maintainer = maintainer.map(str::to_string);
    let date_str = parts.next().map(str::trim).filter(|s| !s.is_empty());
    let (date, timestamp) = match date_str {
        Some(d) => (Some(d.to_string()), parse_rfc2822_date(d)),
        None => (None, None),
    };
    (maintainer, date, timestamp)
}

const MONTHS: &[&str] = &[
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Parse `Day, DD Mon YYYY HH:MM:SS +ZZZZ` (RFC 2822 date from changelog
/// trailers) into a Unix timestamp. Returns None on any parse failure.
pub fn parse_rfc2822_date(s: &str) -> Option<i64> {
    // Expected: "Wed, 02 Oct 2024 14:40:51 +0200"
    let s = s.trim();
    // Strip an optional leading weekday token ("Wed, " / "Wednesday, ").
    let s = match s.find(',') {
        Some(c)
            if s[..c]
                .chars()
                .all(|ch| ch.is_ascii_alphabetic() || ch == ' ') =>
        {
            s[c + 1..].trim()
        }
        _ => s,
    };
    let mut it = s.split_whitespace();
    let day: i64 = it.next()?.parse().ok()?;
    let mon = it.next()?;
    let month = MONTHS.iter().position(|m| *m == mon)? as i64 + 1;
    let year: i64 = it.next()?.parse().ok()?;
    let hms = it.next()?;
    let mut hms_it = hms.split(':');
    let hh: i64 = hms_it.next()?.parse().ok()?;
    let mm: i64 = hms_it.next()?.parse().ok()?;
    let ss: i64 = hms_it.next()?.parse().ok()?;
    let tz = it.next().unwrap_or("+0000");
    let sign = if tz.starts_with('-') { -1i64 } else { 1i64 };
    let tzd: i64 = tz[1..].parse().ok()?;
    let tz_offset = sign * ((tzd / 100) * 3600 + (tzd % 100) * 60);

    // days-from-civil (Howard Hinnant's algorithm)
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let utc = days * 86400 + hh * 3600 + mm * 60 + ss - tz_offset;
    Some(utc)
}

/// Render entries back to Debian changelog format.
pub fn render_changelog(entries: &[ChangelogEntry]) -> String {
    let mut out = String::new();
    for (idx, e) in entries.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&e.package);
        out.push_str(" (");
        out.push_str(&e.version);
        out.push_str(") ");
        out.push_str(&e.distribution);
        if let Some(u) = &e.urgency {
            out.push_str("; urgency=");
            out.push_str(u);
        }
        out.push('\n');
        for (k, v) in &e.fields {
            out.push_str("  ");
            out.push_str(k);
            out.push_str(": ");
            out.push_str(v);
            out.push('\n');
        }
        out.push('\n');
        for c in &e.changes {
            out.push_str("  * ");
            out.push_str(c);
            out.push('\n');
        }
        if let Some(t) = &e.trailer {
            out.push_str(" -- ");
            out.push_str(t);
            out.push('\n');
        }
    }
    out
}

/// Minimal JSON array-of-objects emitter (no serde dependency).
pub fn to_json(entries: &[ChangelogEntry]) -> String {
    fn esc(s: &str) -> String {
        let mut o = String::with_capacity(s.len() + 2);
        for c in s.chars() {
            match c {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                '\n' => o.push_str("\\n"),
                '\r' => o.push_str("\\r"),
                '\t' => o.push_str("\\t"),
                c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                c => o.push(c),
            }
        }
        o
    }
    let mut out = String::from("[\n");
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            out.push_str(",\n");
        }
        out.push_str("  {\n");
        out.push_str(&format!("    \"package\": \"{}\",\n", esc(&e.package)));
        out.push_str(&format!("    \"version\": \"{}\",\n", esc(&e.version)));
        out.push_str(&format!(
            "    \"distribution\": \"{}\",\n",
            esc(&e.distribution)
        ));
        match &e.urgency {
            Some(u) => out.push_str(&format!("    \"urgency\": \"{}\",\n", esc(u))),
            None => out.push_str("    \"urgency\": null,\n"),
        }
        out.push_str("    \"fields\": {");
        for (j, (k, v)) in e.fields.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("\"{}\": \"{}\"", esc(k), esc(v)));
        }
        out.push_str("},\n");
        out.push_str("    \"changes\": [");
        for (j, c) in e.changes.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("\"{}\"", esc(c)));
        }
        out.push_str("],\n");
        match &e.maintainer {
            Some(m) => out.push_str(&format!("    \"maintainer\": \"{}\",\n", esc(m))),
            None => out.push_str("    \"maintainer\": null,\n"),
        }
        match &e.date {
            Some(d) => out.push_str(&format!("    \"date\": \"{}\",\n", esc(d))),
            None => out.push_str("    \"date\": null,\n"),
        }
        match e.timestamp {
            Some(t) => out.push_str(&format!("    \"timestamp\": {},\n", t)),
            None => out.push_str("    \"timestamp\": null,\n"),
        }
        match &e.trailer {
            Some(t) => out.push_str(&format!("    \"trailer\": \"{}\"\n", esc(t))),
            None => out.push_str("    \"trailer\": null\n"),
        }
        out.push_str("  }");
    }
    out.push_str("\n]\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "hello (1.0-1) unstable; urgency=medium\n  bugs=12345\n\n  * initial release\n    with details\n\n -- Jane Doe <jane@example.com>  Mon, 01 Jan 2024 00:00:00 +0000\n\nhello (0.9-1) oldstable; urgency=low\n\n  * first version\n\n -- Jane Doe <jane@example.com>  Sun, 31 Dec 2023 00:00:00 +0000\n";

    #[test]
    fn arrange_sample_act_parse_assert_entries() {
        let e = parse_changelog(SAMPLE).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].package, "hello");
        assert_eq!(e[0].version, "1.0-1");
        assert_eq!(e[0].distribution, "unstable");
        assert_eq!(e[0].urgency.as_deref(), Some("medium"));
        assert_eq!(e[0].fields.get("bugs").map(String::as_str), Some("12345"));
        assert_eq!(e[0].changes, vec!["initial release with details"]);
        assert!(e[0].trailer.as_deref().unwrap().contains("Jane Doe"));
        assert_eq!(e[1].version, "0.9-1");
    }

    #[test]
    fn arrange_roundtrip_act_render_reparse_assert_equal() {
        let e = parse_changelog(SAMPLE).unwrap();
        let rendered = render_changelog(&e);
        let e2 = parse_changelog(&rendered).unwrap();
        assert_eq!(e.len(), e2.len());
        assert_eq!(e[0].changes, e2[0].changes);
        assert_eq!(e[0].version, e2[0].version);
    }

    #[test]
    fn arrange_json_act_emit_assert_valid_shape() {
        let e = parse_changelog(SAMPLE).unwrap();
        let j = to_json(&e);
        assert!(j.starts_with("[\n  {"));
        assert!(j.contains("\"package\": \"hello\""));
        assert!(j.contains("\"urgency\": \"medium\""));
        assert!(j.trim_end().ends_with(']'));
    }

    #[test]
    fn trailerless_entry_still_terminates() {
        // an entry without a `-- ` trailer must end at the next header,
        // not swallow it as a change bullet
        let text = "pkg (2.0-1) unstable; urgency=high\n\n  * big change\n\npkg (1.0-1) oldstable; urgency=low\n\n  * first\n\n -- A <a@b.c>  Mon, 01 Jan 2024 00:00:00 +0000\n";
        let e = parse_changelog(text).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].version, "2.0-1");
        assert_eq!(e[0].changes, vec!["big change"]);
        assert_eq!(e[1].version, "1.0-1");
    }

    #[test]
    fn paren_prose_is_not_a_header() {
        // bullet/prose lines with parens must not be mistaken for the
        // next entry's header
        let text = "pkg (1.0-1) unstable\n\n  * fix crash(foo) here.\n  * update(bar) docs.\n\n -- A <a@b.c>  Mon, 01 Jan 2024 00:00:00 +0000\n";
        let e = parse_changelog(text).unwrap();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].changes.len(), 2);
    }

    #[test]
    fn arrange_garbage_act_parse_assert_error() {
        assert!(parse_changelog("no parens here\n").is_err());
        assert!(parse_changelog("pkg () unstable\n").is_err());
    }
}

#[cfg(test)]
mod trailer_tests {
    use super::*;

    #[test]
    fn arrange_trailer_act_parse_assert_epoch() {
        // Known-good: 2024-10-02 14:40:51 +0200 == 1727872851
        let (m, d, t) =
            parse_trailer("Matthias Klose <doko@ubuntu.com>  Wed, 02 Oct 2024 14:40:51 +0200");
        assert_eq!(m.as_deref(), Some("Matthias Klose <doko@ubuntu.com>"));
        assert_eq!(t, Some(1727872851));
        assert!(d.unwrap().contains("Oct"));
    }

    #[test]
    fn arrange_bad_date_act_parse_assert_none() {
        assert_eq!(parse_rfc2822_date("not a date"), None);
        assert_eq!(parse_rfc2822_date(""), None);
    }
}
