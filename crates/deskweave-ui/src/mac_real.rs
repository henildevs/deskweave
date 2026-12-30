// SPDX-License-Identifier: GPL-3.0-only
//! A real app on a Mac connects with a second computer that has only a service: once where macOS lets both control the
//! computer, and once where it allows neither, until a person does. See `one_real`.
use super::*;
use crate::by_hand::*;
use crate::one_real::*;
use std::ffi::{CString, OsStr, c_int, c_short};
use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::thread::sleep;

/// The programs that macOS lets do what it asks a person for.
const ALLOWED: &str = "/Library/Application Support/com.apple.TCC/TCC.db";

const REGISTERS: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

#[test]
fn an_app_on_a_mac() {
    connects_where("deskweave-ui", true);
    // Only on a computer that is thrown away afterwards: it writes to the list of macOS.
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        connects_where("deskweave-ui-asks", false);
    }
}

fn connects_where(name: &str, is_allowed: bool) {
    let Some(both) = Both::new(name) else {
        return;
    };
    let mut service = Command::new(&both.program);
    let mut app = window_for(&both.app(), "mac_real::app");
    if !is_allowed {
        // A program that runs sees a change of the list only if an app has started it, as it is with ours.
        let theirs = both.other.join("Other.app/Contents/MacOS/other");
        fs::create_dir_all(theirs.with_file_name("")).expect("a folder");
        fs::copy(both.app(), &theirs).expect("copied");
        fs::copy(&both.program, theirs.with_file_name("deskweaved")).expect("copied");
        let ids = [&both.app(), &theirs].map(|program| is_an_app(program));
        service = alone(&window_for(&theirs, "mac_real::starts"));
        app = alone(&app);
        app.env("ASKS", ids.join(" "));
    }
    let _other = Program(both.of(&both.other, &mut service).spawn().expect("starts"));
    let stops = [&both.home, &both.other].map(|home| both.stop(home));
    let app = both.of(&both.home, &mut app).status().expect("an app");
    for mut stop in stops {
        let stopped = stop.0.output().expect("it runs");
        assert!(app.success() && stopped.status.success(), "{stopped:?}");
    }
    fs::remove_dir_all(&both.folder).expect("removed");
}

/// macOS shows an app only from the main thread. Here that waits for this test, so it is interrupted there.
#[test]
#[ignore = "started by an_app_on_a_mac"]
fn app() {
    let (tell, hear) = channel();
    ENDS.set(tell).expect("once in a process");
    // SAFETY: Here only two threads run, and this one does not take the signal. So the other one does, which waits
    // without a lock, and may do everything there. A panic ends the program with an error.
    unsafe {
        let mut signals = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGUSR1);
        libc::pthread_sigmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
        let run: extern "C" fn(c_int) = on_main;
        libc::signal(libc::SIGUSR1, run as libc::sighandler_t);
        assert_eq!(libc::kill(libc::getpid(), libc::SIGUSR1), 0);
    }
    hear.recv().expect("it ends");
}

static ENDS: std::sync::OnceLock<Sender<()>> = std::sync::OnceLock::new();

extern "C" fn on_main(_: c_int) {
    without_menu().expect("no menu");
    window_that(|| {
        begins();
        let ids = std::env::var("ASKS").unwrap_or_default();
        connects(|chosen| match (ids.split_once(' '), chosen) {
            (Some((app, _)), "share") => {
                go("system");
                // Whoever says yes before that loses it. And without the question nobody finds Weave in the settings.
                at_last("macOS has asked, and noted its own \"no\"", || notes(app));
                allow(app);
            }
            // It goes on where the other one has to be allowed.
            (Some((_, other)), "side") => {
                until("the other Mac has to allow it", |d| {
                    step(d) == Some(Step::Allow) && page(d).waits
                });
                presses_there();
                // Nothing is noted while the first question of macOS is open. So this does not have to come.
                for _ in 0..25 {
                    if notes(other).is_some() {
                        break;
                    }
                    sleep(Duration::from_millis(200));
                }
                allow(other);
            }
            _ => {}
        });
        a_file_goes();
    });
    let ends = ENDS.get().expect("set before");
    ends.send(()).expect("the test waits");
}

