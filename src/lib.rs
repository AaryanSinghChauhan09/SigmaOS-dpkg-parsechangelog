// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
//! SigmaOS-dpkg-parsechangelog: line-oriented changelog parser and formatter.
//!
//! Implements heading detection, trailer detection, ancient-format delimiter,
//! comment/RCS skipping, `abort_early` range truncation, and structured
//! `parse_error` diagnostics. Output formats `dpkg` and `rfc822` emit
//! coalesced/per-entry deb822 controls with canonical field ordering.
//! multiline encoding.

use std::cmp::Ordering;

// ============================ entry model ============================

/// One parsed changelog entry. Fields mirror `Dpkg::Changelog::Entry::Debian`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    /// Source package name from the heading (`header_source`).
    pub package: String,
    /// Version string from the heading (`header_version`), "" when the
    /// heading was absent or the version failed validation.
    pub version: String,
    /// Space-joined target distributions (`header_dists`).
    pub distribution: String,
    /// Resolved urgency: `Urgency` header option, cut at first
    /// whitespace and lowercased (`get_urgency`). None → `unknown`.
    pub urgency: Option<String>,
    /// `;`-separated heading options, capitalized, in file order —
    /// includes `Urgency`, `Binary-Only`, `X*-*` and unknown keys.
    pub header_fields: Vec<(String, String)>,
    /// Raw `changes` part: every change-data line verbatim (leading
    /// whitespace kept, blank lines as empty strings), with pending
    /// blank runs prepended before each line.
    pub change_lines: Vec<String>,
    /// Raw heading line (the whole `pkg (ver) dist; opts` text), ""
    /// for entries built without a heading.
    pub header_line: String,
    /// Raw trailer line including the ` -- ` prefix.
    pub trailer_line: Option<String>,
    /// `Name <email>` reconstructed from the trailer captures.
    pub maintainer: Option<String>,
    /// Trailer timestamp text (`$4`: optional weekday + date-time).
    pub date: Option<String>,
    /// Unix epoch from the trailer date-time (`%z` applied).
    pub timestamp: Option<i64>,
    /// Bug numbers from `find_closes` over the change text,
    /// deduplicated and sorted numerically.
    pub closes: Vec<String>,
    /// True for the synthesized `unknown (unknownN) unknown` heading
    /// created by the missed-header recovery path — its fields are
    /// never parsed, exactly like the reference.
    pub synthetic_header: bool,
    /// Whether the entry had a heading part at all (drives `is_empty`).
    pub has_header: bool,
    /// Whether a trailer part was seen (drives `is_empty`).
    pub has_trailer: bool,
}

impl ChangelogEntry {
    /// `get_dpkg_changes`: "\n" + heading + "\n\n" + change lines.
    pub fn dpkg_changes(&self) -> String {
        let header = self.header_line.trim_end();
        let mut v = String::with_capacity(header.len() + self.change_lines.len() * 8 + 4);
        v.push('\n');
        v.push_str(header);
        v.push_str("\n\n");
        for (i, l) in self.change_lines.iter().enumerate() {
            if i > 0 {
                v.push('\n');
            }
            v.push_str(l);
        }
        v
    }

    /// Launchpad bug numbers from `lp: #N` mentions in the change text
    /// (Ubuntu vendor hook `find_launchpad_closes`).
    pub fn launchpad_bugs(&self) -> Vec<String> {
        find_launchpad_closes(&self.change_lines.join("\n"))
    }
}

// ======================= line classification =========================

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}')
}

/// Position of the first non-whitespace char, or line length.
fn first_nonws(line: &str) -> usize {
    line.char_indices()
        .find(|(_, c)| !is_ws(*c))
        .map(|(i, _)| i)
        .unwrap_or(line.len())
}

/// `match_header`: `name (version) dists; options` — case-insensitive.
/// Returns (package, version, dists_raw, options).
fn match_header(line: &str) -> Option<(String, String, String, String)> {
    let b = line.as_bytes();
    let mut i = 0;
    // package: \w[-+0-9a-z.]*  (case-insensitive)
    let start = i;
    let first = *b.first()?;
    if !(first.is_ascii_alphanumeric() || first == b'_') {
        return None;
    }
    i += 1;
    while i < b.len() {
        let c = b[i].to_ascii_lowercase();
        // \w[-+0-9a-z.]* — underscore allowed only as FIRST char
        if c.is_ascii_alphanumeric() || c == b'-' || c == b'+' || c == b'.' {
            i += 1;
        } else {
            break;
        }
    }
    let package = &line[start..i];
    // literal " ("
    if !line[i..].starts_with(" (") {
        return None;
    }
    i += 2;
    // version: [^() \t]+
    let vstart = i;
    while i < b.len() && b[i] != b'(' && b[i] != b')' && b[i] != b' ' && b[i] != b'\t' {
        i += 1;
    }
    if i == vstart {
        return None;
    }
    let version = &line[vstart..i];
    if i >= b.len() || b[i] != b')' {
        return None;
    }
    i += 1;
    // dists: one or more (\s+ namechars+)
    let dstart = i;
    loop {
        // require whitespace then namechars
        let mut j = i;
        let mut saw_ws = false;
        while j < b.len() && is_ws(b[j] as char) {
            saw_ws = true;
            j += 1;
        }
        if !saw_ws {
            break;
        }
        let nstart = j;
        while j < b.len() {
            let c = b[j].to_ascii_lowercase();
            if c.is_ascii_alphanumeric() || c == b'-' || c == b'+' || c == b'.' {
                j += 1;
            } else {
                break;
            }
        }
        if j == nstart {
            break;
        }
        i = j;
    }
    if i == dstart {
        return None;
    }
    let dists = &line[dstart..i];
    // literal ';'
    if i >= b.len() || b[i] != b';' {
        return None;
    }
    i += 1;
    // options: ;\s*(.*?)\s*$ — everything after ';' minus surrounding ws
    let opts = line[i..].trim();
    // dists must be non-empty runs already validated; also each dist
    // run must contain only namechars — the loop above guarantees it.
    Some((
        package.to_string(),
        version.to_string(),
        dists.trim().to_string(),
        opts.to_string(),
    ))
}

/// Trailer captures mirroring `$regex_trailer` groups:
/// $1 maintainer name, $2 email, $3 blanks, $4 full date text,
/// $5 weekday-with-comma group, $6 weekday name, $7 date-time, $8 month.
struct TrailerParts {
    maintainer: String,
    email: String,
    blanks: String,
    date_full: String,
    weekday: Option<String>,
    date_time: String,
    month: String,
}

/// Perl `\w` for trailer purposes: `[A-Za-z0-9_]`.
fn is_perl_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Does `s` match the trailer date tail `\s*$`-anchored:
/// `((\w+,\s*)?\d{1,2}\s+\w+\s+\d{4}\s+\d{1,2}:\d\d:\d\d\s+[-+]\d{4})\s*$`
/// Returns (weekday_name, month, date_time_text) on match.
fn match_trailer_date(s: &str) -> Option<(Option<String>, String, String)> {
    let s = s.trim_end();
    // optional weekday: \w+ , \s*
    let mut rest = s;
    let mut weekday = None;
    if let Some(comma) = s.find(',') {
        let before = &s[..comma];
        if !before.is_empty()
            && before.chars().all(is_perl_word)
            && s[comma + 1..].starts_with(|c: char| is_ws(c))
            || s[comma + 1..].is_empty()
        {
            // \s* after comma — zero or more whitespace
            let after_comma = &s[comma + 1..];
            let ws_len = after_comma
                .char_indices()
                .find(|(_, c)| !is_ws(*c))
                .map(|(i, _)| i)
                .unwrap_or(after_comma.len());
            let candidate = &after_comma[ws_len..];
            if !candidate.is_empty() && candidate.as_bytes()[0].is_ascii_digit() {
                weekday = Some(before.to_string());
                rest = candidate;
            }
        }
    }
    // datetime: \d{1,2}\s+\w+\s+\d{4}\s+\d{1,2}:\d\d:\d\d\s+[-+]\d{4}
    let b = rest.as_bytes();
    let mut i = 0usize;
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == ds || i - ds > 2 {
        return None;
    }
    let day = &rest[ds..i];
    if i >= b.len() || !is_ws(b[i] as char) {
        return None;
    }
    while i < b.len() && is_ws(b[i] as char) {
        i += 1;
    }
    let ms = i;
    while i < b.len() && is_perl_word(b[i] as char) {
        i += 1;
    }
    if i == ms {
        return None;
    }
    let month = &rest[ms..i];
    if i >= b.len() || !is_ws(b[i] as char) {
        return None;
    }
    while i < b.len() && is_ws(b[i] as char) {
        i += 1;
    }
    let ys = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i - ys != 4 {
        return None;
    }
    if i >= b.len() || !is_ws(b[i] as char) {
        return None;
    }
    while i < b.len() && is_ws(b[i] as char) {
        i += 1;
    }
    // \d{1,2}:\d\d:\d\d
    let hs = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == hs || i - hs > 2 || i >= b.len() || b[i] != b':' {
        return None;
    }
    i += 1;
    for _ in 0..2 {
        if i >= b.len() || !b[i].is_ascii_digit() {
            return None;
        }
        i += 1;
    }
    if i >= b.len() || b[i] != b':' {
        return None;
    }
    i += 1;
    for _ in 0..2 {
        if i >= b.len() || !b[i].is_ascii_digit() {
            return None;
        }
        i += 1;
    }
    if i >= b.len() || !is_ws(b[i] as char) {
        return None;
    }
    while i < b.len() && is_ws(b[i] as char) {
        i += 1;
    }
    // [-+]\d{4}
    if i >= b.len() || (b[i] != b'+' && b[i] != b'-') {
        return None;
    }
    i += 1;
    let tzs = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i - tzs != 4 {
        return None;
    }
    if i != b.len() {
        return None; // \s*$ — trailing ws was trimmed, so must be EOL
    }
    let _ = day;
    let _ = hs;
    Some((weekday, month.to_string(), rest.to_string()))
}

/// `match_trailer`: ` -- name <email> blanks [weekday,] date-time`.
/// Mirrors `$regex_trailer` including greedy `.*` backtracking over
/// ` <`/`>` positions.
fn match_trailer(line: &str) -> Option<TrailerParts> {
    let rest = line.strip_prefix(" -- ")?;
    // $1 (.*) \< (.*) \> : try " <" positions from last to first,
    // ">" positions from last to first within each.
    let mut lt_positions: Vec<usize> = Vec::new();
    let mut scan = 0usize;
    while let Some(p) = rest[scan..].find(" <") {
        lt_positions.push(scan + p);
        scan += p + 1;
    }
    for &lt in lt_positions.iter().rev() {
        let maintainer = &rest[..lt];
        let after_lt = &rest[lt + 2..];
        let mut gt_scan = 0usize;
        let mut gt_positions: Vec<usize> = Vec::new();
        while let Some(p) = after_lt[gt_scan..].find('>') {
            gt_positions.push(gt_scan + p);
            gt_scan += p + 1;
        }
        for &gt in gt_positions.iter().rev() {
            let email = &after_lt[..gt];
            let tail = &after_lt[gt + 1..];
            // blanks: (\ \ ?) — exactly one or two spaces
            let tail_b = tail.as_bytes();
            if tail_b.is_empty() || tail_b[0] != b' ' {
                continue;
            }
            let blanks_len = if tail_b.len() > 1 && tail_b[1] == b' ' {
                2
            } else {
                1
            };
            let datepart = &tail[blanks_len..];
            if datepart.trim().is_empty() {
                continue;
            }
            if let Some((weekday, month, date_time)) = match_trailer_date(datepart) {
                // $4 = weekday-part + date-time, preserving original text
                // from start of datepart to end (trailing ws excluded).
                let date_full = datepart.trim_end().to_string();
                return Some(TrailerParts {
                    maintainer: maintainer.to_string(),
                    email: email.to_string(),
                    blanks: " ".repeat(blanks_len),
                    date_full,
                    weekday,
                    date_time,
                    month,
                });
            }
        }
    }
    None
}

