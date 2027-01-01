// SPDX-License-Identifier: GPL-3.0-only
//! What the desktop does for us. The dialog for files or for one folder: nobody waits for it, `then`
//! hears what was chosen, which is nothing if somebody closed it. And showing a file in its folder.
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use deskweave_core::{
    bus,
    dbus_thread::{CALL, Connection},
};

#[cfg(windows)]
pub use crate::windows_shell::{choose, reveal};

/// An error: this desktop has no such dialog, or it is [`SILENT`].
pub type Chosen = Result<Vec<PathBuf>, String>;
/// It has one, but nothing came back, or its portal ended.
pub const SILENT: &str = "the desktop does not answer";

#[cfg(target_os = "linux")]
pub fn choose(title: &'static str, folder: bool, then: impl FnOnce(Chosen) + Send + 'static) {
    std::thread::spawn(move || {
        then(ask(title, folder));
    });
}

/// Every desktop answers it with a dialog of its own.
#[cfg(target_os = "linux")]
fn ask(title: &str, folder: bool) -> Chosen {
    let options = [("directory", folder.into()), ("multiple", (!folder).into())].into();
    // Somebody closed it: nothing was chosen.
    let chosen = portal("FileChooser", "OpenFile", title.into(), options)?;
    let uris = chosen.unwrap_or_default().remove("uris");
    let uris = uris.map(Vec::<String>::try_from).transpose();
    let uris = uris.map_err(|e| e.to_string())?.unwrap_or_default();
    Ok(uris.iter().filter_map(|uri| path(uri)).collect())
}

/// Shows a file or folder in the folder it is in, or `inside`: what is in this folder. `then` hears if that did not
/// work, and whether it is there.
#[cfg(target_os = "linux")]
pub fn reveal(path: PathBuf, inside: bool, then: impl FnOnce(bool) + Send + 'static) {
    let method = if inside { "OpenFile" } else { "OpenDirectory" };
    let show = move |path: &PathBuf| {
        let file = open(path, inside).map_err(|e| e.to_string())?;
        let file = zbus::zvariant::Fd::from(std::os::fd::OwnedFd::from(file));
        match portal("OpenURI", method, file.into(), Default::default())? {
            // 1: the user closed something.
            Ok(_) | Err(1) => Ok(()),
            Err(_) => Err(String::new()),
        }
    };
    std::thread::spawn(move || {
        if show(&path).is_err() {
            then(is_there(&path, inside));
        }
    });
}

/// For the desktop. "OpenFile" would hand anything to the program for it, so `inside` gives nothing but a folder.
#[cfg(target_os = "linux")]
fn open(path: &std::path::Path, inside: bool) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let only = if inside { libc::O_DIRECTORY } else { 0 };
    let mut options = std::fs::OpenOptions::new();
    options.read(true).custom_flags(only).open(path)
}

/// Something else in the place of a folder is not the folder.
pub fn is_there(path: &std::path::Path, inside: bool) -> bool {
    if inside { path.is_dir() } else { path.exists() }
}

/// Asks `org.freedesktop.portal.*` and waits for what the user does. Inside: what it brought, or 1 if somebody closed it.
#[cfg(target_os = "linux")]
fn portal(
    interface: &str,
    method: &str,
    what: zbus::zvariant::Value<'_>,
    options: bus::Options<'_>,
) -> Result<Result<bus::Results, u32>, String> {
    let bus = Connection::with(&bus::bus_address()?, bus::LONGEST_OF_ALL)?;
    portal_of(bus, CALL, (interface, method), what, options)
}

