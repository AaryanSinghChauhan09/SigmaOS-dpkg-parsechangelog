// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use sigmaos_dpkg_parsechangelog::{find_closes, find_launchpad_closes};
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