/// `ancient_delimiter_re` — old-style changelog headers that switch the
/// parser into unparsed-tail mode.
/// perl `\w` = [A-Za-z0-9_]; `\s` = [ \t\n\r\x0b\x0c].
fn pw(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// `\s+.*\s+[<\(].*[\)>]` — the shared tail of ancient alternatives a/b.
/// `t` starts at the whitespace right after the date part.
fn ancient_tail(t: &str) -> bool {
    let b = t.as_bytes();
    if b.is_empty() || !is_ws(b[0] as char) {
        return false;
    }
    // exists q>=2: t[q] in {<,(} , t[q-1] ws ; exists r>q: t[r] in {>,)}
    for q in 2..b.len() {
        if (b[q] == b'<' || b[q] == b'(')
            && is_ws(b[q - 1] as char)
            && b[q + 1..].iter().any(|&c| c == b'>' || c == b')')
        {
            return true;
        }
    }
    false
}

/// Match `\w+` at pos; return end or None.
fn m_word(s: &str, mut p: usize) -> Option<usize> {
    let b = s.as_bytes();
    let st = p;
    while p < b.len() && pw(b[p]) {
        p += 1;
    }
    (p > st).then_some(p)
}

/// Match `\s+` at pos; return end or None.
fn m_ws(s: &str, mut p: usize) -> Option<usize> {
    let b = s.as_bytes();
    let st = p;
    while p < b.len() && is_ws(b[p] as char) {
        p += 1;
    }
    (p > st).then_some(p)
}

/// Match `\d{1,2}` — returns both possible end positions (2 then 1).
fn m_d12(s: &str, p: usize) -> Vec<usize> {
    let b = s.as_bytes();
    let mut v = Vec::new();
    if p + 1 < b.len() && b[p].is_ascii_digit() && b[p + 1].is_ascii_digit() {
        v.push(p + 2);
    }
    if p < b.len() && b[p].is_ascii_digit() {
        v.push(p + 1);
    }
    v
}

/// `\d{1,2}:\d{1,2}:\d{1,2}` — all 1-2 digit fields.
fn m_hms(s: &str, p: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for h in m_d12(s, p) {
        if h >= s.len() || s.as_bytes()[h] != b':' {
            continue;
        }
        for m in m_d12(s, h + 1) {
            if m >= s.len() || s.as_bytes()[m] != b':' {
                continue;
            }
            for sec in m_d12(s, m + 1) {
                out.push(sec);
            }
        }
    }
    out
}

/// Alternative a: expanded-date GNU header.
/// `^\w+\s+\w+\s+\d{1,2} \d{1,2}:\d{1,2}:\d{1,2}\s+[\w\s]*\d{4}\s+.*\s+[<\(].*[\)>]`
fn ancient_a(s: &str) -> bool {
    let b = s.as_bytes();
    let Some(mut p) = m_word(s, 0) else {
        return false;
    };
    let Some(q) = m_ws(s, p) else { return false };
    p = q;
    let Some(q) = m_word(s, p) else { return false };
    p = q;
    let Some(q) = m_ws(s, p) else { return false };
    p = q;
    // day \d{1,2} then literal ' '
    for d in m_d12(s, p) {
        if d < b.len() && b[d] == b' ' {
            for t in m_hms(s, d + 1) {
                let Some(q) = m_ws(s, t) else { continue };
                // [\w\s]*\d{4}: find k in the [\w\s] run with 4 digits
                // then a ws char (the outer \s+).
                let mut k = q;
                while k < b.len() && (pw(b[k]) || is_ws(b[k] as char)) {
                    if k + 4 < b.len()
                        && b[k..k + 4].iter().all(u8::is_ascii_digit)
                        && is_ws(b[k + 4] as char)
                        && ancient_tail(&s[k + 4..])
                    {
                        return true;
                    }
                    k += 1;
                }
            }
        }
    }
    false
}

/// Alternative b: old GNU expanded-date header.
/// `^\w+\s+\w+\s+\d{1,2},?\s*\d{4}\s+.*\s+[<\(].*[\)>]`
fn ancient_b(s: &str) -> bool {
    let b = s.as_bytes();
    let Some(mut p) = m_word(s, 0) else {
        return false;
    };
    let Some(q) = m_ws(s, p) else { return false };
    p = q;
    let Some(q) = m_word(s, p) else { return false };
    p = q;
    let Some(q) = m_ws(s, p) else { return false };
    p = q;
    for d in m_d12(s, p) {
        let mut q = d;
        if q < b.len() && b[q] == b',' {
            q += 1;
        }
        while q < b.len() && is_ws(b[q] as char) {
            q += 1;
        }
        if q + 4 <= b.len()
            && b[q..q + 4].iter().all(u8::is_ascii_digit)
            && q + 4 < b.len()
            && is_ws(b[q + 4] as char)
            && ancient_tail(&s[q + 4..])
        {
            return true;
        }
    }
    false
}

/// `ancient_delimiter_re` — old-style changelog headers that switch the
/// parser into unparsed-tail mode.
fn is_ancient_delimiter(line: &str) -> bool {
    let l = line;
    let b = l.as_bytes();
    // a/b: ancient date headers ending in <email> or (email)
    if ancient_a(l) || ancient_b(l) {
        return true;
    }
    // Alternative c: `^(?:\w[-+0-9a-z.]*) \((?:[^\(\) \t]+)\)\;?`
    {
        // name: \w then [-+0-9a-z.]* — '_' allowed ONLY as first char
        let mut i = 0usize;
        if i < b.len() && pw(b[i]) {
            i += 1;
            while i < b.len() {
                let c = b[i].to_ascii_lowercase();
                if c.is_ascii_alphanumeric() || c == b'-' || c == b'+' || c == b'.' {
                    i += 1;
                } else {
                    break;
                }
            }
            if i < b.len() && b[i] == b' ' && i + 1 < b.len() && b[i + 1] == b'(' {
                let vs = i + 2;
                let mut j = vs;
                while j < b.len() && b[j] != b'(' && b[j] != b')' && b[j] != b' ' && b[j] != b'\t' {
                    j += 1;
                }
                if j > vs && j < b.len() && b[j] == b')' {
                    return true; // \;? optional — prefix match, no anchor
                }
            }
        }
    }
    // Alternative d: `^[\w.+-]+[- ]\S+ Debian \S+` — greedy name, the
    // separator is the LAST '-' or ' ' that leaves a \S+ version.
    if let Some(dpos) = l.rfind(" Debian ") {
        let prefix = &l[..dpos];
        let suffix = &l[dpos + 8..];
        if !suffix.is_empty() && suffix.bytes().all(|c| !is_ws(c as char)) {
            let name_ok = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| pw(c as u8) || c == '.' || c == '+' || c == '-')
            };
            // sep = ' ': exactly one space; name = [\w.+-]+ (no space)
            if let Some(sp) = prefix.rfind(' ') {
                let x = &prefix[..sp];
                let y = &prefix[sp + 1..];
                if name_ok(x) && !y.is_empty() && y.bytes().all(|c| !is_ws(c as char)) {
                    return true;
                }
            }
            // sep = '-': try every '-' — left must be [\w.+-]+,
            // right \S+ (may itself contain '-' and '.' etc.)
            for (d, _) in prefix.match_indices('-') {
                let x = &prefix[..d];
                let y = &prefix[d + 1..];
                if name_ok(x) && !y.is_empty() && y.bytes().all(|c| !is_ws(c as char)) {
                    return true;
                }
            }
        }
    }
    let low = l.to_ascii_lowercase();
    // e: `Changes from version .* to .*:` (prefix, /i)
    if low.starts_with("changes from version ") {
        if let Some(tpos) = low.find(" to ") {
            if low[tpos + 4..].contains(':') {
                return true;
            }
        }
    }
    // f: `Changes for [\w.+-]+-[\w.+-]+:?\s*$` — whole-line token
    if let Some(rest) = low.strip_prefix("changes for ") {
        let rest = rest.trim_end_matches(|c: char| is_ws(c));
        let tok = rest.strip_suffix(':').unwrap_or(rest);
        if !tok.is_empty()
            && tok
                .chars()
                .all(|c| pw(c as u8) || c == '.' || c == '+' || c == '-')
            && tok
                .match_indices('-')
                .any(|(i, _)| i > 0 && i + 1 < tok.len())
        {
            return true;
        }
    }
    // g: `Old Changelog:\s*$`
    if low.trim_end_matches(|c: char| is_ws(c)) == "old changelog:" {
        return true;
    }
    // h: `(?:\d+:)?\w[\w.+~-]*:?\s*$` — single token, optional
    // leading `\d+:` and optional trailing ':'
    {
        let t = low.trim_end_matches(|c: char| is_ws(c));
        let tb = t.as_bytes();
        let mut i = 0usize;
        while i < tb.len() && tb[i].is_ascii_digit() {
            i += 1;
        }
        let stripped = if i > 0 && i < tb.len() && tb[i] == b':' {
            &t[i + 1..]
        } else {
            t
        };
        let single = |s: &str| -> bool {
            let s = s.strip_suffix(':').unwrap_or(s);
            !s.is_empty()
                && {
                    let c0 = s.as_bytes()[0];
                    pw(c0)
                }
                && s.bytes()
                    .all(|c| pw(c) || c == b'.' || c == b'+' || c == b'~' || c == b'-')
        };
        if single(stripped) || single(t) {
            return true;
        }
    }
    false
}

fn is_local_vars(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    let t = l.strip_prefix(";;").map(|s| s.trim_start()).unwrap_or(&l);
    t.starts_with("local variables:")
}

fn is_vim_modeline(line: &str) -> bool {
    line.to_ascii_lowercase().starts_with("vim:")
}

fn is_rcs_keyword(line: &str) -> bool {
    // ^\$\w+:.*\$ — literal '$' anywhere after the colon (no end anchor)
    let b = line.as_bytes();
    if b.first() != Some(&b'$') {
        return false;
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        i += 1;
    }
    if i == 1 || i >= b.len() || b[i] != b':' {
        return false;
    }
    line[i + 1..].contains('$')
}

fn is_comment(line: &str) -> bool {
    // m/^\# / or m{^/\*.*\*/} — the block form needs /* then */
    // anywhere after (not anchored at end).
    line.starts_with("# ") || (line.starts_with("/*") && line[2..].contains("*/"))
}

// ============================ parse warnings ==========================

/// A `parse_error` record: file line, message, optional source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseWarning {
    pub line: usize,
    pub message: String,
    pub line_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    FirstHeading,
    NextOrEof,
    StartChanges,
    ChangesOrTrailer,
}

