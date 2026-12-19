// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
//! dpkg-parsechangelog — SigmaOS changelog parser.
//!
//! Mirrors the reference script: option normalization, `-l/-F/-S/-c/-n/
//! -o/-s/-v/-u/-f/-t/-L/--all/--reverse/--format/--help/--version`,
//! changelog-format auto-detection, transparent decompression
//! (.gz/.bz2/.lzma/.xz via external filters), the `dpkg`/`rfc822`
//! output formats, `-S` field extraction, and the perl `die`/`$!`
//! exit-status model (255 iff a diagnostic was followed by another
//! read, else the errno left behind — 25 for ENOTTY, 2 for ENOENT).

use sigmaos_dpkg_parsechangelog::{
    build_output_controls, control_field, filter_distribution, parse_changelog_range_io,
    select_entries_io, show_field_transform, RangeOptions, IO_FILE, IO_PIPE, IO_STDIN,
};
use std::io::Read;
use std::path::Path;
use std::process::{exit, Command, Stdio};

const PROGVERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_FILE: &str = "debian/changelog";

fn progname() -> String {
    std::env::args_os()
        .next()
        .and_then(|a| {
            Path::new(&a)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "dpkg-parsechangelog".into())
}

// ------------------------- exit-status model -------------------------
//
// The reference reports through Dpkg::ErrorHandling: the first
// report-family call runs setup_color()'s isatty() checks which leave
// ENOTTY (25) in $!; every successful readline resets $! to 0; a failed
// open leaves the errno behind. `die` exits with `$! || 255`.

struct Exit {
    /// `$!` — last errno seen by the perl runtime.
    errno: i32,
    /// Whether setup_color() already ran (first report happened).
    reported: bool,
}

impl Exit {
    fn new() -> Self {
        Self {
            errno: 0,
            reported: false,
        }
    }

    /// `report()` — runs setup_color() once; isatty failures set ENOTTY.
    fn report(&mut self) {
        if !self.reported {
            self.reported = true;
            self.errno = 25; // ENOTTY
        }
    }

    /// A successful `readline` (including EOF and slurp reads) resets $!.
    fn read_op(&mut self) {
        self.errno = 0;
    }

    /// `warning()` — report + stderr line, no exit.
    fn warn(&mut self, prog: &str, msg: &str) {
        self.report();
        eprintln!("{}: warning: {}", prog, msg);
    }

    /// `error()`/`die` — report + stderr line + exit `$! || 255`.
    fn die(&mut self, prog: &str, msg: &str) -> ! {
        self.report();
        eprintln!("{}: error: {}", prog, msg);
        exit(if self.errno == 0 { 255 } else { self.errno });
    }

    /// `syserr()` — the "$!" is interpolated before report() runs.
    fn syserr(&mut self, prog: &str, msg: &str) -> ! {
        let err = self.errno;
        self.report();
        eprintln!("{}: error: {}: {}", prog, msg, errno_string(err));
        exit(if self.errno == 0 { 255 } else { self.errno });
    }

    /// `usageerr()` — error line, help hint, exit 2.
    fn usageerr(&mut self, prog: &str, msg: &str) -> ! {
        self.report();
        eprintln!("{}: error: {}", prog, msg);
        eprintln!();
        eprintln!("Use --help for program usage information.");
        exit(2);
    }
}

fn errno_string(errno: i32) -> String {
    if errno == 0 {
        return String::new();
    }
    let s = std::io::Error::from_raw_os_error(errno).to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

// ------------------------------ options ------------------------------

#[derive(Default)]
struct Opts {
    file: Option<String>,
    changelogformat: Option<String>,
    format: Option<String>,
    show_field: Option<String>,
    count: Option<String>,
    offset: Option<String>,
    since: Option<String>,
    until: Option<String>,
    from: Option<String>,
    to: Option<String>,
    distribution: Option<String>,
    all: bool,
    reverse: bool,
}

/// `normalize_options`: while normalization is active, `-Xvalue`
/// splits into `-X value` and `--opt=value` into `--opt value`;
/// `--` disables further splitting and is kept.
fn normalize_options(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut norm = true;
    for a in args {
        if norm {
            let b = a.as_bytes();
            // ^(-[A-Za-z])(.+)$ — single-letter option with attached value
            if b.len() >= 3 && b[0] == b'-' && b[1].is_ascii_alphabetic() {
                out.push(a[..2].to_string());
                out.push(a[2..].to_string());
                continue;
            }
            if let Some(eq) = a.find('=') {
                if a.starts_with("--") && eq > 2 {
                    let name_ok = a[2..eq]
                        .bytes()
                        .all(|c| c.is_ascii_alphabetic() || c == b'-');
                    if name_ok && !a[2..eq].is_empty() {
                        out.push(a[..eq].to_string());
                        out.push(a[eq + 1..].to_string());
                        continue;
                    }
                }
            }
            if a == "--" {
                norm = false;
            }
        }
        out.push(a.clone());
    }
    out
}

/// Perl numeric coercion for count/offset: leading whitespace, sign,
/// digits; junk → 0 (the reference warns "isn't numeric" — not ported).
fn perl_numify(s: &str) -> i64 {
    let t = s.trim_start_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    let (sign, rest) = match t.strip_prefix('-') {
        Some(r) => (-1i64, r),
        None => (1i64, t.strip_prefix('+').unwrap_or(t)),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return 0;
    }
    sign * digits.parse::<i64>().unwrap_or(i64::MAX)
}

fn parse_args(ex: &mut Exit, prog: &str, args: &[String]) -> Opts {
    let args = normalize_options(args);
    let mut o = Opts::default();
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !arg.starts_with('-') {
            break;
        }
        i += 1;
        let next = |i: &mut usize| -> Option<String> {
            let v = args.get(*i).cloned();
            if v.is_some() {
                *i += 1;
            }
            v
        };
        match arg.as_str() {
            "--" => break,
            "-L" => ex.warn(prog, "-L is obsolete; it is without effect"),
            "-F" => {
                o.changelogformat = next(&mut i);
                let bad = match &o.changelogformat {
                    Some(f) => {
                        f.is_empty()
                            || !f
                                .bytes()
                                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
                    }
                    None => true,
                };
                if bad {
                    ex.usageerr(prog, "bad changelog format name");
                }
            }
            "--format" => o.format = next(&mut i),
            "--reverse" => o.reverse = true,
            "-l" | "--file" => {
                o.file = next(&mut i);
                if o.file.as_deref().unwrap_or("").is_empty() {
                    ex.usageerr(prog, "missing changelog filename");
                }
            }
            "-S" | "--show-field" => o.show_field = next(&mut i),
            "-c" | "--count" | "-n" => o.count = next(&mut i),
            "-f" | "--from" => o.from = next(&mut i),
            "-o" | "--offset" => o.offset = next(&mut i),
            "-s" | "--since" | "-v" => o.since = next(&mut i),
            "-t" | "--to" => o.to = next(&mut i),
            "-u" | "--until" => o.until = next(&mut i),
            "--distribution" => {
                let value = next(&mut i);
                if value.as_deref().map(str::is_empty).unwrap_or(true) {
                    ex.usageerr(prog, "missing distribution");
                }
                o.distribution = value;
            }
            "--all" => o.all = true,
            "-?" | "--help" => {
                print!("{}", usage_text(prog));
                exit(0);
            }
            "--version" => {
                println!("SigmaOS {} version {}.", prog, PROGVERSION);
                println!();
                println!("This is free software; see the GNU General Public License version 3 or");
                println!("later for copying conditions. There is NO warranty.");
                exit(0);
            }
            _ => ex.usageerr(prog, &format!("unknown option '{}'", arg)),
        }
    }
    if i < args.len() {
        ex.usageerr(prog, "takes no non-option arguments");
    }
    o
}

fn usage_text(prog: &str) -> String {
    format!(
        r#"Usage: {} [<option>…]

Options:
  -l, --file <changelog-file>
                           get per-version info from this file.
  -F <changelog-format>    force changelog format.
  -S, --show-field <field> show the values for <field>.
  -?, --help               show this help message.
      --version            show the version.

Parser options:
      --format <output-format>
                           set output format (defaults to 'dpkg').
      --reverse            include all changes in reverse order.
      --all                include all changes.
  -s, --since <version>    include all changes later than <version>.
  -v <version>             ditto.
  -u, --until <version>    include all changes earlier than <version>.
  -f, --from <version>     include all changes equal or later than <version>.
  -t, --to <version>       include all changes up to or equal than <version>.
  -c, --count <number>     include <number> entries from the top (or tail
                             if <number> is lower than 0).
  -n <number>              ditto.
  -o, --offset <number>    change starting point for --count, counted from
                             the top (or tail if <number> is lower than 0).
      --distribution <dist>  include only entries targeting <dist>
                             (SigmaOS extension).
"#,
        prog
    )
}

// ------------------------- format detection -------------------------

/// perl `\s` for the detect-format scan.
fn is_pws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// `\schangelog-format:\s+([0-9a-z]+)\W` on one line (which may keep
/// its trailing newline). Returns the captured format on match.
fn detect_format_line(line: &str) -> Option<String> {
    let b = line.as_bytes();
    let needle = b"changelog-format:";
    let mut pos = 0usize;
    while let Some(p) = line[pos..].find("changelog-format:") {
        let at = pos + p;
        // needs a perl-\s immediately before 'c'
        if at > 0 && is_pws(b[at - 1]) {
            let mut i = at + needle.len();
            // \s+
            let ws = i;
            while i < b.len() && is_pws(b[i]) {
                i += 1;
            }
            if i > ws {
                // [0-9a-z]+
                let cs = i;
                while i < b.len() && (b[i].is_ascii_digit() || b[i].is_ascii_lowercase()) {
                    i += 1;
                }
                if i > cs {
                    // \W — non-word char required
                    if i < b.len() {
                        let c = b[i];
                        let word = c.is_ascii_alphanumeric() || c == b'_';
                        if !word {
                            return Some(line[cs..i].to_string());
                        }
                    }
                }
            }
        }
        pos = at + 1;
    }
    None
}

/// `_changelog_detect_format`: scan (tail of) the file for
/// `changelog-format:` markers; last match wins; default 'debian'.
/// Every line read counts as a readline for the errno model.
fn detect_format(ex: &mut Exit, prog: &str, file: &str) -> String {
    if file == "-" {
        return "debian".into();
    }
    let mut f = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) => {
            ex.errno = e.raw_os_error().unwrap_or(2);
            ex.syserr(prog, &format!("cannot open file {}", file));
        }
    };
    ex.read_op(); // the while(<$fh>) loop always performs >=1 readline
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut data = Vec::new();
    if size > 4096 {
        use std::io::{Seek, SeekFrom};
        if f.seek(SeekFrom::End(-4096)).is_err() {
            ex.syserr(prog, &format!("cannot seek into file {}", file));
        }
    }
    if f.read_to_end(&mut data).is_err() {
        data.clear();
    }
    ex.read_op();
    let text = String::from_utf8_lossy(&data);
    let mut format = "debian".to_string();
    for line in text.split_inclusive('\n') {
        if let Some(f1) = detect_format_line(line) {
            format = f1;
        }
    }
    format
}