/// Makes an app of the folder where this program lies, and gives its ID.
fn is_an_app(program: &Path) -> String {
    let name = program.file_name().and_then(OsStr::to_str);
    let name = name.expect("a text");
    let id = format!("deskweave.test.{name}-{}", std::process::id());
    let about = format!(
        "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>{name}</string>\
         <key>CFBundleIdentifier</key><string>{id}</string>\
         <key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
    );
    let app = program.ancestors().nth(3).expect("a folder");
    fs::write(app.join("Contents/Info.plist"), about).expect("written");
    let service = program.with_file_name("deskweaved");
    let [service, app] = [&service, app].map(|it| it.to_str().expect("a text"));
    does("codesign", &["-f", "-s", "-", service]); // first what lies in it
    does("codesign", &["-f", "-s", "-", app]);
    does(REGISTERS, &["-f", app]); // else macOS does not find it by its ID
    id
}

/// As the person at the other computer does it: "Open System Settings".
fn presses_there() {
    let me = look(|d| d.all["status"]["device_id"].clone());
    let ask = json!({ "id": 1, "cmd": "setup", "args": { "do": "ask", "id": me } });
    let other = PathBuf::from(std::env::var_os("OTHER").expect("set"));
    let mut line = UnixStream::connect(other.join("run/ctl.sock")).expect("it runs");
    writeln!(line, "{ask}").expect("written");
    let mut answer = String::new();
    let read = BufReader::new(line).read_line(&mut answer);
    assert!(read.is_ok() && answer.contains("\"ok\":true"), "{answer}");
}

/// Whether the app stands in the list of macOS.
fn notes(app: &str) -> Option<()> {
    let row = format!("SELECT 1 FROM access WHERE client = '{app}'");
    let rows = does("sudo", &["-n", "sqlite3", ALLOWED, &row]);
    (!rows.is_empty()).then_some(())
}

/// As a person does it with the switch in the System Settings: this app may control the computer.
fn allow(app: &str) {
    let row = format!(
        "INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, \
         indirect_object_identifier, flags) \
         VALUES ('kTCCServiceAccessibility', '{app}', 0, 2, 4, 1, 'UNUSED', 0)"
    );
    does("sudo", &["-n", "sqlite3", ALLOWED, &row]);
}

/// Returns what it writes.
fn does(program: &str, args: &[&str]) -> Vec<u8> {
    let done = Command::new(program).args(args).output().expect(program);
    assert!(done.status.success(), "{program} {args:?}: {done:?}");
    done.stdout
}

/// macOS asks for this program itself. Else it may do what the one that starts it may, and on GitHub that is everything.
fn alone(command: &Command) -> Command {
    let words = [command.get_program()]
        .into_iter()
        .chain(command.get_args());
    let words: Vec<_> = words.map(|word| word.to_str().expect("a text")).collect();
    let me = std::env::current_exe().expect("a path");
    let mut alone = window_for(&me, "mac_real::becomes");
    alone.env("BECOMES", words.join("\n"));
    alone
}

/// The app of the other computer: it only has the service.
#[test]
#[ignore = "started by an_app_on_a_mac"]
fn starts() {
    let me = std::env::current_exe().expect("a path");
    let service = Command::new(me.with_file_name("deskweaved")).status();
    assert!(service.expect("it runs").success());
}

#[test]
#[ignore = "started by an_app_on_a_mac"]
fn becomes() {
    unsafe extern "C" {
        fn responsibility_spawnattrs_setdisclaim(
            how: *mut libc::posix_spawnattr_t,
            is_alone: c_int,
        ) -> c_int;
    }
    let words = std::env::var("BECOMES").expect("set");
    let words = words.split('\n').map(CString::new);
    let words: Vec<_> = words.map(|word| word.expect("no zero")).collect();
    let mut list: Vec<_> = words.iter().map(|word| word.as_ptr().cast_mut()).collect();
    list.push(std::ptr::null_mut());
    let mut how = std::ptr::null_mut();
    // SAFETY: `how` is made by the first call. The texts and their list, which ends with null, live until this program
    // is another one, and no other thread changes the environment.
    let why = unsafe {
        assert_eq!(libc::posix_spawnattr_init(&mut how), 0);
        let same_process = libc::POSIX_SPAWN_SETEXEC as c_short;
        assert_eq!(libc::posix_spawnattr_setflags(&mut how, same_process), 0);
        assert_eq!(responsibility_spawnattrs_setdisclaim(&mut how, 1), 0);
        let around = *libc::_NSGetEnviron();
        let nobody = std::ptr::null_mut();
        libc::posix_spawn(
            nobody,
            list[0],
            std::ptr::null(),
            &how,
            list.as_ptr(),
            around,
        )
    };
    panic!("{}", std::io::Error::from_raw_os_error(why));
}
