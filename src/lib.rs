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

use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    pub package: String,
    pub version: String,
    pub distribution: String,
    pub urgency: Option<String>,
    /// Extra header fields found between the header line and the first
    /// blank line or `* ` bullet, in file order (e.g. `bug`, `Closes`).
    pub fields: Vec<(String, String)>,
    /// Change bullets — `* ` markers stripped, continuation lines joined.
    pub changes: Vec<String>,
    /// Raw stanza lines (header + body, no trailer, no trailing blanks)
    /// — the source of the deb822 `Changes:` field.
    pub stanza: Vec<String>,
    /// Trailer after `-- `, verbatim (maintainer + date).
    pub trailer: Option<String>,
    /// Maintainer name+email parsed from the trailer.
    pub maintainer: Option<String>,
    /// Date string parsed from the trailer.
    pub date: Option<String>,
    /// Unix timestamp computed from the trailer date.
    pub timestamp: Option<i64>,
    /// Set when the entry ended without a `-- ` trailer: the 1-based
    /// line number where the next heading starts, or the last line
    /// number at EOF. Real dpkg-parsechangelog warns about this.
    pub missing_trailer: Option<(usize, Option<String>)>,
}

impl ChangelogEntry {
    /// Look up a parsed header field by name (case-insensitive).
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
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

/// Parse the header line: `pkg (version) distribution[; attrs ...]`.
/// Returns (package, version, distribution, urgency). Real
/// dpkg-parsechangelog recognizes only `urgency=` among `;` attributes
/// (value = non-whitespace run, so `urgency=low; foo=bar` yields `low;`)
/// and drops everything else.
fn parse_header(line: &str) -> Result<(String, String, String, Option<String>), String> {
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
    // Only `urgency=` is meaningful; its value runs to the next
    // whitespace, so a trailing `;` stays attached (`low;`).
    let urgency = semi_fields
        .match_indices("urgency=")
        .map(|(p, _)| p)
        .find(|&p| p == 0 || matches!(semi_fields.as_bytes()[p - 1], b';' | b' ' | b'\t'))
        .and_then(|p| {
            semi_fields[p + "urgency=".len()..]
                .split_whitespace()
                .next()
                .map(str::to_string)
        })
        .filter(|s| !s.is_empty());
    Ok((package, version, distribution, urgency))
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
        let header = parse_header(lines[i]).map_err(|m| ParseError {
            line: header_line,
            message: m,
        })?;
        i += 1;

        let mut entry = ChangelogEntry {
            package: header.0,
            version: header.1,
            distribution: header.2,
            urgency: header.3,
            fields: Vec::new(),
            changes: Vec::new(),
            stanza: vec![lines[i - 1].trim_end().to_string()],
            trailer: None,
            maintainer: None,
            date: None,
            timestamp: None,
            missing_trailer: None,
        };

        // Body: header fields (indented, before first blank/`*`/`--`),
        // then `* ` bullets with continuations, then `-- ` trailer.
        let mut seen_blank = false;
        let mut in_bullets = false;
        let mut current_bullet: Option<String> = None;
        let mut trailer_lines: Vec<String> = Vec::new();
        let mut in_trailer = false;
        let mut next_heading: Option<(usize, String)> = None;

        while i < lines.len() {
            let raw = lines[i];
            let trimmed = raw.trim_end();
            i += 1;

            if trimmed.trim().is_empty() {
                seen_blank = true;
                entry.stanza.push(String::new());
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
                next_heading = Some((i + 1, trimmed.to_string()));
                break;
            }

            entry.stanza.push(trimmed.to_string());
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
                    push_field(&mut entry.fields, k, v.trim());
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
                    push_field(&mut entry.fields, k, v);
                    continue;
                }
            }
            // Unrecognized indented line — skip.
        }
        if trailer_lines.is_empty() {
            entry.missing_trailer = Some(match &next_heading {
                Some((line, text)) => (*line, Some(text.clone())),
                None => (lines.len(), None),
            });
        }
        while entry.stanza.last().is_some_and(|l| l.trim().is_empty()) {
            entry.stanza.pop();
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

/// Record a parsed header field. Real dpkg-parsechangelog recognizes
/// only `Closes:` among changelog header fields: the name is canonicalized
/// to `Closes`, `#`-prefixed bug numbers are stripped, comma/space
/// separated values merge into one space-separated list, and duplicates
/// are dropped. All other fields stay in the stanza/`Changes:` only.
fn push_field(fields: &mut Vec<(String, String)>, key: &str, value: &str) {
    if !key.eq_ignore_ascii_case("closes") {
        return;
    }
    let tokens: Vec<&str> = value
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(|t| t.trim_start_matches('#'))
        .filter(|t| !t.is_empty())
        .collect();
    if let Some((_, existing)) = fields.iter_mut().find(|(k, _)| k == "Closes") {
        for t in tokens {
            if !existing.split_whitespace().any(|e| e == t) {
                if !existing.is_empty() {
                    existing.push(' ');
                }
                existing.push_str(t);
            }
        }
    } else {
        fields.push(("Closes".to_string(), tokens.join(" ")));
    }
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

// ---------- Debian version comparison (dpkg policy §5.6.12) ----------

/// Compare two Debian versions: `[epoch:]upstream[-revision]`.
/// Unparseable input compares as the empty version.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    fn split(v: &str) -> (u64, &str, &str) {
        let v = v.trim();
        let (epoch, rest) = match v.split_once(':') {
            Some((e, r)) => (e.parse().unwrap_or(0), r),
            None => (0, v),
        };
        match rest.rsplit_once('-') {
            Some((u, r)) => (epoch, u, r),
            None => (epoch, rest, ""),
        }
    }
    let (ea, ua, ra) = split(a);
    let (eb, ub, rb) = split(b);
    ea.cmp(&eb)
        .then_with(|| verrevcmp(ua, ub))
        .then_with(|| verrevcmp(ra, rb))
}

