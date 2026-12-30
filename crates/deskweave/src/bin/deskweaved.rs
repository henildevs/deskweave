// SPDX-License-Identifier: GPL-3.0-only

// Windows opens a black console for every other kind of program. The tests need one, to close it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(not(test), warn(clippy::too_many_lines))]

use std::process::ExitCode;

const USAGE: &str = concat!(
    "\
Usage: deskweaved [--version] [--help]
Runs the ",
    deskweave_core::name!(),
    " background service. Control it with `deskweave`.
Environment:
  DESKWEAVE_LOG                Log filter (default: info)"
);

/// The tests have more.
const TESTS: &str = if deskweave_core::test_env::HERE {
    "\
  DESKWEAVE_RUNTIME_DIR        Override runtime directory (control socket)
  DESKWEAVE_CONFIG_DIR         Override config directory (config.json)
  DESKWEAVE_DATA_DIR           Override data directory (identity, trusted devices)
  DESKWEAVE_TCP_PORT           Exact TCP port, or 0 for any free port (default: first free in 1716-1764)
  DESKWEAVE_UDP_PORT           UDP discovery port, or 0 to disable listening (default: 1716)
  DESKWEAVE_DISCOVERY_TARGETS  Comma-separated ip:port list overriding all announce targets
  DESKWEAVE_MDNS_PORT          mDNS UDP port, or 0 for a free port (default: 5353)
  DESKWEAVE_TEST_MODE          1 = allow loopback UDP, non-1716-1764 TCP ports, and login from /tmp (tests only)
  DESKWEAVE_PAIR_TIMEOUT_MS    Pairing timeout in ms (default: 30000; test mode only)"
} else {
    ""
};

fn main() -> ExitCode {
    deskweave_core::starts();
    let mut args = std::env::args().skip(1);
    if let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" if args.next().is_none() => {
                println!("deskweaved {}", deskweave_core::VERSION);
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" if args.next().is_none() => {
                println!("{USAGE}{TESTS}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("deskweaved: unknown argument '{other}'\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    deskweave::logger::start();
    let code = deskweave::daemon::run();
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
