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
    let show = async |path: &PathBuf| {
        let file = zbus::zvariant::Fd::from(std::os::fd::OwnedFd::from(std::fs::File::open(path)?));
        let answer = portal("OpenURI", method, file, Default::default()).await?;
        // 1: the user closed something.
        match answer.0 {
            0 | 1 => Ok(()),
            _ => Err(zbus::Error::Failure(String::new())),
        }
    };
    std::thread::spawn(move || {
        if zbus::block_on(show(&path)).is_err() {
            then(path.exists());
        }
    });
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
    if !path.exists() {
        return then(false);
    }
    let name = NSString::from_str(&path.to_string_lossy());
    let space = objc2_app_kit::NSWorkspace::sharedWorkspace();
    if inside {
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
}
