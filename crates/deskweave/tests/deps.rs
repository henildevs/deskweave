// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/test/lazy-features.js

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const ALLOWED: &[&str] = &[
    "deskweave-core",
    "tokio",
    "serde",
    "serde_json",
    "log",
    "env_logger",
    "rustls",
    "tokio-rustls",
    "rcgen",
    "x509-cert",
    "socket2",
    "ring",
    "if-addrs",
    "simple-dns",
    "libc",
    "windows-sys",
    "png",
    "x11rb",
    "wayland-client",
    "wayland-protocols",
    "wayland-protocols-wlr",
    "wayland-protocols-misc",
    "objc2",
    "objc2-foundation",
    "objc2-app-kit",
    "input-event",
    "input-capture",
    "futures-core",
    "core-graphics",
    "core-foundation",
    "zbus",
    "reis",
];

fn is_dependencies_header(line: &str) -> bool {
    line == "[dependencies]" || (line.starts_with("[target.") && line.ends_with(".dependencies]"))
}

fn parse_dependencies_section(toml_text: &str) -> Vec<String> {
    let mut in_deps = false;
    let mut deps = Vec::new();

    for raw_line in toml_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_deps = is_dependencies_header(line);
            continue;
        }
        if !in_deps {
            continue;
        }

        let name = if let Some((lhs, _rhs)) = line.split_once('=') {
            let lhs = lhs.trim();
            lhs.strip_suffix(".workspace").unwrap_or(lhs).trim()
        } else {
            continue;
        };

        if !name.is_empty() {
            deps.push(name.to_owned());
        }
    }

    deps
}

#[test]
fn daemon_dependencies_are_allowlisted() {
    let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let contents = fs::read_to_string(&manifest_path).expect("read crates/deskweave/Cargo.toml");
    let deps = parse_dependencies_section(&contents);
    assert!(
        !deps.is_empty(),
        "expected non-empty [dependencies] section"
    );

    for name in deps {
        assert!(
            ALLOWED.contains(&name.as_str()),
            "dependency {name} is not allowed in the daemon; see docs/architecture.md section 3"
        );
    }
}

#[test]
fn what_must_not_come_back_is_not_in_the_lockfile() {
    let lock_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let contents = fs::read_to_string(&lock_path).expect("read Cargo.lock");
    let forbidden = ["aws-lc-rs", "aws-lc-sys", "cmake", "input-emulation"];
    for line in contents.lines() {
        let trimmed = line.trim();
        for name in forbidden {
            assert_ne!(
                trimmed,
                format!("name = \"{name}\""),
                "forbidden crate {name} found in Cargo.lock"
            );
        }
    }
}

/// `input-capture` brings one too. Another version here would link a second D-Bus stack.
#[test]
fn the_lockfile_has_one_zbus() {
    let lock_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let contents = fs::read_to_string(&lock_path).expect("read Cargo.lock");
    assert_eq!(contents.matches("name = \"zbus\"\n").count(), 1);
}

/// See "Direction of the imports" in docs/architecture.md. This test forbids more: no feature imports
/// another one, except `kvm`, which uses the pop-ups of `notify`. It reads the text of the files, and
/// does not look into `super::{...}`.
#[test]
fn features_import_neither_the_daemon_nor_each_other() {
    const FEATURES: [&str; 6] = ["clipboard", "files", "icon", "kvm", "mdns", "notify"];
    let inside = |folder: &Path| -> Vec<_> {
        let entries = fs::read_dir(folder).expect("read a folder");
        entries.map(|e| e.expect("an entry").path()).collect()
    };
    // `windows_icon.rs` and `icon_view.rs` belong to `icon`.
    fn feature_of(module: &str) -> &str {
        let module = module.trim_start_matches("windows_");
        module.trim_end_matches("_view")
    }
    let mut found = BTreeSet::new();
    for path in inside(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src")) {
        let name = path.file_stem().and_then(|name| name.to_str());
        let feature = feature_of(name.expect("a name"));
        if !FEATURES.contains(&feature) {
            continue;
        }
        found.insert(feature.to_owned());
        let mut paths = vec![path.clone()];
        while let Some(path) = paths.pop() {
            if path.is_dir() {
                paths.extend(inside(&path));
                continue;
            }
            let text = fs::read_to_string(&path).expect("read a source file");
            let file = path.display();
            assert!(
                !text.contains("crate::{"),
                "{file}: this test cannot read `use crate::{{...}}`; write one `use crate::...` for each module"
            );
            for import in ["crate::", "super::"]
                .iter()
                .flat_map(|p| text.split(p).skip(1))
            {
                let end = import.find(|c: char| c != '_' && !c.is_alphanumeric());
                let module = feature_of(&import[..end.unwrap_or(import.len())]);
                let is_fine = module == feature
                    || (feature, module) == ("kvm", "notify")
                    || !FEATURES.contains(&module)
                        && !["app", "control", "daemon"].contains(&module);
                assert!(is_fine, "{file}: `{feature}` imports `{module}`");
            }
        }
    }
    assert_eq!(found, FEATURES.map(str::to_owned).into());
}
