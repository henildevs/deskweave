// SPDX-License-Identifier: GPL-3.0-only

use std::process::ExitCode;

const USAGE: &str = "\
Usage: deskweaved [--version] [--help]
Runs the Deskweave background service. Control it with `deskweave`.
Environment:
  DESKWEAVE_LOG                Log filter (default: info)
  DESKWEAVE_RUNTIME_DIR        Override runtime directory (control socket)
  DESKWEAVE_CONFIG_DIR         Override config directory (config.json)
  DESKWEAVE_DATA_DIR           Override data directory (identity, trusted devices)
  DESKWEAVE_TCP_PORT           Exact TCP port, or 0 for any free port (default: first free in 1716-1764)
  DESKWEAVE_UDP_PORT           UDP discovery port, or 0 to disable listening (default: 1716)
  DESKWEAVE_DISCOVERY_TARGETS  Comma-separated ip:port list overriding all announce targets
  DESKWEAVE_MDNS_PORT          mDNS UDP port, or 0 for a free port (default: 5353)
  DESKWEAVE_TEST_MODE          1 = allow loopback UDP and non-1716-1764 TCP ports (tests only)
  DESKWEAVE_PAIR_TIMEOUT_MS    Pairing timeout in ms (default: 30000; test mode only)";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    if let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" if args.next().is_none() => {
                println!("deskweaved {}", deskweave_core::VERSION);
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" if args.next().is_none() => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("deskweaved: unknown argument '{other}'\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    env_logger::Builder::from_env(env_logger::Env::new().filter_or("DESKWEAVE_LOG", "info")).init();

    let code = deskweave::daemon::run();
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