/// Debian verrevcmp (dpkg `verrevcmp.c`): `~` sorts before everything
/// incl. end-of-string; non-alphanumerics sort after alphanumerics;
/// digit runs compare numerically after leading-zero stripping.
fn verrevcmp(a: &str, b: &str) -> Ordering {
    use Ordering::*;
    // order(): NUL→0, '~'→-1, alnum→ASCII, other→ASCII+256.
    fn order(c: u8) -> i32 {
        match c {
            0 => 0,
            b'~' => -1,
            c if c.is_ascii_alphanumeric() => c as i32,
            c => c as i32 + 256,
        }
    }
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        let mut first_diff = 0i32;
        // Non-digit portions, char by char (digits compare via order()).
        while a.first().is_some_and(|c| !c.is_ascii_digit())
            || b.first().is_some_and(|c| !c.is_ascii_digit())
        {
            let ac = order(*a.first().unwrap_or(&0));
            let bc = order(*b.first().unwrap_or(&0));
            if ac != bc {
                return if ac < bc { Less } else { Greater };
            }
            if !a.is_empty() {
                a = &a[1..];
            }
            if !b.is_empty() {
                b = &b[1..];
            }
        }
        // Skip leading zeros, then compare digit runs: first differing
        // digit decides; a longer remaining run is greater.
        while a.first() == Some(&b'0') {
            a = &a[1..];
        }
        while b.first() == Some(&b'0') {
            b = &b[1..];
        }
        while a.first().is_some_and(u8::is_ascii_digit) && b.first().is_some_and(u8::is_ascii_digit)
        {
            if first_diff == 0 {
                first_diff = *a.first().unwrap() as i32 - *b.first().unwrap() as i32;
            }
            a = &a[1..];
            b = &b[1..];
        }
        if a.first().is_some_and(u8::is_ascii_digit) {
            return Greater;
        }
        if b.first().is_some_and(u8::is_ascii_digit) {
            return Less;
        }
        if first_diff != 0 {
            return if first_diff < 0 { Less } else { Greater };
        }
        if a.is_empty() && b.is_empty() {
            return Equal;
        }
    }
}

// ---------- deb822 output ----------

/// The `Changes:` field value for a selection of entries, matching real
/// dpkg-parsechangelog: leading newline; each entry contributes its
/// header line, an inserted `.` separator line, then the body lines
/// verbatim (outer blank lines stripped, interior blanks encoded as
/// `.`); entries are joined by a `.` line.
pub fn changes_value(entries: &[ChangelogEntry]) -> String {
    fn encode_entry(e: &ChangelogEntry) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(header) = e.stanza.first() {
            lines.push(header.clone());
        }
        lines.push(".".to_string());
        let body = &e.stanza[1.min(e.stanza.len())..];
        let start = body.iter().position(|l| !l.trim().is_empty()).unwrap_or(body.len());
        let end = body
            .iter()
            .rposition(|l| !l.trim().is_empty())
            .map(|p| p + 1)
            .unwrap_or(start);
        for line in &body[start..end] {
            if line.trim().is_empty() {
                lines.push(".".to_string());
            } else {
                lines.push(line.clone());
            }
        }
        lines
    }
    let mut v = String::from("\n");
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            v.push_str("\n.\n");
        }
        for (j, line) in encode_entry(e).iter().enumerate() {
            if j > 0 {
                v.push('\n');
            }
            v.push_str(line);
        }
    }
    v
}