// ----------------------------- loading ------------------------------

/// Compression method guessed from the filename extension
/// (`compression_guess_from_filename`): .gz/.bz2/.lzma/.xz.
fn compression_for(file: &str) -> Option<&'static str> {
    for (ext, prog) in [
        ("gz", "gzip"),
        ("bz2", "bzip2"),
        ("lzma", "lzma"),
        ("xz", "xz"),
    ] {
        if file.ends_with(&format!(".{}", ext)) {
            return Some(prog);
        }
    }
    None
}

fn decompressor_cmd(comp: &str) -> Vec<String> {
    match comp {
        "gzip" => vec!["gunzip".into()],
        "bzip2" => vec!["bunzip2".into()],
        "lzma" => vec!["unxz".into(), "--format=lzma".into()],
        "xz" => vec!["unxz".into(), "-T0".into()],
        _ => vec![],
    }
}

/// `Dpkg::Interface::Storable::load` + Compression::FileHandle:
/// '-' reads stdin raw; otherwise the file is opened (decompression
/// child opens it itself when a compressor extension matches).
fn load_input(ex: &mut Exit, prog: &str, file: &str, compression: bool) -> String {
    if file == "-" {
        let mut buf = String::new();
        let _ = std::io::stdin().read_to_string(&mut buf);
        ex.read_op();
        return buf;
    }
    let comp = if compression {
        compression_for(file)
    } else {
        None
    };
    if let Some(comp) = comp {
        // The reference forks a decompressor whose child re-opens the
        // file on its stdin; a missing file makes the *child* print
        // "cannot open" and the parent sees an empty stream.
        match std::fs::File::open(file) {
            Ok(f) => {
                let mut cmd = decompressor_cmd(comp);
                let prog0 = cmd.remove(0);
                let mut child = Command::new(&prog0)
                    .args(&cmd)
                    .stdin(Stdio::from(f))
                    .stdout(Stdio::piped())
                    .stderr(Stdio::inherit())
                    .spawn();
                let mut out = String::new();
                match &mut child {
                    Ok(c) => {
                        if let Some(mut so) = c.stdout.take() {
                            let _ = so.read_to_string(&mut out);
                        }
                        let _ = c.wait();
                    }
                    Err(e) => {
                        // exec failure happens in the forked child in the
                        // reference: it syserrs and the parent sees EOF.
                        eprintln!(
                            "{}: error: unable to execute {}: {}",
                            prog,
                            std::iter::once(prog0.as_str())
                                .chain(cmd.iter().map(|s| s.as_str()))
                                .collect::<Vec<_>>()
                                .join(" "),
                            errno_string(e.raw_os_error().unwrap_or(2))
                        );
                    }
                }
                ex.read_op();
                return out;
            }
            Err(e) => {
                // child-side syserr('cannot open %s')
                eprintln!(
                    "{}: error: cannot open {}: {}",
                    prog,
                    file,
                    errno_string(e.raw_os_error().unwrap_or(2))
                );
                ex.read_op();
                return String::new();
            }
        }
    }
    match std::fs::read(file) {
        Ok(bytes) => {
            ex.read_op();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        Err(e) => {
            ex.errno = e.raw_os_error().unwrap_or(2);
            ex.syserr(prog, &format!("cannot read {}", file));
        }
    }
}

// --------------------------- main flow ------------------------------

fn main() {
    let prog = progname();
    let mut ex = Exit::new();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let o = parse_args(&mut ex, &prog, &argv);

    let file = o.file.clone().unwrap_or_else(|| DEFAULT_FILE.into());
    let label = file.clone();

    // changelogformat //= _changelog_detect_format($file)
    let changelogformat = match &o.changelogformat {
        Some(f) => f.clone(),
        None => detect_format(&mut ex, &prog, &file),
    };
    let format = o.format.clone().unwrap_or_else(|| "dpkg".into());
    let compression = file != DEFAULT_FILE;

    // `ucfirst lc` + require Dpkg::Changelog::<Name>
    let mut name = changelogformat.to_lowercase();
    if let Some(c) = name.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    // Only Dpkg::Changelog::Debian ships with dpkg; every other
    // `require` fails with the @INC error.
    if name != "Debian" {
        ex.die(
            &prog,
            &format!(
                "changelog format {} is unknown: {}",
                name,
                unknown_format_error(&name)
            ),
        );
    }

    // range hash: `none defined` → count = 1
    let range_opts_present = o.since.is_some()
        || o.until.is_some()
        || o.from.is_some()
        || o.to.is_some()
        || o.count.is_some()
        || o.offset.is_some()
        || o.all
        || o.reverse;
    // --distribution is a post-selection filter; when it is the only
    // selector, parse/select the full entry set before filtering.
    let effective_all = o.all || (o.distribution.is_some() && !range_opts_present);
    let range = RangeOptions {
        since: o.since.clone(),
        until: o.until.clone(),
        from: o.from.clone(),
        to: o.to.clone(),
        count: o.count.as_deref().map(perl_numify),
        offset: o.offset.as_deref().map(perl_numify),
        count_raw: o.count.clone(),
        offset_raw: o.offset.clone(),
        all: effective_all,
        reverse: o.reverse,
    };
    let any_range_opt = range_opts_present || o.distribution.is_some();
    let range = RangeOptions {
        count: if any_range_opt { range.count } else { Some(1) },
        ..range
    };

    let text = load_input(&mut ex, &prog, &file, compression);
    let io = if file == "-" {
        IO_STDIN
    } else if compression && compression_for(&file).is_some() {
        IO_PIPE
    } else {
        IO_FILE
    };
    let parsed = parse_changelog_range_io(&text, &range, io);

    // parse_error warnings, in order; in-loop warnings are each
    // followed by another readline which resets $! to 0.
    let mut raws = parsed.raw_warnings.iter().peekable();
    for (i, w) in parsed.warnings.iter().enumerate() {
        while raws.peek().is_some_and(|r| r.0 <= i) {
            eprintln!("{}", raws.next().unwrap().1);
        }
        let mut msg = format!("{:>20}(l{}): {}", label, w.line, w.message);
        if let Some(t) = &w.line_text {
            if !t.is_empty() {
                msg.push_str(&format!("\nLINE: {}", t));
            }
        }
        ex.warn(&prog, &msg);
        if i < parsed.pre_eof_warnings {
            ex.read_op();
        }
    }
    for r in raws {
        eprintln!("{}", r.1);
    }

    if parsed.entries.is_empty() {
        ex.die(
            &prog,
            &format!("fatal error occurred while parsing {}", file),
        );
    }

    // output format check precedes format_range (sanitize warnings)
    let rfc822_out = match format.as_str() {
        "dpkg" => false,
        "rfc822" => true,
        _ => ex.die(&prog, &format!("unknown output format {}", format)),
    };

    let sel = select_entries_io(&parsed.entries, &range, parsed.io);
    for w in &sel.warnings {
        ex.warn(&prog, w);
    }
    if let Some(f) = &sel.fatal {
        ex.die(&prog, f);
    }
    for w in &sel.raw_warnings {
        eprintln!("{}", w);
    }

    let mut selected_entries = sel.entries;
    if let Some(distribution) = &o.distribution {
        selected_entries = filter_distribution(&selected_entries, distribution);
    }

    let controls = build_output_controls(&selected_entries, rfc822_out);
    let mut transfer_warnings = Vec::new();
    for c in &controls {
        for w in &c.warnings {
            transfer_warnings.push(w.clone());
        }
    }
    for w in &transfer_warnings {
        ex.warn(&prog, w);
    }

    // output loop: `print "\n" if $count++` per control
    let field = o.show_field.filter(|f| !f.is_empty());
    let mut out = String::new();
    for (count, c) in controls.iter().enumerate() {
        if count > 0 {
            out.push('\n');
        }
        if let Some(f) = &field {
            if let Some(v) = control_field(c, f) {
                out.push_str(&show_field_transform(v));
            }
        } else {
            for (k, v) in &c.fields {
                if let Some(kv) = encode_field_pub(k, v) {
                    out.push_str(&kv);
                }
            }
        }
    }
    print!("{}", out);
}

/// `Dpkg::Control::output()` field encoding (pub wrapper kept local to
/// avoid expanding the library API for one caller).
fn encode_field_pub(name: &str, value: &str) -> Option<String> {
    if !value
        .chars()
        .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}'))
    {
        return None;
    }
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
    for line in parts.iter().skip(1) {
        let trimmed = line.trim_end_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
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

/// The `$@` text from the failed `require Dpkg::Changelog::<Name>`.
fn unknown_format_error(name: &str) -> String {
    format!(
        "Can't locate Dpkg/Changelog/{}.pm in @INC (you may need to install the Dpkg::Changelog::{} module) (@INC entries checked: /etc/perl /usr/local/lib/x86_64-linux-gnu/perl/5.38.2 /usr/local/share/perl/5.38.2 /usr/lib/x86_64-linux-gnu/perl5/5.38 /usr/share/perl5 /usr/lib/x86_64-linux-gnu/perl-base /usr/lib/x86_64-linux-gnu/perl/5.38 /usr/share/perl/5.38 /usr/local/lib/site_perl) at (eval 8) line 2.\n",
        name, name
    )
}
