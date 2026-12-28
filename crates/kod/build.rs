use std::env;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use rune_update::win_install::resources::{Resources, embed};

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_owned())
}

/// The time in UTC, such as `2026-01-31 09:05`.
fn date(seconds: u64) -> String {
    let (minutes, days) = (seconds / 60 % (24 * 60), (seconds / 86_400) as i64);
    // Counts from March, so that a leap day is the last of its year.
    let days = days + 719_468;
    let era = days / 146_097;
    let day = days % 146_097;
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    let year = era * 400 + year + next;
    let (hour, minute) = (minutes / 60, minutes % 60);
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Tells the About page what this is built from.
fn describe_build() {
    // All code counts, for the time to be right.
    for path in ["..", "../../languages", "../../assets", "../../Cargo.lock"] {
        println!("cargo:rerun-if-changed={path}");
    }
    if let Some(log) = git(&["rev-parse", "--git-path", "logs/HEAD"]) {
        println!("cargo:rerun-if-changed={log}");
    }
    if let Some(commit) = git(&["log", "-1", "--format=%h"]) {
        println!("cargo:rustc-env=KOD_COMMIT={commit}");
    }
    let time = git(&["log", "-1", "--format=%ct"]).and_then(|time| time.parse().ok());
    if let Some(time) = time {
        println!("cargo:rustc-env=KOD_COMMIT_TIME={}", date(time));
    }
    if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
        println!("cargo:rustc-env=KOD_BUILD_TIME={}", date(now.as_secs()));
    }
}

/// Puts the icon and the version in `kod.exe`.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    describe_build();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = Path::new("../../assets/icon/kod.ico");
    let version = env!("CARGO_PKG_VERSION");
    let resources = Resources::new(icon, Path::new("kod.manifest"), "kod.exe", version);
    if let Err(e) = embed(&resources.names("kod", "kod", "Rakun Labs")) {
        panic!("{e}");
    }
}
