#![forbid(unsafe_code)]
//! dpkg-parsechangelog — parse debian/changelog to JSON or changelog format.

use sigmaos_dpkg_parsechangelog::{parse_changelog, render_changelog, to_json};
use std::io::Read;
use std::process::ExitCode;

fn usage() -> ! {
    eprintln!("usage: dpkg-parsechangelog [--file F] [-l N] [--json|--changelog]");
    eprintln!("  default: emit deb822-ish changelog for first entry (like dpkg-parsechangelog)");
    std::process::exit(2);
}

fn main() -> ExitCode {
    let mut file: Option<String> = None;
    let mut limit: Option<usize> = None;
    let mut json = false;
    let mut changelog = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-l" | "--lines" => {
                limit = args.next().and_then(|v| v.parse().ok());
            }
            "--file" | "-f" => {
                file = args.next();
            }
            "--json" => json = true,
            "--changelog" => changelog = true,
            "-h" | "--help" => usage(),
            _ => usage(),
        }
    }
    if json && changelog {
        usage();
    }

    let text = match &file {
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

    let entries: Vec<_> = match limit {
        Some(n) => entries.into_iter().take(n).collect(),
        None => entries,
    };

    if json {
        print!("{}", to_json(&entries));
    } else if changelog {
        print!("{}", render_changelog(&entries));
    } else {
        // dpkg-parsechangelog default: deb822 of first entry's metadata.
        // Emulate: print header fields of newest entry.
        if let Some(e) = entries.first() {
            println!("Source: {}", e.package);
            println!("Version: {}", e.version);
            println!("Distribution: {}", e.distribution);
            if let Some(u) = &e.urgency {
                println!("Urgency: {}", u);
            }
            if let Some(m) = &e.maintainer {
                println!("Maintainer: {}", m);
            }
            if let Some(t) = e.timestamp {
                println!("Timestamp: {}", t);
            }
            if let Some(d) = &e.date {
                println!("Date: {}", d);
            }
            for (k, v) in &e.fields {
                println!("{}: {}", k, v);
            }
        }
    }
    ExitCode::SUCCESS
}