impl Expect {
    fn text(self) -> &'static str {
        match self {
            Expect::FirstHeading => "first heading",
            Expect::NextOrEof => "next heading or end of file",
            Expect::StartChanges => "start of change data",
            Expect::ChangesOrTrailer => "more change data or trailer",
        }
    }
}

/// The parsed changelog plus every diagnostic the reference parser
/// would have emitted.
pub struct ParsedChangelog {
    pub entries: Vec<ChangelogEntry>,
    pub warnings: Vec<ParseWarning>,
    /// Warnings emitted while processing input lines (i.e. before the
    /// synthetic end-of-file diagnostic). Used by the reference exit-
    /// status model: a `die` exits 255 iff a report call was followed
    /// by another `readline` (which resets `$!` to 0).
    pub pre_eof_warnings: usize,
    /// Raw perl `warn` diagnostics (e.g. "Argument ... isn't numeric")
    /// emitted while parsing. Each entry is `(position, text)` where
    /// position is the number of `warnings` entries already recorded —
    /// the diagnostic is printed after that many parse warnings and
    /// before the next one, preserving chronological order.
    pub raw_warnings: Vec<(usize, String)>,
    /// Filehandle identity + `$.` for post-parse diagnostics.
    pub io: IoCtx,
}

struct EntryBuilder {
    package: String,
    version: String,
    dists: Vec<String>,
    header_fields: Vec<(String, String)>,
    change_lines: Vec<String>,
    header_line: String,
    trailer_line: Option<String>,
    maintainer: Option<String>,
    date: Option<String>,
    timestamp: Option<i64>,
    has_header: bool,
    has_trailer: bool,
    synthetic_header: bool,
    version_valid: bool,
}

impl EntryBuilder {
    fn new() -> Self {
        Self {
            package: String::new(),
            version: String::new(),
            dists: Vec::new(),
            header_fields: Vec::new(),
            change_lines: Vec::new(),
            header_line: String::new(),
            trailer_line: None,
            maintainer: None,
            date: None,
            timestamp: None,
            has_header: false,
            has_trailer: false,
            synthetic_header: false,
            version_valid: true,
        }
    }

    fn is_empty(&self) -> bool {
        !(self.has_header || self.has_trailer || !self.change_lines.is_empty())
    }

    /// `set_part('header')` + `parse_header()` for a matched heading.
    fn set_header(&mut self, line: &str, warnings: &mut Vec<ParseWarning>, lineno: usize) {
        self.has_header = true;
        self.header_line = line.to_string();
        if let Some((pkg, ver, dists, opts)) = match_header(line) {
            self.package = pkg;
            // version_check (Dpkg::Version::version_check)
            match version_check(&ver) {
                Ok(()) => self.version = ver,
                Err(msg) => {
                    self.version_valid = false;
                    warnings.push(ParseWarning {
                        line: lineno,
                        message: format!("version '{}' is invalid: {}", ver, msg),
                        line_text: Some(line.to_string()),
                    });
                }
            }
            self.dists = dists.split_whitespace().map(str::to_string).collect();
            parse_header_options(&mut self.header_fields, &opts, warnings, lineno, line);
        }
    }

    /// The missed-header recovery entry: `unknown (unknownN) unknown;
    /// urgency=unknown` — stored as header part but never parsed.
    fn set_synthetic_header(&mut self, n: usize) {
        self.has_header = true;
        self.synthetic_header = true;
        self.header_line = format!("unknown (unknown{}) unknown; urgency=unknown", n);
    }

    /// `set_part('trailer')` + `parse_trailer()` for a matched trailer.
    fn set_trailer(&mut self, line: &str, warnings: &mut Vec<ParseWarning>, lineno: usize) {
        self.has_trailer = true;
        self.trailer_line = Some(line.to_string());
        if let Some(t) = match_trailer(line) {
            // $3 (blanks) must be exactly two spaces
            if t.blanks != "  " {
                warnings.push(ParseWarning {
                    line: lineno,
                    message: "badly formatted trailer line".into(),
                    line_text: Some(line.to_string()),
                });
            }
            // weekday validation
            if let Some(dow) = &t.weekday {
                if !matches!(
                    dow.as_str(),
                    "Mon" | "Tue" | "Wed" | "Thu" | "Fri" | "Sat" | "Sun"
                ) {
                    warnings.push(ParseWarning {
                        line: lineno,
                        message: format!("ignoring invalid week day '{}'", dow),
                        line_text: Some(line.to_string()),
                    });
                }
            }
            self.maintainer = Some(format!("{} <{}>", t.maintainer, t.email));
            self.date = Some(t.date_full.clone());
            // strptime "$7" = date-time part ("DD Mon YYYY HH:MM:SS ±ZZZZ")
            match parse_trailer_datetime(&t.date_time, &t.month) {
                Ok(epoch) => self.timestamp = Some(epoch),
                Err(msgs) => {
                    for m in msgs {
                        warnings.push(ParseWarning {
                            line: lineno,
                            message: m,
                            line_text: Some(line.to_string()),
                        });
                    }
                }
            }
        } else {
            warnings.push(ParseWarning {
                line: lineno,
                message: "the trailer doesn't match the expected regex".into(),
                line_text: Some(line.to_string()),
            });
        }
    }

    fn finish(self) -> ChangelogEntry {
        let distribution = self.dists.join(" ");
        let urgency = self
            .header_fields
            .iter()
            .find(|(k, _)| k == "Urgency")
            .map(|(_, v)| {
                // get_urgency: `s/\s.*$//` then lc — cut at the FIRST
                // whitespace char (perl \s set), lowercase the rest.
                let end = v.find(is_ws).unwrap_or(v.len());
                v[..end].to_ascii_lowercase()
            });
        let closes = find_closes(&self.change_lines.join("\n"));
        ChangelogEntry {
            package: self.package,
            version: if self.version_valid {
                self.version
            } else {
                String::new()
            },
            distribution,
            urgency,
            header_fields: self.header_fields,
            change_lines: self.change_lines,
            header_line: self.header_line,
            trailer_line: self.trailer_line,
            maintainer: self.maintainer,
            date: self.date,
            timestamp: self.timestamp,
            closes,
            synthetic_header: self.synthetic_header,
            has_header: self.has_header,
            has_trailer: self.has_trailer,
        }
    }
}

/// `Dpkg::Version::version_check` — epoch split at first ':' (rest must
/// be non-empty), revision split at last '-' (upstream/revision may be
/// empty → caught by the checks below). Check order matches the
/// reference exactly.
fn version_check(version: &str) -> Result<(), String> {
    if version.is_empty() {
        return Err("version number cannot be empty".into());
    }
    // ^([^:]*):(.+)$ — epoch is text before first ':'; "(.+)" requires
    // a non-empty remainder, so "1:" takes the no-epoch path.
    let (epoch, ver) = match version.split_once(':') {
        Some((e, r)) if !r.is_empty() => (e, r),
        _ => ("0", version),
    };
    // (.*)-(.*)$ — greedy: splits at the LAST '-'.
    let (upstream, revision) = match ver.rfind('-') {
        Some(d) => (&ver[..d], Some(&ver[d + 1..])),
        None => (ver, None),
    };
    if epoch.is_empty() {
        return Err("epoch part of the version number cannot be empty".into());
    }
    if upstream.is_empty() {
        return Err("upstream version cannot be empty".into());
    }
    if revision.is_some_and(str::is_empty) {
        return Err("revision cannot be empty".into());
    }
    if !upstream.as_bytes()[0].is_ascii_digit() {
        return Err("version number does not start with digit".into());
    }
    if let Some(bad) = version
        .bytes()
        .find(|c| !matches!(c, b'-' | b'+' | b':' | b'.' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'~'))
    {
        return Err(format!(
            "version number contains illegal character '{}'",
            bad as char
        ));
    }
    if !epoch.bytes().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "epoch part of the version number is not a number: '{}'",
            epoch
        ));
    }
    Ok(())
}

/// `parse_header` option handling. Real splits the option text with
/// `split(/\s*,\s*/, $options)` — whitespace adjacent to commas is eaten,
/// trailing empty fields are dropped (a lone trailing comma produces no
/// empty piece), interior empties survive and fail the key=value regex.
fn parse_header_options(
    fields: &mut Vec<(String, String)>,
    options: &str,
    warnings: &mut Vec<ParseWarning>,
    lineno: usize,
    line: &str,
) {
    // Emulate split(/\s*,\s*/): each ',' boundary eats perl-\s runs on
    // both sides; the final piece keeps trailing whitespace.
    let mut pieces: Vec<&str> = Vec::new();
    {
        let b = options.as_bytes();
        let mut start = 0usize;
        let mut i = 0usize;
        while i < b.len() {
            if b[i] == b',' {
                let mut le = i;
                while le > start && is_ws(b[le - 1] as char) {
                    le -= 1;
                }
                pieces.push(&options[start..le]);
                let mut rs = i + 1;
                while rs < b.len() && is_ws(b[rs] as char) {
                    rs += 1;
                }
                start = rs;
                i = rs;
            } else {
                i += 1;
            }
        }
        pieces.push(&options[start..]);
        // perl split drops TRAILING empty fields only
        while pieces.last().is_some_and(|p| p.is_empty()) {
            pieces.pop();
        }
    }
    for opt in pieces {
        // ^([-0-9a-z]+)\=\s*(.*\S)$  (case-insensitive)
        let bytes = opt.as_bytes();
        let mut eq = None;
        for (i, &c) in bytes.iter().enumerate() {
            let lc = c.to_ascii_lowercase();
            if lc.is_ascii_digit() || lc.is_ascii_lowercase() || c == b'-' {
                continue;
            }
            if c == b'=' && i > 0 {
                eq = Some(i);
            }
            break;
        }
        let mut val: Option<&str> = None;
        if let Some(e) = eq {
            let mut vs = e + 1;
            while vs < bytes.len() && is_ws(bytes[vs] as char) {
                vs += 1;
            }
            let cand = &opt[vs..];
            if !cand.is_empty() && cand.as_bytes().last().is_some_and(|c| !is_ws(*c as char)) {
                val = Some(cand);
            }
        }
        let (Some(e), Some(v)) = (eq, val) else {
            warnings.push(ParseWarning {
                line: lineno,
                message: format!("bad key-value after ';': '{}'", opt),
                line_text: Some(line.to_string()),
            });
            continue;
        };
        let key = field_capitalize(&opt[..e]);
        let val = v.to_string();
        let repeated = fields.iter().any(|(k, _)| k == &key);
        if repeated {
            warnings.push(ParseWarning {
                line: lineno,
                message: format!("repeated key-value {}", key),
                line_text: Some(line.to_string()),
            });
        } else {
            fields.push((key.clone(), val.clone()));
        }
        // per-key validation (runs regardless of repeated)
        let kl = key.to_ascii_lowercase();
        if kl == "urgency" {
            // ^([-0-9a-z]+)((\s+.*)?)$  /i — first token charset, then
            // optional whitespace + anything.
            let first_end = val.find(is_ws).unwrap_or(val.len());
            let first = &val[..first_end];
            let ok = !first.is_empty()
                && first.chars().all(|c| {
                    let lc = c.to_ascii_lowercase();
                    lc.is_ascii_digit() || lc.is_ascii_lowercase() || c == '-'
                });
            if !ok {
                warnings.push(ParseWarning {
                    line: lineno,
                    message: format!("badly formatted urgency value: {}", val),
                    line_text: Some(line.to_string()),
                });
            }
        } else if kl == "binary-only" {
            if val != "yes" {
                warnings.push(ParseWarning {
                    line: lineno,
                    message: format!("bad binary-only value: {}", val),
                    line_text: Some(line.to_string()),
                });
            }
        } else if !is_xbc_field(&kl) {
            warnings.push(ParseWarning {
                line: lineno,
                message: format!("unknown key-value {}", key),
                line_text: Some(line.to_string()),
            });
        }
    }
}

