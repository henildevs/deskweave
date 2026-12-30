// SPDX-License-Identifier: GPL-3.0-only
//! Runs with the tests of the window, too: a change to the window alone runs no others.

use std::fs;
use std::path::{Path, PathBuf};

/// These only look like the name that people see. We find our own files and fonts by them.
const STAYS: &[&str] = &[
    "\"# Made by Deskweave\"",
    "\"/Library/Application Support/Deskweave/policy.json\"",
    "\"Deskweave Text\"",
    "\"Deskweave Headings\"",
];

/// Only so the check of what we give away finds a program that was built for the tests.
#[test]
fn each_program_starts_with_our_first_call() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut all = Vec::new();
    sources(&crates, &mut all);
    let is_program = |path: &&PathBuf| {
        path.ends_with("src/main.rs") || path.parent().is_some_and(|at| at.ends_with("src/bin"))
    };
    let programs: Vec<_> = all.iter().filter(is_program).collect();
    assert_eq!(programs.len(), 5, "{programs:?}");
    for path in programs {
        let text = fs::read_to_string(path).expect("read");
        assert!(
            text.contains("\n    deskweave_core::starts();\n"),
            "{path:?}"
        );
    }
}

fn sources(folder: &Path, all: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).expect("read").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, all);
        } else if path.extension().is_some_and(|e| e == "rs" || e == "slint") {
            all.push(path);
        }
    }
}

#[test]
fn the_name_is_typed_in_one_place() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut all = Vec::new();
    for folder in [
        "deskweave-core/src",
        "deskweave/src",
        "deskweave-ui/src",
        "deskweave-ui/ui",
    ] {
        sources(&crates.join(folder), &mut all);
    }
    let (mut typed, mut seen) = (Vec::new(), [false; STAYS.len()]);
    for path in all {
        if path.ends_with("deskweave-core/src/name.rs") || path.ends_with("name_test.rs") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("read");
        // The tests stand at the end of a file, and say what people should see.
        for (n, line) in text
            .lines()
            .enumerate()
            .take_while(|l| l.1 != "mod tests {")
        {
            // A comment, and not an address in a text.
            let line = format!(" {line}");
            let mut line = line.split(" //").next().unwrap_or_default().to_owned();
            for (stays, seen) in STAYS.iter().zip(&mut seen) {
                *seen |= line.contains(stays);
                line = line.replace(stays, "");
            }
            if line.contains("Deskweave") || line.contains("Weave") {
                typed.push(format!("{}:{}", path.display(), n + 1));
            }
        }
    }
    assert!(
        typed.is_empty(),
        "use `deskweave_core::name!()` in {typed:#?}"
    );
    assert_eq!(seen, [true; STAYS.len()], "{STAYS:?}");
}
