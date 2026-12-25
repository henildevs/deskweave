// SPDX-License-Identifier: GPL-3.0-only

//! The icon in the real menu bar of a Mac, as VoiceOver sees it.

use std::process::Command;

use super::{DaemonGuard, output};

pub const PROGRAM: &str = env!("CARGO_BIN_EXE_deskweave-icon");
const ITEM: &str = "menu bar item 1 of menu bar -1";

/// With this the daemon shows its icon there. Without it no test does.
pub fn shown_there() -> Vec<(&'static str, String)> {
    vec![("DESKWEAVE_ICON_PROGRAM", PROGRAM.to_owned())]
}

/// Tells the icon to do something. In AppleScript, `it` is the icon and `its menu 1` the menu.
pub fn tell(what: &str) -> Command {
    let script = format!(
        "with timeout of 20 seconds
        tell application \"System Events\" to tell {ITEM} of process \"deskweave-icon\" to {what}
        end timeout"
    );
    let mut command = Command::new("osascript");
    command.args(["-e", &script]);
    command
}

/// `None` if there is no icon.
pub fn ask(what: &str) -> Option<String> {
    let out = output(&mut tell(what));
    if !out.status.success() {
        eprintln!("{what}: {}", String::from_utf8_lossy(&out.stderr));
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The numbers of the programs that this daemon has started for its icon.
pub fn programs(daemon: &DaemonGuard) -> Vec<String> {
    let daemon = daemon.pid().expect("runs").to_string();
    let out = output(Command::new("pgrep").args(["-P", &daemon]));
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    out.lines().map(str::to_owned).collect()
}

pub fn runs(program: &str) -> bool {
    let out = output(Command::new("ps").args(["-o", "stat=", "-p", program]));
    // One that has ended and that nobody has asked for yet runs no more.
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}