/// `^X[BCS]+-` (case-insensitive) — X followed by ONE OR MORE of
/// B/C/S then '-'. Used by `parse_header` option validation.
fn is_xbc_field(kl: &str) -> bool {
    let b = kl.as_bytes();
    if b.first() != Some(&b'x') {
        return false;
    }
    let mut i = 1;
    while i < b.len() && matches!(b[i], b'b' | b'c' | b's') {
        i += 1;
    }
    i > 1 && i < b.len() && b[i] == b'-'
}

/// Dpkg `field_capitalize`: official fields use their canonical
/// `$FIELDS{name}` spelling; others are `ucfirst(lc)` per dash-part.
fn field_capitalize(s: &str) -> String {
    let lc = s.to_ascii_lowercase();
    // Official names whose canonical form is not ucfirst-style.
    let official = match lc.as_str() {
        "md5sum" => Some("MD5sum"),
        "sha1" => Some("SHA1"),
        "sha256" => Some("SHA256"),
        "checksums-md5" => Some("Checksums-Md5"),
        "checksums-sha1" => Some("Checksums-Sha1"),
        "checksums-sha256" => Some("Checksums-Sha256"),
        "butautomaticupgrades" => Some("ButAutomaticUpgrades"),
        "no-support-for-architecture-all" => Some("No-Support-for-Architecture-all"),
        "notautomatic" => Some("NotAutomatic"),
        _ => None,
    };
    if let Some(name) = official {
        return name.to_string();
    }
    lc.split('-')
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

const MONTH_ABBREV: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTH_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Validate `DD Mon YYYY HH:MM:SS ±ZZZZ` like `Time::Piece->strptime`
/// with `%d %b %Y %T %z`; returns epoch or the reference diagnostics.
fn parse_trailer_datetime(date_time: &str, month: &str) -> Result<i64, Vec<String>> {
    let mut it = date_time.split_whitespace();
    let day_s = it.next().unwrap_or("");
    let _mon = it.next(); // == month, already regex-validated as \w+
    let year_s = it.next().unwrap_or("");
    let hms = it.next().unwrap_or("");
    let tz = it.next().unwrap_or("");
    let day: i64 = day_s.parse().unwrap_or(-1);
    let year: i64 = year_s.parse().unwrap_or(-1);
    let mut hp = hms.split(':');
    let hh: i64 = hp.next().and_then(|s| s.parse().ok()).unwrap_or(-1);
    let mm: i64 = hp.next().and_then(|s| s.parse().ok()).unwrap_or(-1);
    let ss: i64 = hp.next().and_then(|s| s.parse().ok()).unwrap_or(-1);
    let tb = tz.as_bytes();
    let tz_ok =
        tb.len() == 5 && (tb[0] == b'+' || tb[0] == b'-') && tb[1..].iter().all(u8::is_ascii_digit);
    let tzh: i64 = if tz_ok {
        tz[1..3].parse().unwrap_or(99)
    } else {
        99
    };
    let tzm: i64 = if tz_ok {
        tz[3..5].parse().unwrap_or(99)
    } else {
        99
    };

    let month_idx = MONTH_ABBREV.iter().position(|m| *m == month);
    let mut errs = Vec::new();
    let valid = month_idx.is_some()
        && (1..=31).contains(&day)
        && (0..=23).contains(&hh)
        && (0..=59).contains(&mm)
        && (0..=60).contains(&ss)
        && tzh <= 23
        && tzm <= 59
        && year >= 0
        && tz_ok;
    if valid {
        // days-in-month check for strptime strictness
        let mi = month_idx.unwrap() as i64 + 1;
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let dim = match mi {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if leap {
                    29
                } else {
                    28
                }
            }
            _ => 0,
        };
        if day > dim {
            errs.push(format!("cannot parse non-conformant date '{}'", date_time));
            return Err(errs);
        }
        let epoch = epoch_from_ymd_hms(
            year,
            mi as u32,
            day as u32,
            hh,
            mm,
            ss,
            tzh,
            tzm,
            tb[0] == b'-',
        );
        return Ok(epoch);
    }
    // strptime failed — month-name diagnostics first
    if month_idx.is_none() {
        if let Some(full_idx) = MONTH_FULL.iter().position(|m| *m == month) {
            errs.push(format!(
                "uses full '{}' instead of abbreviated month name '{}'",
                month, MONTH_ABBREV[full_idx]
            ));
        } else {
            errs.push(format!("invalid abbreviated month name '{}'", month));
        }
    }
    errs.push(format!("cannot parse non-conformant date '{}'", date_time));
    Err(errs)
}

#[allow(clippy::too_many_arguments)]
fn epoch_from_ymd_hms(
    year: i64,
    month: u32,
    day: u32,
    hh: i64,
    mm: i64,
    ss: i64,
    tzh: i64,
    tzm: i64,
    neg: bool,
) -> i64 {
    // days-from-civil (Howard Hinnant)
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let tz_off = tzh * 3600 + tzm * 60;
    let tz_off = if neg { -tz_off } else { tz_off };
    days * 86400 + hh * 3600 + mm * 60 + ss - tz_off
}

/// Extract all `\d+` runs from a matched span (the reference applies
/// `/\#?\s?(\d+)/g` to `${^MATCH}`).
fn extract_numbers(span: &str, out: &mut std::collections::BTreeSet<String>) {
    let b = span.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let s = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            out.insert(span[s..i].to_string());
        } else {
            i += 1;
        }
    }
}

fn sort_numeric(mut v: Vec<String>) -> Vec<String> {
    v.sort_by(|a, b| {
        let na = a.parse::<u128>().unwrap_or(u128::MAX);
        let nb = b.parse::<u128>().unwrap_or(u128::MAX);
        na.cmp(&nb)
    });
    v
}

/// `find_closes`: `closes:\s*(?:bug)?\#?\s?\d+(?:,\s*(?:bug)?\#?\s?\d+)*`
/// case-insensitive, global; numbers extracted from each match.
pub fn find_closes(changes: &str) -> Vec<String> {
    let lower = changes.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut seen = std::collections::BTreeSet::new();
    let mut pos = 0usize;
    while pos + 7 <= b.len() {
        let Some(found) = lower[pos..].find("closes:") else {
            break;
        };
        let match_start = pos + found;
        let mut i = match_start + 7;
        // \s*
        while i < b.len() && is_ws(b[i] as char) {
            i += 1;
        }
        // (?:bug)?  — immediately followed by \#?\s?\d+, NO ws allowed
        if lower[i..].starts_with("bug") {
            i += 3;
        }
        if i < b.len() && b[i] == b'#' {
            i += 1;
        }
        if i < b.len() && is_ws(b[i] as char) {
            i += 1;
        }
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == ds {
            pos = match_start + 1;
            continue;
        }
        // (?:,\s*(?:bug)?\#?\s?\d+)*
        loop {
            let mut k = i;
            if k < b.len() && b[k] == b',' {
                k += 1;
                while k < b.len() && is_ws(b[k] as char) {
                    k += 1;
                }
                if lower[k..].starts_with("bug") {
                    k += 3;
                }
                if k < b.len() && b[k] == b'#' {
                    k += 1;
                }
                if k < b.len() && is_ws(b[k] as char) {
                    k += 1;
                }
                let ds2 = k;
                while k < b.len() && b[k].is_ascii_digit() {
                    k += 1;
                }
                if k > ds2 {
                    i = k;
                    continue;
                }
            }
            break;
        }
        extract_numbers(&lower[match_start..i], &mut seen);
        pos = i;
    }
    sort_numeric(seen.into_iter().collect())
}

/// `find_launchpad_closes`: `lp:\s+\#\d+(?:,\s*\#\d+)*` case-insensitive.
pub fn find_launchpad_closes(changes: &str) -> Vec<String> {
    let lower = changes.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut seen = std::collections::BTreeSet::new();
    let mut pos = 0usize;
    while pos + 3 <= b.len() {
        let Some(found) = lower[pos..].find("lp:") else {
            break;
        };
        let match_start = pos + found;
        let mut i = match_start + 3;
        // \s+ — REQUIRED
        let ws_start = i;
        while i < b.len() && is_ws(b[i] as char) {
            i += 1;
        }
        if i == ws_start || i >= b.len() || b[i] != b'#' {
            pos = match_start + 1;
            continue;
        }
        i += 1;
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == ds {
            pos = match_start + 1;
            continue;
        }
        loop {
            let mut k = i;
            if k < b.len() && b[k] == b',' {
                k += 1;
                while k < b.len() && is_ws(b[k] as char) {
                    k += 1;
                }
                if k < b.len() && b[k] == b'#' {
                    k += 1;
                    let ds2 = k;
                    while k < b.len() && b[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > ds2 {
                        i = k;
                        continue;
                    }
                }
            }
            break;
        }
        extract_numbers(&lower[match_start..i], &mut seen);
        pos = i;
    }
    sort_numeric(seen.into_iter().collect())
}

// ============================ range options ==========================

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
    /// Raw `-c/-n/--count` argument string. The reference keeps the
    /// string in the range hash and numifies it lazily, emitting perl
    /// "isn't numeric" warnings at first use; `None` = option absent.
    pub count_raw: Option<String>,
    /// Raw `-o/--offset` argument string (same lazy-numify model).
    pub offset_raw: Option<String>,
    pub all: bool,
    pub reverse: bool,
}

fn version_eq(a: &str, b: &str) -> bool {
    a == b
}

/// `changelog_parse` default: count=1 only when NO range option
/// (including --reverse/--all) was given.
fn effective_count(o: &RangeOptions) -> Option<i64> {
    let any_opt = o.since.is_some()
        || o.until.is_some()
        || o.from.is_some()
        || o.to.is_some()
        || o.count.is_some()
        || o.offset.is_some()
        || o.reverse
        || o.all;
    if any_opt {
        o.count
    } else {
        Some(1)
    }
}

/// `_is_full_range` on the effective range.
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