/// Emit the metadata fields shared by `dpkg` and `rfc822` formats for
/// one entry (no `Changes:` — caller appends it).
fn push_metadata(out: &mut String, e: &ChangelogEntry) {
    out.push_str("Source: ");
    out.push_str(&e.package);
    out.push('\n');
    out.push_str("Version: ");
    out.push_str(&e.version);
    out.push('\n');
    out.push_str("Distribution: ");
    out.push_str(&e.distribution);
    out.push('\n');
    if let Some(u) = &e.urgency {
        out.push_str("Urgency: ");
        out.push_str(u);
        out.push('\n');
    }
    if let Some(m) = &e.maintainer {
        out.push_str("Maintainer: ");
        out.push_str(m);
        out.push('\n');
    }
    if let Some(t) = e.timestamp {
        out.push_str("Timestamp: ");
        out.push_str(&t.to_string());
        out.push('\n');
    }
    if let Some(d) = &e.date {
        out.push_str("Date: ");
        out.push_str(d);
        out.push('\n');
    }
    for (k, v) in &e.fields {
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push('\n');
    }
}

/// Append a `Changes:` deb822 field for `value` (a `changes_value`).
fn push_changes_field(out: &mut String, value: &str) {
    out.push_str("Changes:\n");
    // value always begins with '\n'; every following line is a
    // continuation prefixed with one space.
    for line in value.split('\n').skip(1) {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
}

/// `dpkg` output format (the default): a single stanza whose metadata
/// comes from the first selected entry and whose `Changes:` field
/// contains every selected entry's stanza.
pub fn render_dpkg(entries: &[ChangelogEntry]) -> String {
    let Some(first) = entries.first() else {
        return String::new();
    };
    let mut out = String::new();
    push_metadata(&mut out, first);
    push_changes_field(&mut out, &changes_value(entries));
    out
}

/// `rfc822` output format: one stanza per selected entry.
pub fn render_rfc822(entries: &[ChangelogEntry]) -> String {
    let mut out = String::new();
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        push_metadata(&mut out, e);
        push_changes_field(&mut out, &changes_value(std::slice::from_ref(e)));
    }
    out
}

/// Value of a named field across the selection, for `-S/--show-field`.
/// Returns None for unknown fields (real prints nothing, exit 0).
pub fn show_field(entries: &[ChangelogEntry], name: &str) -> Option<String> {
    let lname = name.to_ascii_lowercase();
    match lname.as_str() {
        "source" => Some(entries.first()?.package.clone()),
        "version" => Some(entries.first()?.version.clone()),
        "distribution" => Some(entries.first()?.distribution.clone()),
        "urgency" => Some(entries.first()?.urgency.clone()?),
        "maintainer" => Some(entries.first()?.maintainer.clone()?),
        "timestamp" => Some(entries.first()?.timestamp?.to_string()),
        "date" => Some(entries.first()?.date.clone()?),
        "changes" if !entries.is_empty() => Some(changes_value(entries)),
        _ => entries
            .first()
            .and_then(|e| e.field(name))
            .map(str::to_string),
    }
}

// ---------- range selection (Dpkg::Changelog::_data_range port) ----------

/// Range options mirroring real dpkg-parsechangelog's `--since/--until/
/// --from/--to/--count/--offset/--all/--reverse`.
#[derive(Debug, Clone, Default)]
pub struct RangeOptions {
    pub since: Option<String>,
    pub until: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub count: Option<i64>,
    pub offset: Option<i64>,
    pub all: bool,
    pub reverse: bool,
}

fn version_eq(a: &str, b: &str) -> bool {
    a == b
}

/// Whether the range selects everything (real `_is_full_range`).
fn is_full_range(o: &RangeOptions, count: Option<i64>) -> bool {
    if o.all {
        return true;
    }
    !(o.since.is_some()
        || o.until.is_some()
        || o.from.is_some()
        || o.to.is_some()
        || count.is_some()
        || o.offset.is_some())
}