/// `limit`: for the portal to take the question, not for the person.
#[cfg(target_os = "linux")]
fn portal_of(
    mut bus: Connection,
    limit: Duration,
    (interface, method): (&str, &str),
    what: zbus::zvariant::Value<'_>,
    mut options: bus::Options<'_>,
) -> Result<Result<bus::Results, u32>, String> {
    bus.watch_name(bus::PORTAL)?;
    let portal = bus.start(bus::PORTAL)?;
    // The answer is a signal of an object that has our name on the bus. Whoever asks first and
    // listens then can miss it.
    let me = bus.name.trim_start_matches(':').replace('.', "_");
    let request = format!("{}/request/{me}/deskweave", bus::PATH);
    bus.watch(&format!(
        "type='signal',sender='{}',path='{request}',interface='org.freedesktop.portal.Request',member='Response'",
        bus::PORTAL
    ))?;
    options.insert("handle_token", "deskweave".into());
    let body = zbus::zvariant::StructureBuilder::new()
        .add_field("")
        .append_field(what)
        .add_field(options)
        .build()
        .map_err(|e| e.to_string())?;
    let interface = format!("org.freedesktop.portal.{interface}");
    let call = bus::call(&portal, bus::PATH, &interface, method, &body);
    bus.send(&call)?;
    let mut end = Some(Instant::now() + limit);
    loop {
        let message = bus.next(end)?;
        if let Some(said) = bus::reply_to(bus::serial(&call), Some(&portal), &message) {
            said?;
            // The person may take as long as they want.
            end = None;
        } else if bus::new_owner(&message, bus::PORTAL).is_some() {
            return Err(SILENT.to_owned());
        // Any program can send us such a signal, and the rule does not stop it: a file of its choice.
        } else if bus::is_from(&message, &portal)
            && let Some(answer) = bus::response(&message, &request)
        {
            return Ok(answer);
        }
    }
}

/// `file:///a%20b`. A portal gives only those.
#[cfg(target_os = "linux")]
pub fn path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut parts = uri.strip_prefix("file://")?.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let (code, rest) = part.split_at_checked(2)?;
        bytes.push(u8::from_str_radix(code, 16).ok()?);
        bytes.extend(rest.as_bytes());
    }
    Some(std::ffi::OsString::from_vec(bytes).into()).filter(|path: &PathBuf| path.is_absolute())
}

#[cfg(target_os = "macos")]
pub fn choose(title: &'static str, folder: bool, then: impl FnOnce(Chosen) + Send + 'static) {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    let main = objc2::MainThreadMarker::new().expect("the window presses on the main thread");
    let panel = NSOpenPanel::openPanel(main);
    // It has no line for a title any more, but one for this.
    panel.setMessage(Some(&objc2_foundation::NSString::from_str(title)));
    panel.setCanChooseFiles(!folder);
    panel.setCanChooseDirectories(folder);
    panel.setAllowsMultipleSelection(!folder);
    let (then, shown) = (std::cell::Cell::new(Some(then)), panel.clone());
    // Not `runModal`: it would run a second event loop inside the one of the window.
    panel.beginWithCompletionHandler(&block2::RcBlock::new(move |answer| {
        let Some(then) = then.take() else { return };
        let mut chosen = Vec::new();
        if answer == NSModalResponseOK {
            let paths = shown.URLs().into_iter().filter_map(|url| url.path());
            chosen.extend(paths.map(|path| path.to_string().into()));
        }
        // The sizes are read next, and the disk may sleep: not here, where the window lives.
        std::thread::spawn(move || then(Ok(chosen)));
    }));
}

#[cfg(target_os = "macos")]
pub fn reveal(path: PathBuf, inside: bool, then: impl FnOnce(bool) + Send + 'static) {
    use objc2_foundation::{NSArray, NSString, NSURL};
    // The Finder looks through a link only when it opens it.
    let real = if inside {
        path.canonicalize()
    } else {
        Ok(path)
    };
    let Some(path) = real.ok().filter(|path| is_there(path, inside)) else {
        return then(false);
    };
    let name = NSString::from_str(&path.to_string_lossy());
    let space = objc2_app_kit::NSWorkspace::sharedWorkspace();
    // A program is a folder, too, and to open it would start it. So that is only shown in the folder it is in.
    if inside && !space.isFilePackageAtPath(&name) {
        if !space.selectFile_inFileViewerRootedAtPath(None, &name) {
            then(true);
        }
        return;
    }
    let url = NSURL::fileURLWithPath(&name);
    space.activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
}

/// Opens the settings of the system: for this program in the network, or for Accessibility. Linux needs neither.
#[cfg(any(target_os = "linux", test))]
pub fn settings(_is_network: bool) {}

