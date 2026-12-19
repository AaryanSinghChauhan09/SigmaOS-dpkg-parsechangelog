// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use sigmaos_dpkg_parsechangelog::{find_closes, find_launchpad_closes};
use std::fs;
use std::process::Command;

#[test]
fn find_closes_extracts_bug_ids() {
    // Arrange
    let changes = " * Fix crash (Closes: #12345, #67890)\n * Update LP (LP: #54321)\n";

    // Act
    let closes = find_closes(changes);
    let lp = find_launchpad_closes(changes);

    // Assert
    assert_eq!(closes, vec!["12345", "67890"]);
    assert_eq!(lp, vec!["54321"]);
}

#[test]
fn cli_version_uses_sigmaos_identity_and_gpl3() {
    // Arrange
    let bin = env!("CARGO_BIN_EXE_dpkg-parsechangelog");

    // Act
    let out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("version");

    // Assert
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("SigmaOS"), "stdout={stdout}");
    assert!(!stdout.contains("Debian "), "stdout={stdout}");
    assert!(stdout.contains("version 3"), "stdout={stdout}");
}

#[test]
fn cli_help_succeeds() {
    // Arrange
    let bin = env!("CARGO_BIN_EXE_dpkg-parsechangelog");

    // Act
    let out = Command::new(bin).arg("--help").output().expect("help");

    // Assert
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage:"));
}

#[test]
fn cli_distribution_filter_selects_matching_entries() {
    // Arrange
    let bin = env!("CARGO_BIN_EXE_dpkg-parsechangelog");
    let dir = std::env::temp_dir().join(format!(
        "sigmaos-dpkg-parsechangelog-{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    let changelog = dir.join("changelog");
    fs::write(
        &changelog,
        "hello (1.0-1) unstable experimental; urgency=medium\n\n  * newest\n\n -- Jane Doe <jane@example.com>  Mon, 01 Jan 2024 00:00:00 +0000\n\nhello (0.9-1) oldstable; urgency=low\n\n  * oldest\n\n -- Jane Doe <jane@example.com>  Sun, 31 Dec 2023 00:00:00 +0000\n",
    )
    .expect("write changelog");

    // Act
    let out = Command::new(bin)
        .args([
            "-l",
            changelog.to_str().unwrap(),
            "--format",
            "rfc822",
            "--distribution",
            "oldstable",
        ])
        .output()
        .expect("run parser");
    let _ = fs::remove_dir_all(&dir);

    // Assert
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Version: 0.9-1"), "stdout={stdout}");
    assert!(
        stdout.contains("Distribution: oldstable"),
        "stdout={stdout}"
    );
    assert!(!stdout.contains("Version: 1.0-1"), "stdout={stdout}");
}
