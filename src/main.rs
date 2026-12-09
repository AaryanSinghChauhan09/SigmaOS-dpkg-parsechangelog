#![forbid(unsafe_code)]
//! dpkg-parsechangelog — parse debian/changelog to deb822/rfc822 output.
//!
//! Option surface matches real dpkg-parsechangelog 1.22.x:
//! `-l/--file`, `-c/-n/--count`, `--offset`, `--all`, `--reverse`,
//! `-s/--since`, `-v`, `-u/--until`, `-f/--from`, `-t/--to`,
//! `-S/--show-field`, `--format dpkg|rfc822` (`json` is a SigmaOS
//! extension via `--format json`).

use sigmaos_dpkg_parsechangelog::{
    compare_versions, parse_changelog, render_dpkg, render_rfc822, show_field, to_json,
    ChangelogEntry,
};
use std::cmp::Ordering;
use std::io::Read;
use std::process::ExitCode;

fn usage() -> ! {
    eprintln!("usage: dpkg-parsechangelog [-l|--file <changelog-file>] [options]");
    eprintln!("  -c, -n, --count <n>      include <n> entries (negative: from tail)");
    eprintln!("      --offset <n>        starting point for --count");
    eprintln!("      --all               include all changes");
    eprintln!("      --reverse           reverse order of changes");
    eprintln!("  -s, --since <version>  changes later than <version>");
    eprintln!("  -v <version>           ditto");
    eprintln!("  -u, --until <version>  changes earlier than <version>");
    eprintln!("  -f, --from <version>   changes equal or later than <version>");
    eprintln!("  -t, --to <version>     changes up to or equal <version>");
    eprintln!("  -S, --show-field <f>   show only field <f>");
    eprintln!("      --format <fmt>     dpkg (default) | rfc822 | json");
    std::process::exit(2);
}

struct Opts {
    file: Option<String>,
    count: Option<i64>,
    offset: Option<i64>,
    all: bool,
    reverse: bool,
    since: Vec<String>,
    until: Vec<String>,
    from: Vec<String>,
    to: Vec<String>,
    show_field: Option<String>,
    format: String,
}

fn take_value(args: &mut impl Iterator<Item = String>, opt: &str) -> String {
    args.next().unwrap_or_else(|| {
        eprintln!("dpkg-parsechangelog: {} requires an argument", opt);
        std::process::exit(2);
    })
}

fn parse_args() -> Opts {
    let mut o = Opts {
        file: None,
        count: None,
        offset: None,
        all: false,
        reverse: false,
        since: Vec::new(),
        until: Vec::new(),
        from: Vec::new(),
        to: Vec::new(),
        show_field: None,
        format: "dpkg".into(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-l" | "--file" => o.file = Some(take_value(&mut args, "-l")),
            "-c" | "-n" | "--count" => {
                o.count = Some(take_value(&mut args, "-c").parse().unwrap_or_else(|_| {
                    eprintln!("dpkg-parsechangelog: invalid count");
                    std::process::exit(2);
                }));
            }
            "--offset" => {
                o.offset = Some(
                    take_value(&mut args, "--offset")
                        .parse()
                        .unwrap_or_else(|_| {
                            eprintln!("dpkg-parsechangelog: invalid offset");
                            std::process::exit(2);
                        }),
                );
            }
            "--all" => o.all = true,
            "--reverse" => o.reverse = true,
            "-s" | "--since" => o.since.push(take_value(&mut args, "-s")),
            "-v" => o.since.push(take_value(&mut args, "-v")),
            "-u" | "--until" => o.until.push(take_value(&mut args, "-u")),
            "-f" | "--from" => o.from.push(take_value(&mut args, "-f")),
            "-t" | "--to" => o.to.push(take_value(&mut args, "-t")),
            "-S" | "--show-field" => o.show_field = Some(take_value(&mut args, "-S")),
            "--format" => {
                o.format = take_value(&mut args, "--format");
                if !matches!(o.format.as_str(), "dpkg" | "rfc822" | "json") {
                    eprintln!("dpkg-parsechangelog: unknown output format {}", o.format);
                    std::process::exit(2);
                }
            }
            "-h" | "--help" => usage(),
            "--version" => {
                println!("dpkg-parsechangelog (SigmaOS) 0.1.0");
                std::process::exit(0);
            }
            other => {
                eprintln!("dpkg-parsechangelog: unrecognized option '{}'", other);
                usage();
            }
        }
    }
    o
}

/// Apply version-range filters (--since/--until/--from/--to), all ANDed.
fn version_filtered(entries: &[ChangelogEntry], o: &Opts) -> Vec<ChangelogEntry> {
    entries
        .iter()
        .filter(|e| {
            o.since
                .iter()
                .all(|v| compare_versions(&e.version, v) == Ordering::Greater)
                && o.until
                    .iter()
                    .all(|v| compare_versions(&e.version, v) == Ordering::Less)
                && o.from
                    .iter()
                    .all(|v| compare_versions(&e.version, v) != Ordering::Less)
                && o.to
                    .iter()
                    .all(|v| compare_versions(&e.version, v) != Ordering::Greater)
        })
        .cloned()
        .collect()
}

/// Apply --count/--offset on file order (newest first), then --reverse.
fn select(entries: Vec<ChangelogEntry>, o: &Opts) -> Vec<ChangelogEntry> {
    let filtered = version_filtered(&entries, o);
    let mut sel = if o.all {
        filtered
    } else {
        let n = o.count.unwrap_or(1);
        if n >= 0 {
            filtered.into_iter().take(n as usize).collect()
        } else {
            // negative count: last |n| entries of the file order
            let keep = (-n) as usize;
            let skip = filtered.len().saturating_sub(keep);
            filtered.into_iter().skip(skip).collect()
        }
    };
    if let Some(off) = o.offset {
        if off >= 0 {
            sel = sel.into_iter().skip(off as usize).collect();
        } else {
            let keep_from_tail = (-off) as usize;
            let drop = sel.len().saturating_sub(keep_from_tail);
            sel = sel.into_iter().skip(drop).collect();
        }
    }
    if o.reverse {
        sel.reverse();
    }
    sel
}

fn main() -> ExitCode {
    let o = parse_args();

    let text = match &o.file {
        Some(f) => match std::fs::read_to_string(f) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("dpkg-parsechangelog: {}: {}", f, e);
                return ExitCode::FAILURE;
            }
        },
        None => {
            let mut buf = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut buf) {
                eprintln!("dpkg-parsechangelog: stdin: {}", e);
                return ExitCode::FAILURE;
            }
            buf
        }
    };

    let entries = match parse_changelog(&text) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("dpkg-parsechangelog: {}", e);
            return ExitCode::FAILURE;
        }
    };

    let sel = select(entries, &o);

    if let Some(field) = &o.show_field {
        if let Some(v) = show_field(&sel, field) {
            println!("{}", v);
        }
        return ExitCode::SUCCESS;
    }

    match o.format.as_str() {
        "json" => print!("{}", to_json(&sel)),
        "rfc822" => print!("{}", render_rfc822(&sel)),
        _ => print!("{}", render_dpkg(&sel)),
    }
    ExitCode::SUCCESS
}