#[cfg(all(target_os = "macos", not(test)))]
pub fn settings(is_network: bool) {
    use objc2_foundation::{NSString, NSURL};
    let place = match is_network {
        true => "Privacy_LocalNetwork",
        false => "Privacy_Accessibility",
    };
    let place = format!("x-apple.systempreferences:com.apple.preference.security?{place}");
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(&place)) {
        objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

/// The page with the programs that the firewall lets through.
#[cfg(all(windows, not(test)))]
pub fn settings(_is_network: bool) {
    let folder = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let program = PathBuf::from(folder).join(r"System32\control.exe");
    let page = [
        "/name",
        "Microsoft.WindowsFirewall",
        "/page",
        "pageConfigureApps",
    ];
    let _ = std::process::Command::new(program).args(page).spawn();
}

/// Whether the person has told this system that nothing should move.
#[cfg(target_os = "linux")]
pub fn is_calm(then: impl FnOnce(bool) + Send + 'static) {
    std::thread::spawn(move || {
        if let Ok(all) = looks() {
            then(wants_calm(&all));
        }
    });
}

#[cfg(target_os = "linux")]
type Looks = std::collections::HashMap<String, bus::Results>;

/// Each desktop has its own word for it, and a newer one is for all.
#[cfg(target_os = "linux")]
const LOOKS: [(&str, &str); 3] = [
    ("org.freedesktop.appearance", "reduced-motion"),
    ("org.gnome.desktop.interface", "enable-animations"),
    ("org.kde.kdeglobals.KDE", "AnimationDurationFactor"),
];

#[cfg(target_os = "linux")]
fn looks() -> Result<Looks, String> {
    let mut bus = Connection::open(&bus::bus_address()?)?;
    let groups = LOOKS.map(|(group, _)| group).to_vec();
    let interface = "org.freedesktop.portal.Settings";
    let all = bus::call(bus::PORTAL, bus::PATH, interface, "ReadAll", &(groups,));
    let said = bus.ask(&all, Instant::now() + CALL)?;
    said.body().deserialize().map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
fn wants_calm(all: &Looks) -> bool {
    use zbus::zvariant::Value;
    let is_said = |(group, key): (&str, &str)| match all.get(group)?.get(key).map(|it| &**it)? {
        Value::U32(reduced) => Some(*reduced == 1),
        Value::Bool(moves) => Some(!moves),
        Value::Str(factor) => factor.parse::<f32>().ok().map(|factor| factor == 0.0),
        _ => None,
    };
    LOOKS.into_iter().filter_map(is_said).any(|calm| calm)
}

#[cfg(target_os = "macos")]
pub fn is_calm(then: impl FnOnce(bool) + Send + 'static) {
    let space = objc2_app_kit::NSWorkspace::sharedWorkspace();
    then(space.accessibilityDisplayShouldReduceMotion());
}

#[cfg(windows)]
pub fn is_calm(then: impl FnOnce(bool) + Send + 'static) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut moves = windows::core::BOOL::from(true);
    let to = Some((&raw mut moves).cast());
    // SAFETY: For this question Windows writes one BOOL, and it lives longer than the call.
    if unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, to, Default::default()) }
        .is_ok()
    {
        then(!moves.as_bool());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn each_desktop_says_in_its_way_that_nothing_moves() {
        use zbus::zvariant::Value;
        let says = |at: usize, value: Value<'_>| {
            let (group, key) = LOOKS[at];
            let value = value.try_into().expect("a value");
            let group = (group.to_owned(), [(key.to_owned(), value)].into());
            wants_calm(&[group].into())
        };
        assert!(says(0, 1u32.into()) && !says(0, 0u32.into()));
        assert!(says(1, false.into()) && !says(1, true.into()));
        assert!(says(2, "0".into()) && says(2, "0.0".into()) && !says(2, "0.5".into()));
        assert!(!says(2, "".into()) && !wants_calm(&Looks::new()));
    }

    #[test]
    fn a_path_from_the_portal() {
        assert_eq!(path("file:///a/b%20%C3%A4.txt"), Some("/a/b ä.txt".into()));
        assert_eq!(path("file:///100%25"), Some("/100%".into()));
        for bad in [
            "http://a/b",
            "/a",
            "file:///%",
            "file:///%zz",
            "file://host/a",
            "file:///%€",
        ] {
            assert_eq!(path(bad), None, "{bad}");
        }
    }

    /// A portal where the title says what happens to the question.
    struct Portal;

    #[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
    impl Portal {
        async fn open_file(
            &self,
            _parent: String,
            title: String,
            _options: bus::Results,
            #[zbus(header)] call: zbus::message::Header<'_>,
            #[zbus(connection)] bus: &zbus::Connection,
        ) -> zbus::zvariant::OwnedObjectPath {
            let sender = call.sender().expect("a name").trim_start_matches(':');
            let request = format!(
                "{}/request/{}/deskweave",
                bus::PATH,
                sender.replace('.', "_")
            );
            let (of, bus) = (request.clone(), bus.clone());
            match &*title {
                "takes long" => drop(std::thread::spawn(move || {
                    std::thread::sleep(3 * LIMIT);
                    let interface = "org.freedesktop.portal.Request";
                    let what = (
                        0u32,
                        bus::Options::from([("uris", vec!["file:///a"].into())]),
                    );
                    let told = bus.emit_signal(None::<&str>, &*of, interface, "Response", &what);
                    zbus::block_on(told).expect("told");
                })),
                "ends" => drop(std::thread::spawn(move || {
                    std::thread::sleep(3 * LIMIT);
                    zbus::block_on(bus.release_name(bus::PORTAL)).expect("released");
                })),
                _ => std::future::pending().await,
            }
            request.try_into().expect("a path")
        }
    }

    const LIMIT: Duration = Duration::from_secs(1);

    #[test]
    fn a_person_has_all_the_time_and_a_portal_has_not() {
        let bus = crate::looks::tests::bus();
        let portal = zbus::connection::Builder::address(bus.address()).expect("an address");
        let portal = portal.name(bus::PORTAL).expect("a name");
        let portal = portal.serve_at(bus::PATH, Portal).expect("a path");
        let _portal = zbus::block_on(portal.build()).expect("a portal");
        let asks = |title: &'static str| {
            let (path, (tell, hear)) = (bus.path(), std::sync::mpsc::channel());
            std::thread::spawn(move || {
                let what = ("FileChooser", "OpenFile");
                let said = Connection::with(&path, bus::LONGEST_OF_ALL).map_err(str::to_owned);
                let said = said.and_then(|ours| {
                    portal_of(ours, LIMIT, what, title.into(), bus::Options::new())
                });
                tell.send(said.map(|said| said.map(|all| all.contains_key("uris"))))
            });
            hear.recv_timeout(20 * LIMIT).expect("it waits for ever")
        };
        assert_eq!(asks("does not take it"), Err(SILENT.into()));
        assert_eq!(asks("takes long"), Ok(Ok(true)));
        assert_eq!(asks("ends"), Err(SILENT.into()));
    }

    /// The desktop is not asked here: it would show what it gets.
    #[test]
    fn only_a_folder_is_opened() {
        let file = std::env::current_exe().expect("a path");
        let folder = file.parent().expect("a folder");
        assert!(open(folder, true).is_ok() && is_there(folder, true));
        assert!(open(&file, true).is_err() && !is_there(&file, true));
        assert!(open(&file, false).is_ok() && is_there(&file, false));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::{fs, process::Command, thread::sleep, time::Duration};

    /// Also behind a link. This opens the Finder.
    #[test]
    fn a_folder_is_opened_and_a_program_is_not_started() {
        let at = std::env::temp_dir().join(format!("deskweave-shows-{}", std::process::id()));
        let (app, link, mark) = (at.join("One.app"), at.join("la"), at.join("mark"));
        let inner = app.join("Contents/MacOS");
        fs::create_dir_all(&inner).expect("a folder");
        let about = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>one</string>\
            <key>CFBundleIdentifier</key><string>deskweave.shows.one</string>\
            <key>CFBundlePackageType</key><string>APPL</string></dict></plist>";
        fs::write(app.join("Contents/Info.plist"), about).expect("written");
        let program = inner.join("one");
        fs::write(
            &program,
            format!("#!/bin/sh\necho x >> '{}'\n", mark.display()),
        )
        .expect("written");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("a program");
        symlink(&app, &link).expect("a link");

        let folder = at.join("files that came");
        fs::create_dir(&folder).expect("a folder");
        for path in [&folder, &app, &link] {
            reveal(path.clone(), true, |_| panic!("the Finder did not come"));
        }
        // No folder, and nothing at all.
        for path in [program, at.join("not there")] {
            let (tell, hear) = std::sync::mpsc::channel();
            reveal(path, true, move |is_there| {
                tell.send(is_there).expect("we wait")
            });
            assert_eq!(hear.recv(), Ok(false));
        }
        sleep(Duration::from_secs(5));
        assert!(!mark.exists(), "it was started");

        // It is a program that can be started.
        assert!(
            Command::new("open")
                .arg(&app)
                .status()
                .expect("open")
                .success()
        );
        let limit = std::time::Instant::now() + Duration::from_secs(30);
        let read = || fs::read_to_string(&mark).unwrap_or_default();
        while !read().ends_with('\n') {
            assert!(
                std::time::Instant::now() < limit,
                "it does not start at all"
            );
            sleep(Duration::from_millis(100));
        }
        assert_eq!(read(), "x\n");
        fs::remove_dir_all(&at).expect("removed");
    }
}