/// perl `grok_number` subset used by numeric comparisons: returns
/// `(value, clean)` where `clean` is false when the string is not
/// entirely a number (perl-`\s` padding allowed). `value` is the
/// parsed prefix — 0.0 when there is no numeric part.
fn perl_grok(s: &str) -> (f64, bool) {
    let b = s.as_bytes();
    let ws = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    let mut i = 0usize;
    while i < b.len() && ws(b[i]) {
        i += 1;
    }
    let num_start = i;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    // inf/infinity/nan (case-insensitive)
    let rest = &s[i..];
    let lower = rest.to_ascii_lowercase();
    for (word, val) in [
        ("infinity", f64::INFINITY),
        ("inf", f64::INFINITY),
        ("nan", f64::NAN),
    ] {
        if lower.starts_with(word) {
            let end = i + word.len();
            let mut j = end;
            while j < b.len() && ws(b[j]) {
                j += 1;
            }
            return (val, j == b.len());
        }
    }
    let mut any = false;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        any = true;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            any = true;
        }
    }
    if any && i < b.len() && (b[i] | 32) == b'e' {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let ds = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > ds {
            i = j;
        }
    }
    let num_end = i;
    while i < b.len() && ws(b[i]) {
        i += 1;
    }
    let clean = any && i == b.len();
    let val = if any {
        s[num_start..num_end].parse::<f64>().unwrap_or(0.0)
    } else {
        0.0
    };
    (val, clean)
}

/// `Argument "..." isn't numeric in numeric OP (SYM) at
/// .../Dpkg/Changelog.pm line N[, <HANDLE> line M].`
fn num_warn(raw: &str, op: &str, sym: char, line: u32, handle: Option<(&str, usize)>) -> String {
    let mut s = format!(
        "Argument \"{}\" isn't numeric in numeric {} ({}) at /usr/share/perl5/Dpkg/Changelog.pm line {}",
        raw, op, sym, line
    );
    match handle {
        Some((h, n)) => s.push_str(&format!(", {} line {}.", h, n)),
        None => s.push('.'),
    }
    s
}

/// Filehandle identity for perl `<$fh>`/`<STDIN>` diagnostics.
///
/// The reference reads through `Dpkg::Interface::Storable::load`:
/// `-` gives `*STDIN` (never closed → the handle stays visible to
/// post-parse warnings), a compressor extension gives a
/// `Dpkg::Compression::FileHandle` whose decompressor pipe glob is
/// named `output_pipe`, and anything else is a plain `open` whose glob
/// is named `filehandle` (closed after parse → post-parse warnings
/// carry no handle).
#[derive(Debug, Clone, Copy)]
pub struct IoCtx {
    /// `<...>` token used by warnings emitted while parsing.
    pub parse_handle: &'static str,
    /// `<...>` token for warnings emitted after parsing
    /// (`None` = the handle was closed, clearing perl's last-in-gv).
    pub post_handle: Option<&'static str>,
    /// `$.` — the last line number read (for `<fh> line N` suffixes).
    pub last_line: usize,
}

/// Plain file input (`<$filehandle>` during parse only).
pub const IO_FILE: IoCtx = IoCtx {
    parse_handle: "<$filehandle>",
    post_handle: None,
    last_line: 0,
};
/// `-` stdin input (`<STDIN>` during and after parse).
pub const IO_STDIN: IoCtx = IoCtx {
    parse_handle: "<STDIN>",
    post_handle: Some("<STDIN>"),
    last_line: 0,
};
/// Compressed input via `Dpkg::Compression::FileHandle`
/// (`<$output_pipe>` during parse only).
pub const IO_PIPE: IoCtx = IoCtx {
    parse_handle: "<$output_pipe>",
    post_handle: None,
    last_line: 0,
};

/// A perl scalar's lazy numeric state: the raw string (or an
/// already-numeric value for `// 0` / injected defaults), the cached
/// numified value, and whether the "isn't numeric" warning fired.
/// Each `NumSv` models one fresh `my $x = $range->{...}` copy — perl
/// warns once per copy at the first numeric use.
struct NumSv {
    raw: Option<String>,
    val: Option<f64>,
}

impl NumSv {
    /// `$x // 0` with $x undef → clean numeric 0.
    fn undef_zero() -> Self {
        Self {
            raw: None,
            val: Some(0.0),
        }
    }
    /// An already-numeric value (injected `count => 1`).
    fn clean(v: f64) -> Self {
        Self {
            raw: None,
            val: Some(v),
        }
    }
    /// A string scalar from the range hash.
    fn strv(s: &str) -> Self {
        Self {
            raw: Some(s.to_string()),
            val: None,
        }
    }
    /// `my $x = $r->{opt} // 0` — undef becomes clean 0.
    fn from_opt(raw: Option<&str>) -> Self {
        match raw {
            Some(s) => Self::strv(s),
            None => Self::undef_zero(),
        }
    }
    /// First (or cached) numeric use; emits the perl warning on the
    /// first grok of an unclean string.
    fn get(
        &mut self,
        sink: &mut Vec<String>,
        op: &str,
        sym: char,
        line: u32,
        handle: Option<(&str, usize)>,
    ) -> f64 {
        if self.val.is_none() {
            let (v, clean) = perl_grok(self.raw.as_deref().unwrap_or(""));
            self.val = Some(v);
            if !clean {
                sink.push(num_warn(
                    self.raw.as_deref().unwrap_or(""),
                    op,
                    sym,
                    line,
                    handle,
                ));
            }
        }
        self.val.unwrap()
    }
}

/// `abort_early` — exact port including the lazy numification warnings
/// (`Argument "..." isn't numeric ... line 434, <$filehandle> line N.`)
/// emitted once per call while a new heading is being read.
/// `count` is the effective count (injected 1 when no range option was
/// given); `count_raw`/`offset_raw` carry the user's original strings.
/// `warn_pos` is the number of parse warnings recorded so far — raw
/// diagnostics are stored as `(warn_pos, text)` for ordered output.
#[allow(clippy::too_many_arguments)]
fn abort_early(
    o: &RangeOptions,
    count: Option<i64>,
    data_count: usize,
    pushed_versions: &[String],
    lineno: usize,
    io: IoCtx,
    raw: &mut Vec<(usize, String)>,
    warn_pos: usize,
) -> bool {
    // _is_full_range: all, or none of since/until/from/to/count/offset
    // was specified (reverse does not count).
    let full = o.all
        || !(o.since.is_some()
            || o.until.is_some()
            || o.from.is_some()
            || o.to.is_some()
            || count.is_some()
            || o.offset.is_some());
    if full {
        return false;
    }
    // `my $offset = $r->{offset} // 0; my $count = $r->{count} // 0;`
    let mut off = NumSv::from_opt(o.offset_raw.as_deref());
    let mut cnt = match &o.count_raw {
        Some(s) => NumSv::strv(s),
        None => match count {
            Some(c) => NumSv::clean(c as f64),
            None => NumSv::undef_zero(),
        },
    };
    // line 434: `return if $offset < 0 or $count < 0;` — a bare
    // `return` yields undef (falsy): negative ranges never abort.
    // `or` short-circuits: $count is only numified when $offset >= 0.
    let mut tmp: Vec<String> = Vec::new();
    let ov = off.get(&mut tmp, "lt", '<', 434, Some((io.parse_handle, lineno)));
    if ov < 0.0 {
        raw.extend(tmp.into_iter().map(|t| (warn_pos, t)));
        return false;
    }
    let cv = cnt.get(&mut tmp, "lt", '<', 434, Some((io.parse_handle, lineno)));
    raw.extend(tmp.into_iter().map(|t| (warn_pos, t)));
    if cv < 0.0 {
        return false;
    }
    if count.is_some() {
        // defined($r->{count}) — all comparisons reuse the cached
        // numified values, so no further warnings fire in this call.
        let mut offset = ov;
        if offset > 0.0 {
            offset -= f64::from(cv < 0.0);
        }
        let start = offset;
        let mut end = offset;
        if cv > 0.0 {
            end += cv - 1.0;
        }
        // `$start < @{$data} > $end` parses as
        // `$start < (@{$data} > $end)`.
        return (start < data_count as f64) && ((data_count as f64) > end);
    }
    if o.since.is_none() && o.from.is_none() {
        return false;
    }
    pushed_versions.iter().any(|v| {
        (o.since.as_deref().is_some_and(|s| v == s)) || (o.from.as_deref().is_some_and(|f| v == f))
    })
}

// ============================ the parse ==============================

/// Parse `text` as a Debian changelog with the reference state machine.
/// `range` supplies `abort_early` truncation (pass the user's options;
/// the count=1 default is applied internally).
pub fn parse_changelog_range(text: &str, range: &RangeOptions) -> ParsedChangelog {
    parse_changelog_range_io(text, range, IO_FILE)
}

/// `parse_changelog_range` with explicit filehandle identity for
/// `<$fh>` diagnostics (see [`IoCtx`]).
pub fn parse_changelog_range_io(text: &str, range: &RangeOptions, io: IoCtx) -> ParsedChangelog {
    let count = effective_count(range);
    // `while (<$fh>) { chomp }` — split on '\n', drop the trailing
    // empty piece a final newline produces; '\r' is preserved like
    // perl's chomp (which only removes $/ = "\n").
    let mut lines: Vec<&str> = if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    };
    if text.ends_with('\n') {
        lines.pop();
    }
    let mut warnings: Vec<ParseWarning> = Vec::new();
    let mut raw_warnings: Vec<(usize, String)> = Vec::new();
    let mut entries: Vec<ChangelogEntry> = Vec::new();
    let mut entry = EntryBuilder::new();
    let mut blanklines: Vec<String> = Vec::new();
    let mut expect = Expect::FirstHeading;
    let mut unknown_counter = 1usize;
    let mut last_line = 0usize; // `$.`
    let mut pushed_versions: Vec<String> = Vec::new();

    let mut i = 0usize;
    while i < lines.len() {
        let lineno = i + 1;
        last_line = lineno;
        let line = lines[i];
        i += 1;

        if match_header(line).is_some() {
            // match_header succeeded — real calls it before anything else
            if expect != Expect::FirstHeading && expect != Expect::NextOrEof {
                warnings.push(ParseWarning {
                    line: lineno,
                    message: format!("found start of entry where expected {}", expect.text()),
                    line_text: Some(line.to_string()),
                });
            }
            if !entry.is_empty() {
                let e = entry.finish();
                pushed_versions.push(e.version.clone());
                entries.push(e);
                entry = EntryBuilder::new();
                if abort_early(
                    range,
                    count,
                    entries.len(),
                    &pushed_versions,
                    lineno,
                    io,
                    &mut raw_warnings,
                    warnings.len(),
                ) {
                    break; // `last`
                }
            }
            entry.set_header(line, &mut warnings, lineno);
            expect = Expect::StartChanges;
            blanklines.clear();
        } else if is_local_vars(line) || is_vim_modeline(line) {
            // unparsed tail: file_slurp consumes the rest as one read
            if i < lines.len() {
                last_line += 1;
            }
            break;
        } else if is_rcs_keyword(line) || is_comment(line) {
            continue;
        } else if is_ancient_delimiter(line) {
            if i < lines.len() {
                last_line += 1;
            } else {
                // file_slurp returned undef → perl uninitialized warning
                eprintln!(
                    "Use of uninitialized value in concatenation (.) or string at /usr/share/perl5/Dpkg/Changelog/Debian.pm line 188, <$filehandle> line {}.",
                    lineno
                );
            }
            break;
        } else if line.chars().next().is_some_and(|c| !is_ws(c)) {
            // ^\S — badly formatted heading line
            warnings.push(ParseWarning {
                line: lineno,
                message: "badly formatted heading line".into(),
                line_text: Some(line.to_string()),
            });
        } else if let Some(_t) = match_trailer(line) {
            if expect != Expect::ChangesOrTrailer {
                warnings.push(ParseWarning {
                    line: lineno,
                    message: format!("found trailer where expected {}", expect.text()),
                    line_text: Some(line.to_string()),
                });
            }
            entry.set_trailer(line, &mut warnings, lineno);
            expect = Expect::NextOrEof;
            blanklines.clear();
        } else if line.starts_with(" --") {
            warnings.push(ParseWarning {
                line: lineno,
                message: "badly formatted trailer line".into(),
                line_text: Some(line.to_string()),
            });
        } else if first_nonws(line) >= 2 && first_nonws(line) < line.len() {
            // ^\s{2,}\S — change data
            if expect != Expect::StartChanges && expect != Expect::ChangesOrTrailer {
                warnings.push(ParseWarning {
                    line: lineno,
                    message: format!("found change data where expected {}", expect.text()),
                    line_text: Some(line.to_string()),
                });
                if expect == Expect::NextOrEof && !entry.is_empty() {
                    let e = entry.finish();
                    pushed_versions.push(e.version.clone());
                    entries.push(e);
                    entry = EntryBuilder::new();
                    entry.set_synthetic_header(unknown_counter);
                    unknown_counter += 1;
                }
            }
            entry.change_lines.append(&mut blanklines);
            entry.change_lines.push(line.to_string());
            expect = Expect::ChangesOrTrailer;
        } else if !line.chars().any(|c| !is_ws(c)) {
            // blank line
            if expect == Expect::StartChanges {
                // blank_after_header — not part of changes
                continue;
            } else if expect == Expect::NextOrEof {
                // blank_after_trailer
                continue;
            } else if expect != Expect::ChangesOrTrailer {
                warnings.push(ParseWarning {
                    line: lineno,
                    message: format!("found blank line where expected {}", expect.text()),
                    line_text: None,
                });
            }
            blanklines.push(line.to_string());
        } else {
            // unrecognized line (e.g. single-space indent)
            warnings.push(ParseWarning {
                line: lineno,
                message: "unrecognized line".into(),
                line_text: Some(line.to_string()),
            });
            if expect != Expect::StartChanges && expect != Expect::ChangesOrTrailer {
                entry.change_lines.append(&mut blanklines);
                entry.change_lines.push(line.to_string());
                expect = Expect::ChangesOrTrailer;
            }
        }
    }

    let pre_eof_warnings = warnings.len();
    if expect != Expect::NextOrEof {
        warnings.push(ParseWarning {
            line: last_line,
            message: format!("found end of file where expected {}", expect.text()),
            line_text: None,
        });
    }
    if !entry.is_empty() {
        entries.push(entry.finish());
    }

    ParsedChangelog {
        entries,
        warnings,
        pre_eof_warnings,
        raw_warnings,
        io: IoCtx { last_line, ..io },
    }
}

