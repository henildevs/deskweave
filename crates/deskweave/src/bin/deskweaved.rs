// SPDX-License-Identifier: GPL-3.0-only

use std::process::ExitCode;

const USAGE: &str = "\
Usage: deskweaved [--version] [--help]
Runs the Deskweave background service. Control it with `deskweave`.
Environment: DESKWEAVE_LOG (log filter, default info), DESKWEAVE_RUNTIME_DIR.";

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
