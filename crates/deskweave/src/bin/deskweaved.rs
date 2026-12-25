// SPDX-License-Identifier: GPL-3.0-only

// Windows opens a black console for every other kind of program. The tests need one, to close it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(not(test), warn(clippy::too_many_lines))]

use std::io::Write;
use std::process::ExitCode;

use deskweave::packet::is_harmful;

const USAGE: &str = concat!("\
Usage: deskweaved [--version] [--help]
Runs the ", deskweave_core::name!(), " background service. Control it with `deskweave`.
Environment:
  DESKWEAVE_LOG                Log filter (default: info)
  DESKWEAVE_RUNTIME_DIR        Override runtime directory (control socket)
  DESKWEAVE_CONFIG_DIR         Override config directory (config.json)
  DESKWEAVE_DATA_DIR           Override data directory (identity, trusted devices)
  DESKWEAVE_TCP_PORT           Exact TCP port, or 0 for any free port (default: first free in 1716-1764)
  DESKWEAVE_UDP_PORT           UDP discovery port, or 0 to disable listening (default: 1716)
  DESKWEAVE_DISCOVERY_TARGETS  Comma-separated ip:port list overriding all announce targets
  DESKWEAVE_MDNS_PORT          mDNS UDP port, or 0 for a free port (default: 5353)
  DESKWEAVE_TEST_MODE          1 = allow loopback UDP, non-1716-1764 TCP ports, and login from /tmp (tests only)
  DESKWEAVE_PAIR_TIMEOUT_MS    Pairing timeout in ms (default: 30000; test mode only)");

fn logger(level: &str) -> env_logger::Builder {
    let mut builder = env_logger::Builder::new();
    // A directive for one of their modules would win over the two below.
    let is_ours = |directive: &&str| {
        let name = directive.trim_start();
        !name.starts_with("input_emulation") && !name.starts_with("input_capture")
    };
    let level: Vec<_> = level.split(',').filter(is_ours).collect();
    builder
        .parse_filters(&level.join(","))
        // It writes the keys it injects to its warnings and traces: what the user types.
        .filter_module("input_emulation", log::LevelFilter::Error)
        // The same for the keys it captures, in its debug messages.
        .filter_module("input_capture", log::LevelFilter::Info)
        // Other devices write some of the text. It must not make lines, control the terminal, or
        // fill the disk.
        .format(|out, record| {
            write!(out, "[{:<5} {}] ", record.level(), record.target())?;
            for c in record.args().to_string().chars().take(2000) {
                match is_harmful(c) {
                    true => write!(out, "{}", c.escape_default())?,
                    false => write!(out, "{c}")?,
                }
            }
            writeln!(out)
        });
    builder
}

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

    let log_level = std::env::var("DESKWEAVE_LOG").unwrap_or_else(|_| "info".to_owned());
    let mut logger = logger(&log_level);
    #[cfg(windows)]
    if let Some(log) = deskweave::windows_log::open() {
        logger.target(env_logger::Target::Pipe(Box::new(log)));
        std::panic::set_hook(Box::new(|why| log::error!("{why}")));
    }
    logger.init();

    let code = deskweave::daemon::run();
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use log::{Level, Log, Metadata};

    fn enabled(filter: &str, target: &str, level: Level) -> bool {
        let meta = Metadata::builder().target(target).level(level).build();
        super::logger(filter).build().enabled(&meta)
    }

    #[test]
    fn typed_keys_never_reach_the_log() {
        assert!(enabled("trace", "deskweave::kvm", Level::Trace));
        assert!(!enabled("trace", "input_emulation::wlroots", Level::Warn));
        assert!(enabled("trace", "input_emulation", Level::Error));
        assert!(!enabled("trace", "input_capture::libei", Level::Debug));
        assert!(enabled("trace", "input_capture", Level::Info));

        let filter = "input_emulation::wlroots=trace, input_capture::libei=trace,warn";
        assert!(!enabled(filter, "input_emulation::wlroots", Level::Warn));
        assert!(!enabled(filter, "input_capture::libei", Level::Debug));
        assert!(enabled(filter, "deskweave", Level::Warn));
        assert!(!enabled(filter, "deskweave", Level::Info));
    }
}