/// Parse with no range truncation (all entries) — library convenience.
pub fn parse_changelog(text: &str) -> ParsedChangelog {
    parse_changelog_range(
        text,
        &RangeOptions {
            all: true,
            ..RangeOptions::default()
        },
    )
}

// ======================= version comparison ==========================

/// Compare two Debian versions: `[epoch:]upstream[-revision]`.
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

/// Debian verrevcmp: `~` sorts before everything incl. end-of-string;
/// non-alphanumerics sort after alphanumerics; digit runs compare
/// numerically after leading-zero stripping.
fn verrevcmp(a: &str, b: &str) -> Ordering {
    use Ordering::*;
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
        while a.first() == Some(&b'0') {
            a = &a[1..];
        }
        while b.first() == Some(&b'0') {
            b = &b[1..];
        }
        let mut first_diff = 0i32;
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

// ======================= range selection ============================

/// Result of range selection.
pub struct Selection {
    pub entries: Vec<ChangelogEntry>,
    pub warnings: Vec<String>,
    pub parsed: usize,
    /// Fatal `error()` from `version_compare` inside `_sanitize_range`
    /// ("X is not a valid version"). Set instead of completing selection.
    pub fatal: Option<String>,
    /// Raw perl `warn` diagnostics from `_data_range`'s lazy numification
    /// of count/offset ("Argument ... isn't numeric ... Changelog.pm
    /// line N."). Printed verbatim, after `warnings`.
    pub raw_warnings: Vec<String>,
}

/// `version_compare($a,$b)`: both sides go through
/// `Dpkg::Version->new(check=>1)`; an invalid side dies with
/// "%s is not a valid version" naming that side.
fn version_cmp_checked(a: &str, b: &str) -> Result<Ordering, String> {
    if version_check(a).is_err() {
        return Err(format!("{} is not a valid version", a));
    }
    if version_check(b).is_err() {
        return Err(format!("{} is not a valid version", b));
    }
    Ok(compare_versions(a, b))
}

/// Select entries per real `_sanitize_range` + `_data_range`.
/// `entries` must be the parser output (already `abort_early`-
/// truncated when a range was supplied to the parser).
pub fn select_entries(entries: &[ChangelogEntry], opts: &RangeOptions) -> Selection {
    select_entries_io(entries, opts, IO_FILE)
}

/// `select_entries` with the parser's [`IoCtx`] so post-parse
/// numification warnings carry the right `<$fh>` suffix.
pub fn select_entries_io(entries: &[ChangelogEntry], opts: &RangeOptions, io: IoCtx) -> Selection {
    let mut warnings = Vec::new();
    let count = effective_count(opts);

    if is_full_range(opts, count) {
        let mut res: Vec<ChangelogEntry> = entries.to_vec();
        if opts.reverse {
            res.reverse();
        }
        return Selection {
            entries: res,
            warnings,
            parsed: entries.len(),
            fatal: None,
            raw_warnings: Vec::new(),
        };
    }

    // `my $data = $self->{data}` — the (possibly abort-truncated) list.
    let data: &[ChangelogEntry] = entries;

    // ---- _sanitize_range ----
    let mut since = opts.since.clone();
    let mut until = opts.until.clone();
    let mut from = opts.from.clone();
    let mut to = opts.to.clone();
    let mut offset = opts.offset;
    let cnt = count;

    if offset.is_some() && cnt.is_none() {
        warnings.push("'offset' without 'count' has no effect".into());
        offset = None;
    }
    if (cnt.is_some() || offset.is_some())
        && (from.is_some() || since.is_some() || to.is_some() || until.is_some())
    {
        warnings.push("you can't combine 'count' or 'offset' with any other range option".into());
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

    // @versions: as_string of each entry's version, skipping undef
    // (invalid) versions — "" marks those in our model.
    let versions: Vec<&str> = data
        .iter()
        .map(|e| e.version.as_str())
        .filter(|v| !v.is_empty())
        .collect();
    let version_exists = |v: &str| versions.contains(&v);

    if let Some(s) = &since {
        if !version_exists(s) {
            warnings.push(format!(
                "'since' option specifies non-existing version '{}'",
                s
            ));
            warnings.push("use newest entry that is earlier than the one specified".into());
            let mut snapped = None;
            for v in &versions {
                match version_cmp_checked(v, s) {
                    Ok(Ordering::Less) => {
                        snapped = Some((*v).to_string());
                        break;
                    }
                    Ok(_) => {}
                    Err(f) => {
                        return Selection {
                            entries: Vec::new(),
                            warnings,
                            parsed: entries.len(),
                            fatal: Some(f),
                            raw_warnings: Vec::new(),
                        };
                    }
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
                let mut oldest = None;
                for ver in &versions {
                    match version_cmp_checked(ver, &v) {
                        Ok(Ordering::Greater) => {
                            oldest = Some((*ver).to_string());
                        }
                        Ok(_) => {}
                        Err(f) => {
                            return Selection {
                                entries: Vec::new(),
                                warnings,
                                parsed: entries.len(),
                                fatal: Some(f),
                                raw_warnings: Vec::new(),
                            };
                        }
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
            warnings.push(format!(
                "'to' option specifies non-existing version '{}'",
                t
            ));
            warnings.push("use newest entry that is earlier than the one specified".into());
            let mut snapped = None;
            for v in &versions {
                match version_cmp_checked(v, t) {
                    Ok(Ordering::Less) => {
                        snapped = Some((*v).to_string());
                        break;
                    }
                    Ok(_) => {}
                    Err(f) => {
                        return Selection {
                            entries: Vec::new(),
                            warnings,
                            parsed: entries.len(),
                            fatal: Some(f),
                            raw_warnings: Vec::new(),
                        };
                    }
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
    if since
        .as_deref()
        .is_some_and(|s| data.first().is_some_and(|e| version_eq(&e.version, s)))
    {
        warnings.push(format!(
            "'since' option specifies most recent version '{}', ignoring",
            since.as_deref().unwrap()
        ));
        since = None;
    }
    if until
        .as_deref()
        .is_some_and(|u| data.last().is_some_and(|e| version_eq(&e.version, u)))
    {
        warnings.push(format!(
            "'until' option specifies oldest version '{}', ignoring",
            until.as_deref().unwrap()
        ));
        until = None;
    }

    // ---- _data_range ----
    let mut result: Vec<ChangelogEntry> = Vec::new();
    let mut raw_warnings: Vec<String> = Vec::new();
    if let Some(cnum) = cnt {
        // Lines 375-397: fresh `my` copies of offset/count — each
        // warns once at its first numeric comparison.
        let mut off = NumSv::from_opt(opts.offset_raw.as_deref());
        let mut cn = match &opts.count_raw {
            Some(s) => NumSv::strv(s),
            None => NumSv::clean(cnum as f64),
        };
        let last = data.len() as f64 - 1.0;
        // 379: `if ($offset > 0)` — first numeric use of the offset copy.
        let post = io.post_handle.map(|h| (h, io.last_line));
        let ov = off.get(&mut raw_warnings, "gt", '>', 379, post);
        let mut offset = ov;
        if ov > 0.0 {
            // 380: `$offset -= ($count < 0)`
            let cv = cn.get(&mut raw_warnings, "lt", '<', 380, post);
            offset -= f64::from(cv < 0.0);
        } else if ov < 0.0 {
            // 382: `$offset = $#$data + ($count > 0) + $offset`
            let cv = cn.get(&mut raw_warnings, "gt", '>', 382, post);
            offset = last + f64::from(cv > 0.0) + ov;
        } else {
            // 384: `$offset = $#$data if $count < 0`
            let cv = cn.get(&mut raw_warnings, "lt", '<', 384, post);
            if cv < 0.0 {
                offset = last;
            }
        }
        let mut start = offset;
        let mut end = offset;
        // 387/388: cached numified values — silent unless this copy
        // somehow wasn't numified above (unreachable, kept for parity).
        let cv = cn.get(&mut raw_warnings, "lt", '<', 387, post);
        if cv < 0.0 {
            start += cv + 1.0;
        }
        let cv = cn.get(&mut raw_warnings, "gt", '>', 388, post);
        if cv > 0.0 {
            end += cv - 1.0;
        }
        if start < 0.0 {
            start = 0.0;
        }
        if start > last || data.is_empty() {
            // empty
        } else {
            if end > last {
                end = last;
            }
            if end < 0.0 {
                // empty selection
            } else {
                if end < start {
                    end = start;
                }
                let s = start.max(0.0) as usize;
                let e = end.max(0.0) as usize;
                if s <= e && s < data.len() {
                    result = data[s..=e.min(data.len() - 1)].to_vec();
                }
            }
        }
    } else {
        let mut include = !(to.is_some() || until.is_some());
        for e in data.iter() {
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
    Selection {
        entries: result,
        warnings,
        parsed: entries.len(),
        fatal: None,
        raw_warnings,
    }
}

/// SigmaOS `--distribution` filter: an entry matches when any whitespace-
/// separated token in its heading distributions equals any requested token.
pub fn entry_matches_distribution(entry: &ChangelogEntry, wanted: &str) -> bool {
    wanted
        .split_whitespace()
        .any(|w| entry.distribution.split_whitespace().any(|d| d == w))
}

/// Filter selected entries by target distribution, preserving order.
pub fn filter_distribution(entries: &[ChangelogEntry], wanted: &str) -> Vec<ChangelogEntry> {
    entries
        .iter()
        .filter(|e| entry_matches_distribution(e, wanted))
        .cloned()
        .collect()
}

// ======================= deb822 output ==============================

/// Urgency rank per real `$URGENCIES`; anything else ranks -1.
fn urgency_rank(u: &str) -> i64 {
    match u {
        "low" => 1,
        "medium" => 2,
        "high" => 3,
        "critical" => 4,
        "emergency" => 5,
        _ => -1,
    }
}

/// dpkg-format Urgency: highest-ranked urgency across the selection.
pub fn dpkg_urgency(entries: &[ChangelogEntry]) -> String {
    let mut best = entries
        .first()
        .and_then(|e| e.urgency.clone())
        .unwrap_or_else(|| "unknown".into());
    let mut best_rank = urgency_rank(&best);
    for e in entries.iter().skip(1) {
        let u = e.urgency.clone().unwrap_or_else(|| "unknown".into());
        let r = urgency_rank(&u);
        if r > best_rank {
            best = u;
            best_rank = r;
        }
    }
    best
}

/// Union of `Closes` bug numbers across the selection.
pub fn closes_union(entries: &[ChangelogEntry]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    for e in entries {
        for t in &e.closes {
            seen.insert(t.clone());
        }
    }
    let mut v: Vec<String> = seen.into_iter().collect();
    v.sort_by(|a, b| {
        let na = a.parse::<f64>().unwrap_or(0.0);
        let nb = b.parse::<f64>().unwrap_or(0.0);
        na.partial_cmp(&nb).unwrap_or(Ordering::Equal)
    });
    v
}

/// Concatenated `Changes` field value: each entry contributes
/// `get_dpkg_changes()` joined by "\n".
pub fn changes_value(entries: &[ChangelogEntry]) -> String {
    let mut v = String::new();
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            v.push('\n');
        }
        v.push_str(&e.dpkg_changes());
    }
    v
}

/// Official field names allowed in CTRL_CHANGELOG output
/// (`FIELD_ORDER{CTRL_CHANGELOG}` in Dpkg::Control::FieldsCore).
fn changelog_field_allowed(cap: &str) -> bool {
    matches!(
        cap,
        "Source"
            | "Binary-Only"
            | "Version"
            | "Distribution"
            | "Urgency"
            | "Maintainer"
            | "Timestamp"
            | "Date"
            | "Closes"
            | "Changes"
    )
}

/// Custom-field check `^X([SBC]*)-` (case-insensitive) on a
/// capitalized field name: `X` followed by zero or more of `S`/`B`/`C`
/// then `-`.
fn is_x_field(cap: &str) -> bool {
    let b = cap.as_bytes();
    if b.first() != Some(&b'X') {
        return false;
    }
    let mut i = 1;
    while i < b.len() && matches!(b[i], b'S' | b'B' | b'C' | b's' | b'b' | b'c') {
        i += 1;
    }
    i < b.len() && b[i] == b'-'
}

/// Whether the vendor hook set includes Ubuntu's Launchpad-Bugs-Fixed.
/// Real detection: `DEB_VENDOR` env, else `Vendor:` in
/// `/etc/dpkg/origins/default` (fallback Debian → no hook).
pub fn vendor_is_ubuntu() -> bool {
    if let Ok(v) = std::env::var("DEB_VENDOR") {
        return v.eq_ignore_ascii_case("ubuntu");
    }
    if let Ok(content) = std::fs::read_to_string("/etc/dpkg/origins/default") {
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("Vendor:") {
                return rest.trim().eq_ignore_ascii_case("ubuntu");
            }
        }
    }
    false
}

/// The `Closes` optional-field value: `find_closes` result joined by
/// spaces when non-empty, else a raw `; closes=` heading option.
fn closes_field_value(e: &ChangelogEntry) -> Option<String> {
    if !e.closes.is_empty() {
        return Some(e.closes.join(" "));
    }
    e.header_fields
        .iter()
        .find(|(k, _)| k == "Closes")
        .map(|(_, v)| v.clone())
}

/// `get_optional_fields` keys: capitalized heading-option names plus
/// `Closes` when present (deduplicated — a `; closes=` option and
/// `find_closes` share the single `Closes` key).
fn optional_keys(e: &ChangelogEntry) -> Vec<String> {
    let mut keys: Vec<String> = e.header_fields.iter().map(|(k, _)| k.clone()).collect();
    if closes_field_value(e).is_some() && !keys.iter().any(|k| k == "Closes") {
        keys.push("Closes".into());
    }
    keys
}

/// Set or overwrite a field in the output control (perl hash
/// assignment `$c->{$k} = $v`).
fn c_set(c: &mut Vec<(String, String)>, name: &str, value: String) {
    if let Some(e) = c.iter_mut().find(|(k, _)| k == name) {
        e.1 = value;
    } else {
        c.push((name.to_string(), value));
    }
}

fn c_exists(c: &[(String, String)], name: &str) -> bool {
    c.iter().any(|(k, _)| k == name)
}

/// `field_transfer_single($opts, $c, $key)` for one optional-field key.
/// `$key` is already capitalized. Returns true when a field was set.
fn transfer_field(
    e: &ChangelogEntry,
    c: &mut Vec<(String, String)>,
    key: &str,
    warnings: &mut Vec<String>,
) -> bool {
    let value = if key == "Closes" {
        closes_field_value(e)
    } else {
        e.header_fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let Some(value) = value else {
        return false;
    };
    if changelog_field_allowed(key) || is_x_field(key) {
        // CTRL_CHANGELOG target: official fields copy as-is; X-fields
        // keep their name (the XBC-prefix dance only applies to
        // .deb/.dsc/.changes targets).
        c_set(c, key, value);
        return true;
    }
    warnings.push(format!(
        "unknown information field '{}' in input data in parsed version of changelog",
        key
    ));
    false
}

/// Iterate an entry's optional-fields keys, mirroring the caller loops
/// in `_format_dpkg`/`_format_rfc822`.
/// `mode`: `DpkgFirst` (no exists check), `DpkgLater`/`Rfc822`
/// (`exists $c->{$f}` guard, `Closes` handled by caller for dpkg).
#[derive(Clone, Copy, PartialEq)]
enum OptsMode {
    DpkgFirst,
    DpkgLater,
    Rfc822,
}

fn process_optional_fields(
    e: &ChangelogEntry,
    c: &mut Vec<(String, String)>,
    closes_set: &mut std::collections::BTreeSet<String>,
    warnings: &mut Vec<String>,
    mode: OptsMode,
) {
    let keys = optional_keys(e);
    if keys.is_empty() {
        // tied-hash quirk: an empty optional-fields control yields a
        // phantom '' key → 'unknown information field ''' diagnostic
        warnings.push(
            "unknown information field '' in input data in parsed version of changelog".into(),
        );
        return;
    }
    for key in keys {
        match mode {
            OptsMode::DpkgFirst | OptsMode::DpkgLater => {
                if key == "Urgency" {
                    continue;
                }
                if key == "Closes" {
                    if let Some(v) = closes_field_value(e) {
                        for t in v.split_whitespace() {
                            closes_set.insert(t.to_string());
                        }
                    }
                    continue;
                }
                if mode == OptsMode::DpkgLater && c_exists(c, &key) {
                    continue;
                }
                transfer_field(e, c, &key, warnings);
            }
            OptsMode::Rfc822 => {
                if c_exists(c, &key) {
                    continue;
                }
                transfer_field(e, c, &key, warnings);
            }
        }
    }
}

/// Sort control fields into output order: canonical `FIELD_ORDER`
/// sequence first, then unlisted fields alphabetically.
fn sort_control_fields(c: &mut [(String, String)], ubuntu: bool) {
    const ORDER: [&str; 10] = [
        "Source",
        "Binary-Only",
        "Version",
        "Distribution",
        "Urgency",
        "Maintainer",
        "Timestamp",
        "Date",
        "Closes",
        "Changes",
    ];
    let mut order: Vec<&str> = ORDER.to_vec();
    if ubuntu {
        // Ubuntu vendor hook inserts Launchpad-Bugs-Fixed after Closes
        let pos = order.iter().position(|k| *k == "Closes").unwrap() + 1;
        order.insert(pos, "Launchpad-Bugs-Fixed");
    }
    c.sort_by(|a, b| {
        let ia = order.iter().position(|k| *k == a.0);
        let ib = order.iter().position(|k| *k == b.0);
        match (ia, ib) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a.0.cmp(&b.0),
        }
    });
}

/// One output control under construction.
pub struct Control {
    /// (name, raw_value) pairs in output order.
    pub fields: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

fn new_control() -> Vec<(String, String)> {
    Vec::new()
}

fn fixed_fields_dpkg_first(c: &mut Vec<(String, String)>, e: &ChangelogEntry) {
    c_set(
        c,
        "Urgency",
        e.urgency.clone().unwrap_or_else(|| "unknown".into()),
    );
    c_set(
        c,
        "Source",
        if e.package.is_empty() {
            "unknown".into()
        } else {
            e.package.clone()
        },
    );
    c_set(
        c,
        "Version",
        if e.version.is_empty() {
            "unknown".into()
        } else {
            e.version.clone()
        },
    );
    c_set(c, "Distribution", e.distribution.clone());
    c_set(c, "Maintainer", e.maintainer.clone().unwrap_or_default());
    c_set(c, "Date", e.date.clone().unwrap_or_default());
    c_set(
        c,
        "Timestamp",
        e.timestamp.map(|t| t.to_string()).unwrap_or_default(),
    );
    c_set(c, "Changes", e.dpkg_changes());
}

fn build_control_dpkg(entries: &[ChangelogEntry], ubuntu: bool) -> Control {
    let mut warnings = Vec::new();
    let mut c = new_control();
    let mut closes_set = std::collections::BTreeSet::new();
    let src = &entries[0];

    fixed_fields_dpkg_first(&mut c, src);
    process_optional_fields(
        src,
        &mut c,
        &mut closes_set,
        &mut warnings,
        OptsMode::DpkgFirst,
    );

    // urgency running max across remaining entries
    for e in entries.iter().skip(1) {
        let old = c
            .iter()
            .find(|(k, _)| k == "Urgency")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let old_rank = urgency_rank(&old);
        let new = e.urgency.clone().unwrap_or_default();
        let new_rank = urgency_rank(&new);
        if new_rank > old_rank {
            c_set(&mut c, "Urgency", new);
        }
        // append changes
        if let Some(pos) = c.iter().position(|(k, _)| k == "Changes") {
            c[pos].1.push('\n');
            c[pos].1.push_str(&e.dpkg_changes());
        }
        process_optional_fields(
            e,
            &mut c,
            &mut closes_set,
            &mut warnings,
            OptsMode::DpkgLater,
        );
    }

    if !closes_set.is_empty() {
        let joined = sort_numeric(closes_set.into_iter().collect()).join(" ");
        c_set(&mut c, "Closes", joined);
    }
    if ubuntu {
        let changes = c
            .iter()
            .find(|(k, _)| k == "Changes")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let bugs = find_launchpad_closes(&changes);
        if !bugs.is_empty() {
            c_set(&mut c, "Launchpad-Bugs-Fixed", bugs.join(" "));
        }
    }
    sort_control_fields(&mut c, ubuntu);
    Control {
        fields: c,
        warnings,
    }
}

fn build_control_rfc822_entry(e: &ChangelogEntry, ubuntu: bool) -> Control {
    let mut warnings = Vec::new();
    let mut c = new_control();
    fixed_fields_dpkg_first(&mut c, e);
    process_optional_fields(
        e,
        &mut c,
        &mut std::collections::BTreeSet::new(),
        &mut warnings,
        OptsMode::Rfc822,
    );
    if ubuntu {
        let changes = c
            .iter()
            .find(|(k, _)| k == "Changes")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let bugs = find_launchpad_closes(&changes);
        if !bugs.is_empty() {
            c_set(&mut c, "Launchpad-Bugs-Fixed", bugs.join(" "));
        }
    }
    sort_control_fields(&mut c, ubuntu);
    Control {
        fields: c,
        warnings,
    }
}

/// `Dpkg::Control::output()` field encoding for one (name, value):
/// multiline values get ` .` for empty/dots-only lines and ` ` prefix
/// otherwise; whitespace-only fields are dropped entirely.
fn encode_field(name: &str, value: &str) -> Option<String> {
    // drop_empty: skip fields with no non-whitespace
    if !value.chars().any(|c| !is_ws(c)) {
        return None;
    }
    // perl split /\n/ — trailing empty fields are removed
    let mut parts: Vec<&str> = value.split('\n').collect();
    while parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    let mut kv = format!("{}:", name);
    if let Some(first) = parts.first() {
        if !first.is_empty() {
            kv.push(' ');
            kv.push_str(first);
        }
    }
    kv.push('\n');
    for line in &parts[1.min(parts.len())..] {
        let trimmed = line.trim_end_matches(|c: char| is_ws(c));
        if trimmed.is_empty() || trimmed.chars().all(|c| c == '.') {
            kv.push_str(" .");
            kv.push_str(trimmed);
            kv.push('\n');
        } else {
            kv.push(' ');
            kv.push_str(trimmed);
            kv.push('\n');
        }
    }
    Some(kv)
}

/// Render controls to text: controls joined by "\n" (the script's
/// `print "\n" if $count++`). Diagnostics go to the returned list.
pub fn render_controls(controls: &[Control]) -> (String, Vec<String>) {
    let mut warnings = Vec::new();
    let mut out = String::new();
    for (i, c) in controls.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        for w in &c.warnings {
            warnings.push(w.clone());
        }
        for (k, v) in &c.fields {
            if let Some(kv) = encode_field(k, v) {
                out.push_str(&kv);
            }
        }
    }
    (out, warnings)
}

/// `dpkg` output format: single coalesced control.
pub fn render_dpkg(entries: &[ChangelogEntry]) -> (String, Vec<String>) {
    if entries.is_empty() {
        return (String::new(), Vec::new());
    }
    let ubuntu = vendor_is_ubuntu();
    let c = build_control_dpkg(entries, ubuntu);
    render_controls(&[c])
}

/// `rfc822` output format: one control per entry.
pub fn render_rfc822(entries: &[ChangelogEntry]) -> (String, Vec<String>) {
    let ubuntu = vendor_is_ubuntu();
    let controls: Vec<Control> = entries
        .iter()
        .map(|e| build_control_rfc822_entry(e, ubuntu))
        .collect();
    render_controls(&controls)
}

/// Build the output controls for a selection — `dpkg` yields one
/// coalesced control, `rfc822` one per entry. Shared by the render and
/// `-S/--show-field` paths (both emit the same transfer diagnostics).
pub fn build_output_controls(entries: &[ChangelogEntry], rfc822: bool) -> Vec<Control> {
    let ubuntu = vendor_is_ubuntu();
    if rfc822 {
        entries
            .iter()
            .map(|e| build_control_rfc822_entry(e, ubuntu))
            .collect()
    } else if entries.is_empty() {
        Vec::new()
    } else {
        vec![build_control_dpkg(entries, ubuntu)]
    }
}

/// Look up a field in a control the way the script's tied hash does:
/// case-insensitive canonical match. Returns the raw (unencoded)
/// value, or None when the field does not exist.
pub fn control_field<'a>(c: &'a Control, name: &str) -> Option<&'a str> {
    c.fields
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// The `-S/--show-field` line transform from the reference script:
/// split the raw value on `\n` (trailing empties dropped), emit the
/// first line verbatim (when non-empty), a `\n`, then each remaining
/// line right-stripped — empty or dots-only lines get a `.` prefix.
pub fn show_field_transform(value: &str) -> String {
    let mut parts: Vec<&str> = value.split('\n').collect();
    while parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    let mut v = String::new();
    if let Some(first) = parts.first() {
        if !first.is_empty() {
            v.push_str(first);
        }
    }
    v.push('\n');
    for line in &parts[1.min(parts.len())..] {
        let trimmed = line.trim_end_matches(|c: char| is_ws(c));
        if trimmed.is_empty() || trimmed.chars().all(|c| c == '.') {
            v.push('.');
            v.push_str(trimmed);
            v.push('\n');
        } else {
            v.push_str(trimmed);
            v.push('\n');
        }
    }
    v
}

// ============================ JSON (extension) =======================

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

/// Minimal JSON array-of-objects emitter (SigmaOS `--format json`
/// extension; not part of the reference tool).
pub fn to_json(entries: &[ChangelogEntry]) -> String {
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
        for (j, (k, v)) in e.header_fields.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("\"{}\": \"{}\"", esc(k), esc(v)));
        }
        out.push_str("},\n");
        out.push_str("    \"changes\": [");
        for (j, c) in e.change_lines.iter().enumerate() {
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
        match &e.trailer_line {
            Some(t) => out.push_str(&format!("    \"trailer\": \"{}\"\n", esc(t))),
            None => out.push_str("    \"trailer\": null\n"),
        }
        out.push_str("  }");
    }
    out.push_str("\n]\n");
    out
}

/// Render entries back to Debian changelog format (library helper).
pub fn render_changelog(entries: &[ChangelogEntry]) -> String {
    let mut out = String::new();
    for (idx, e) in entries.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&e.header_line);
        out.push('\n');
        for c in &e.change_lines {
            out.push_str(c);
            out.push('\n');
        }
        if let Some(t) = &e.trailer_line {
            out.push_str(t);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "hello (1.0-1) unstable; urgency=medium\n  bugs=12345\n\n  * initial release\n    with details\n\n -- Jane Doe <jane@example.com>  Mon, 01 Jan 2024 00:00:00 +0000\n\nhello (0.9-1) oldstable; urgency=low\n\n  * first version\n\n -- Jane Doe <jane@example.com>  Sun, 31 Dec 2023 00:00:00 +0000\n";

    #[test]
    fn arrange_sample_act_parse_assert_entries() {
        let p = parse_changelog(SAMPLE);
        assert_eq!(p.entries.len(), 2);
        let e = &p.entries[0];
        assert_eq!(e.package, "hello");
        assert_eq!(e.version, "1.0-1");
        assert_eq!(e.distribution, "unstable");
        assert_eq!(e.urgency.as_deref(), Some("medium"));
        assert_eq!(e.maintainer.as_deref(), Some("Jane Doe <jane@example.com>"));
        assert!(e.timestamp.is_some());
        assert_eq!(p.entries[1].version, "0.9-1");
    }

    #[test]
    fn arrange_version_compare_assert_ordering() {
        assert_eq!(compare_versions("1.0-1", "1.0-2"), Ordering::Less);
        assert_eq!(compare_versions("1:1.0-1", "1.0-1"), Ordering::Greater);
        assert_eq!(compare_versions("1.0~beta-1", "1.0-1"), Ordering::Less);
        assert_eq!(compare_versions("1.10-1", "1.9-1"), Ordering::Greater);
        assert_eq!(compare_versions("1a", "11"), Ordering::Less);
        assert_eq!(compare_versions("1.0a10", "1.0a9"), Ordering::Greater);
        assert_eq!(
            compare_versions("1.0+really2.0-1", "1.0-1"),
            Ordering::Greater
        );
        assert_eq!(compare_versions("0~", "0"), Ordering::Less);
    }

    #[test]
    fn arrange_find_closes_assert_numbers() {
        // real regex: only the comma-separated list right after `closes:`
        // counts — "bug #7" after "and" and `lp:` entries do not.
        let text = "  * fix\n    Closes: #12, #3 and bug #7\n  * other lp: #55\n";
        let v = find_closes(text);
        assert_eq!(v, vec!["3", "12"]);
    }

    #[test]
    fn arrange_trailer_act_parse_assert_epoch() {
        let p = parse_changelog(
            "pkg (1.0-1) sid; urgency=low\n\n  * x\n\n -- A <a@b>  Mon, 01 Jan 2024 00:00:00 +0000\n",
        );
        let e = &p.entries[0];
        assert_eq!(e.timestamp, Some(1704067200));
        assert_eq!(e.maintainer.as_deref(), Some("A <a@b>"));
        assert_eq!(e.date.as_deref(), Some("Mon, 01 Jan 2024 00:00:00 +0000"));
    }

    #[test]
    fn arrange_missing_trailer_warns() {
        let p = parse_changelog("pkg (1.0-1) sid; urgency=low\n\n  * x\n");
        assert_eq!(p.entries.len(), 1);
        assert!(p
            .warnings
            .iter()
            .any(|w| w.message.contains("found end of file")));
    }

    #[test]
    fn arrange_header_without_semicolon_is_ancient() {
        // `pkg (1.0) sid` lacks `;` → ancient delimiter → zero entries
        let p = parse_changelog("pkg (1.0) sid\n\n  * x\n");
        assert!(p.entries.is_empty());
        assert!(p
            .warnings
            .iter()
            .any(|w| w.message.contains("first heading")));
    }

    #[test]
    fn arrange_changes_value_shape() {
        let p = parse_changelog(SAMPLE);
        let v = changes_value(&p.entries[..1]);
        assert!(v.starts_with('\n'));
        assert!(v.contains("hello (1.0-1) unstable; urgency=medium"));
    }

    #[test]
    fn arrange_distribution_filter_assert_matches() {
        let p = parse_changelog(SAMPLE);
        let filtered = filter_distribution(&p.entries, "unstable");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].version, "1.0-1");

        let filtered = filter_distribution(&p.entries, "oldstable unstable");
        assert_eq!(filtered.len(), 2);

        let filtered = filter_distribution(&p.entries, "sid");
        assert!(filtered.is_empty());
        assert!(!entry_matches_distribution(&p.entries[0], ""));
    }
}