/// Simulate the parser's `abort_early`: real dpkg-parsechangelog stops
/// reading the changelog once enough entries are guaranteed, which
/// affects both the entry set and the version list used for snapping.
/// Returns the number of leading entries that would have been parsed.
fn abort_keep(entries: &[ChangelogEntry], o: &RangeOptions, count: Option<i64>) -> usize {
    if is_full_range(o, count) {
        return entries.len();
    }
    let off = o.offset.unwrap_or(0);
    let cnt = count.unwrap_or(0);
    if off < 0 || cnt < 0 {
        return entries.len();
    }
    if count.is_some() {
        // abort once parsed count exceeds the computed end index
        let keep = off.max(0) as usize + (cnt.max(1)) as usize;
        return keep.min(entries.len());
    }
    if o.since.is_some() || o.from.is_some() {
        for (i, e) in entries.iter().enumerate() {
            if o.since.as_deref().is_some_and(|s| version_eq(&e.version, s))
                || o.from.as_deref().is_some_and(|f| version_eq(&e.version, f))
            {
                return i + 1;
            }
        }
    }
    entries.len()
}

/// Select entries per real `_sanitize_range` + `_data_range`.
/// Returns (selected entries in output order, warning messages).
pub fn select_entries(
    entries: &[ChangelogEntry],
    opts: &RangeOptions,
) -> (Vec<ChangelogEntry>, Vec<String>) {
    let mut warnings = Vec::new();
    // changelog_parse: count defaults to 1 only when no range option
    // (including --reverse/--all) was given at all.
    let any_opt = opts.since.is_some()
        || opts.until.is_some()
        || opts.from.is_some()
        || opts.to.is_some()
        || opts.count.is_some()
        || opts.offset.is_some()
        || opts.reverse
        || opts.all;
    let count = if any_opt { opts.count } else { Some(1) };

    if is_full_range(opts, count) {
        let mut res: Vec<ChangelogEntry> = entries.to_vec();
        if opts.reverse {
            res.reverse();
        }
        return (res, warnings);
    }

    // Parser aborts early; sanitize operates on the truncated data.
    let keep = abort_keep(entries, opts, count);
    let data: Vec<ChangelogEntry> = entries[..keep].to_vec();

    // ---- _sanitize_range ----
    let mut since = opts.since.clone();
    let mut until = opts.until.clone();
    let mut from = opts.from.clone();
    let mut to = opts.to.clone();
    let mut offset = opts.offset;
    let cnt = count;

    // Real order: bare offset is dropped first, then count/offset
    // suppresses all version-range options.
    if offset.is_some() && cnt.is_none() {
        warnings.push("'offset' without 'count' has no effect".into());
        offset = None;
    }
    if (cnt.is_some() || offset.is_some())
        && (from.is_some() || since.is_some() || to.is_some() || until.is_some())
    {
        warnings.push(
            "you can't combine 'count' or 'offset' with any other range option".into(),
        );
        from = None;
        since = None;
        to = None;
        until = None;
    }
    if from.is_some() && since.is_some() {
        warnings.push("you can only specify one of 'from' and 'since', using 'since'".into());
        from = None;
    }
    if to.is_some() && until.is_some() {
        warnings.push("you can only specify one of 'to' and 'until', using 'until'".into());
        to = None;
    }

    // Version list in file order (newest first).
    let versions: Vec<&str> = data.iter().map(|e| e.version.as_str()).collect();
    let version_exists = |v: &str| versions.iter().any(|x| *x == v);

    if let Some(s) = &since {
        if !version_exists(s) {
            warnings.push(format!(
                "'since' option specifies non-existing version '{}'",
                s
            ));
            warnings.push("use newest entry that is earlier than the one specified".into());
            // first version in file order strictly earlier than s
            let mut snapped = None;
            for v in &versions {
                if compare_versions(v, s) == Ordering::Less {
                    snapped = Some((*v).to_string());
                    break;
                }
            }
            match snapped {
                Some(v) => since = Some(v),
                None => {
                    warnings.push("none found, starting from the oldest entry".into());
                    since = None;
                    from = versions.last().map(|s| (*s).to_string());
                }
            }
        }
    }
    for (name, slot) in [("from", &mut from), ("until", &mut until)] {
        if let Some(v) = slot.clone() {
            if !version_exists(&v) {
                warnings.push(format!(
                    "'{}' option specifies non-existing version '{}'",
                    name, v
                ));
                warnings.push("use oldest entry that is later than the one specified".into());
                // last version in file order strictly greater than v
                let mut oldest = None;
                for ver in &versions {
                    if compare_versions(ver, &v) == Ordering::Greater {
                        oldest = Some((*ver).to_string());
                    }
                }
                match oldest {
                    Some(o) => *slot = Some(o),
                    None => {
                        warnings.push(format!(
                            "no such entry found, ignoring '{}' parameter '{}'",
                            name, v
                        ));
                        *slot = None;
                    }
                }
            }
        }
    }
    if let Some(t) = &to {
        if !version_exists(t) {
            warnings.push(format!("'to' option specifies non-existing version '{}'", t));
            warnings.push("use newest entry that is earlier than the one specified".into());
            let mut snapped = None;
            for v in &versions {
                if compare_versions(v, t) == Ordering::Less {
                    snapped = Some((*v).to_string());
                    break;
                }
            }
            match snapped {
                Some(v) => to = Some(v),
                None => {
                    warnings.push(format!(
                        "no such entry found, ignoring 'to' parameter '{}'",
                        t
                    ));
                    to = None;
                }
            }
        }
    }
    if since.as_deref().is_some_and(|s| {
        data.first().is_some_and(|e| version_eq(&e.version, s))
    }) {
        warnings.push(format!(
            "'since' option specifies most recent version '{}', ignoring",
            since.as_deref().unwrap()
        ));
        since = None;
    }
    if until.as_deref().is_some_and(|u| {
        data.last().is_some_and(|e| version_eq(&e.version, u))
    }) {
        warnings.push(format!(
            "'until' option specifies oldest version '{}', ignoring",
            until.as_deref().unwrap()
        ));
        until = None;
    }

    // ---- _data_range ----
    let last_idx = data.len() as i64 - 1;
    let mut result: Vec<ChangelogEntry> = Vec::new();
    if let Some(c) = cnt {
        // count/offset → start/end indices (perl semantics)
        let mut off = offset.unwrap_or(0);
        if off > 0 {
            off -= (c < 0) as i64;
        } else if off < 0 {
            off = last_idx + (c > 0) as i64 + off;
        } else if c < 0 {
            off = last_idx;
        }
        let mut start = off;
        let mut end = off;
        if c < 0 {
            start += c + 1;
        } else if c > 0 {
            end += c - 1;
        }
        if start < 0 {
            start = 0;
        }
        if start > last_idx || data.is_empty() {
            // empty selection
        } else {
            if end > last_idx {
                end = last_idx;
            }
            if end < 0 {
                // empty
            } else {
                if end < start {
                    end = start;
                }
                result = data[start as usize..=end as usize].to_vec();
            }
        }
    } else {
        let mut include = !(to.is_some() || until.is_some());
        for e in &data {
            let v = e.version.as_str();
            if to.as_deref().is_some_and(|t| version_eq(v, t)) {
                include = true;
            }
            if since.as_deref().is_some_and(|s| version_eq(v, s)) {
                break;
            }
            if include {
                result.push(e.clone());
            }
            if until.as_deref().is_some_and(|u| version_eq(v, u)) {
                include = true;
            }
            if from.as_deref().is_some_and(|f| version_eq(v, f)) {
                break;
            }
        }
    }

    if opts.reverse {
        result.reverse();
    }
    (result, warnings)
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
        // Only `Closes` is a recognized changelog field; `bugs=12345`
        // stays in the stanza only, like real dpkg-parsechangelog.
        assert_eq!(e[0].field("bugs"), None);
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
mod version_tests {
    use super::*;

    #[test]
    fn arrange_debian_versions_act_cmp_assert_dpkg_order() {
        // Cases verified pair-for-pair against `dpkg --compare-versions`.
        assert_eq!(compare_versions("1.0", "1.0"), Ordering::Equal);
        assert_eq!(compare_versions("1:1.0", "2.0"), Ordering::Greater); // epoch
        assert_eq!(compare_versions("1.0~beta", "1.0"), Ordering::Less); // ~
        assert_eq!(compare_versions("2.10", "2.9"), Ordering::Greater); // numeric
        assert_eq!(compare_versions("1.0-1", "1.0"), Ordering::Greater); // rev > none
        assert_eq!(compare_versions("1.0-0", "1.0"), Ordering::Equal); // "-0" == none
        assert_eq!(compare_versions("1a", "11"), Ordering::Less);
        assert_eq!(compare_versions("1.0a10", "1.0a9"), Ordering::Greater);
        assert_eq!(
            compare_versions("1.0+really2.0-1", "1.0-1"),
            Ordering::Greater
        );
        assert_eq!(compare_versions("0~", "0"), Ordering::Less);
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
