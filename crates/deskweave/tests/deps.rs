// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/test/lazy-features.js

use std::fs;
use std::path::Path;

const ALLOWED: &[&str] = &["deskweave-core", "tokio", "serde_json", "log", "env_logger"];

fn parse_dependencies_section(toml_text: &str) -> Vec<String> {
    let mut in_deps = false;
    let mut deps = Vec::new();

    for raw_line in toml_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_deps = line == "[dependencies]";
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
