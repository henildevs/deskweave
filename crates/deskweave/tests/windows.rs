// SPDX-License-Identifier: GPL-3.0-only

//! What only Windows does in its own way. The rest is in the tests of all systems.
#![cfg(windows)]

mod common;

use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::windows::process::CommandExt;
use std::process::Command;

use common::{DAEMON_BIN, DaemonGuard, DaemonOptions, free_ports, read_mode, wait_until};
use socket2::{Domain, Socket, Type};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

#[test]
fn nobody_else_can_read_key_and_settings() {
    // Everybody may read what is made here, if nobody says no.
    let tmp = DaemonGuard::new_temp();
    let mut icacls = Command::new("icacls");
    icacls
        .arg(tmp.path())
        .args(["/grant", "*S-1-1-0:(OI)(CI)R"]);
    assert!(common::output(&mut icacls).status.success());
    let daemon = DaemonGuard::start_in(tmp, DaemonOptions::default());
    for (folder, files) in [
        (&daemon.runtime_dir, &[][..]),
        (&daemon.data_dir.join("identity"), &["key.pem", "cert.pem"]),
        (&daemon.data_dir.join("trusted"), &[]),
    ] {
        assert_eq!(read_mode(folder), 0o700);
        for file in files {
            assert_eq!(read_mode(&folder.join(file)), 0o600);
        }
    }
    // The helper wrote this one before the daemon started, with the rights of any file.
    let words = ["feature", "off", "mdns"];
    let changed = daemon.run_cli(&words);
    assert!(changed.status.success(), "{changed:?}");
    assert_eq!(read_mode(&daemon.config_dir.join("config.json")), 0o600);
}

/// Windows lets a program take over a port that is in use, if the first one does not forbid it.
#[test]
fn nobody_can_take_the_port_over() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    for ip in [Ipv4Addr::UNSPECIFIED, Ipv4Addr::LOCALHOST] {
        let thief = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
        thief.set_reuse_address(true).expect("reuse");
        let address = SocketAddrV4::new(ip, daemon.tcp_port);
        assert!(thief.bind(&address.into()).is_err(), "{address}");
    }
}

/// As at the end of the session, or when somebody closes it in a console.
#[test]
fn it_ends_cleanly_when_windows_asks() {
    let tmp = DaemonGuard::new_temp();
    let log = common::log_file(&tmp);
    let mut command = Command::new(DAEMON_BIN);
    for name in ["RUNTIME", "CONFIG", "DATA"] {
        command.env(format!("DESKWEAVE_{name}_DIR"), tmp.path().join(name));
    }
    command
        .envs([("DESKWEAVE_TCP_PORT", "0"), ("DESKWEAVE_UDP_PORT", "0")])
        .envs([
            ("DESKWEAVE_MDNS_PORT", "0"),
            ("DESKWEAVE_DISCOVERY_TARGETS", ""),
        ])
        .stderr(log.try_clone().expect("the log twice"))
        .creation_flags(CREATE_NEW_PROCESS_GROUP);
    let mut child = common::spawn(&mut command);
    common::ready_line(&mut child, &log);
    // SAFETY: Only a number goes in: the group of the new process.
    assert!(unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) } != 0);
    assert_eq!(child.wait().expect("wait").code(), Some(0));
    assert!(common::whole_log(&log).contains("stopped"));
}

/// Nothing is left over that keeps the next one from starting.
#[test]
fn after_a_crash_the_next_one_starts() {
    let port = free_ports(1);
    let mut first = DaemonGuard::start(DaemonOptions {
        tcp_port: port.to_string(),
        ..DaemonOptions::default()
    });
    first.crash();
    let dirs = [&first.config_dir, &first.data_dir, &first.runtime_dir].map(Clone::clone);
    let [config, data, runtime] = dirs;
    let options = DaemonOptions {
        tcp_port: port.to_string(),
        ..DaemonOptions::default()
    };
    let again =
        DaemonGuard::start_with_dirs(DaemonGuard::new_temp(), options, config, data, runtime);
    assert_eq!(again.device_id, first.device_id);
}

/// An address comes and goes on the loopback adapter. Only an administrator may do that, so only CI
/// does: `DESKWEAVE_TEST_ADMIN=1`.
#[test]
fn a_change_of_the_network_is_noticed() {
    if std::env::var_os("DESKWEAVE_TEST_ADMIN").is_none() {
        eprintln!("no administrator, nothing tested");
        return;
    }
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let shown = || {
        let status = daemon.run_cli(&["status"]).stdout;
        String::from_utf8_lossy(&status).contains("10.77.7.1")
    };
    let netsh = |words: &str| {
        let words = format!("interface ipv4 {words}");
        let done = common::output(Command::new("netsh").args(words.split(' ')).arg("name=1"));
        let done = String::from_utf8_lossy(&done.stdout).trim().to_owned();
        assert!(done.is_empty() || done == "Ok.", "{done}");
    };
    assert!(!shown());
    netsh("add address address=10.77.7.1 mask=255.255.255.255");
    wait_until("the new address", shown);
    netsh("delete address address=10.77.7.1");
    wait_until("the address goes", || !shown());
}
