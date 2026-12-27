// SPDX-License-Identifier: GPL-3.0-only
//! What the desktop does for us. The dialog for files or for one folder: nobody waits for it, `then`
//! hears what was chosen, which is nothing if somebody closed it. And showing a file in its folder.
use std::path::PathBuf;

#[cfg(windows)]
pub use crate::windows_shell::{choose, reveal};

/// An error: this desktop has no such dialog.
pub type Chosen = Result<Vec<PathBuf>, String>;

#[cfg(target_os = "linux")]
pub fn choose(title: &'static str, folder: bool, then: impl FnOnce(Chosen) + Send + 'static) {
    std::thread::spawn(move || then(zbus::block_on(ask(title, folder)).map_err(|e| e.to_string())));
}

/// Every desktop answers it with a dialog of its own.
#[cfg(target_os = "linux")]
async fn ask(title: &str, folder: bool) -> zbus::Result<Vec<PathBuf>> {
    use std::collections::HashMap;
    let options = HashMap::from([("directory", folder.into()), ("multiple", (!folder).into())]);
    let (_, mut chosen) = portal("FileChooser", "OpenFile", title, options).await?;
    let uris = chosen.remove("uris").map(Vec::<String>::try_from);
    let uris = uris.transpose()?.unwrap_or_default();
    Ok(uris.iter().filter_map(|uri| path(uri)).collect())
}

/// Shows a file or folder in the folder it is in, or `inside`: what is in this folder. `then` hears if that did not
/// work, and whether it is there.
#[cfg(target_os = "linux")]
pub fn reveal(path: PathBuf, inside: bool, then: impl FnOnce(bool) + Send + 'static) {
    let method = if inside { "OpenFile" } else { "OpenDirectory" };
    let show = async move |path: &PathBuf| {
        let file = zbus::zvariant::Fd::from(std::os::fd::OwnedFd::from(open(path, inside)?));
        let answer = portal("OpenURI", method, file, Default::default()).await?;
        // 1: the user closed something.
        match answer.0 {
            0 | 1 => Ok(()),
            _ => Err(zbus::Error::Failure(String::new())),
        }
    };
    std::thread::spawn(move || {
        if zbus::block_on(show(&path)).is_err() {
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

/// Asks `org.freedesktop.portal.*` and waits for what the user does.
#[cfg(target_os = "linux")]
async fn portal(
    interface: &str,
    method: &str,
    what: impl zbus::export::serde::Serialize + zbus::zvariant::Type,
    mut options: std::collections::HashMap<&str, zbus::zvariant::Value<'_>>,
) -> zbus::Result<Answer> {
    use zbus::{
        Connection, MatchRule, MessageStream, export::ordered_stream::OrderedStreamExt,
        message::Type,
    };

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    let bus = Connection::session().await?;
    // The answer is a signal of an object that has our name on the bus. Whoever asks first and
    // listens then can miss it.
    let me = bus.unique_name().map(|name| name.replace('.', "_"));
    let me = me.unwrap_or_default();
    let request = format!(
        "/org/freedesktop/portal/desktop/request/{}/deskweave",
        me.trim_start_matches(':')
    );
    let answer = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(PORTAL)?
        .path(request)?
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .build();
    let mut answers = MessageStream::for_match_rule(answer, &bus, None).await?;
    let path = "/org/freedesktop/portal/desktop";
    let interface = format!("org.freedesktop.portal.{interface}");
    options.insert("handle_token", "deskweave".into());
    let body = ("", what, options);
    let said = bus
        .call_method(Some(PORTAL), path, Some(interface), method, &body)
        .await?;
    while let Some(answer) = answers.next().await {
        let answer = answer?;
        // Any program can send us such a signal, and the rule does not stop it: a file of its choice.
        if answer.header().sender() == said.header().sender() {
            return answer.body().deserialize();
        }
    }
    Ok((1, Default::default()))
}

/// 0 if it went well, and what was chosen.
#[cfg(target_os = "linux")]
type Answer = (
    u32,
    std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
);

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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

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
