// SPDX-License-Identifier: GPL-3.0-only
//! The dialog of the system for files or for one folder. Nobody waits for it: `then` hears what was
//! chosen, which is nothing if somebody closed the dialog.
use std::path::PathBuf;

/// An error: this desktop has no such dialog.
type Chosen = Result<Vec<PathBuf>, String>;

#[cfg(target_os = "linux")]
pub fn choose(folder: bool, then: impl FnOnce(Chosen) + Send + 'static) {
    std::thread::spawn(move || then(zbus::block_on(ask(folder)).map_err(|e| e.to_string())));
}

/// `org.freedesktop.portal.FileChooser`: every desktop answers it with a dialog of its own.
#[cfg(target_os = "linux")]
async fn ask(folder: bool) -> zbus::Result<Vec<PathBuf>> {
    use deskweave_ui::words as w;
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
    use zbus::{Connection, Proxy, export::ordered_stream::OrderedStreamExt};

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
    let request = Proxy::new(&bus, PORTAL, request, "org.freedesktop.portal.Request").await?;
    let mut answers = request.receive_signal("Response").await?;
    let portal = "/org/freedesktop/portal/desktop";
    let portal = Proxy::new(&bus, PORTAL, portal, "org.freedesktop.portal.FileChooser").await?;
    let title = if folder { w::RECEIVED } else { w::SEND };
    let options = HashMap::from([
        ("handle_token", Value::from("deskweave")),
        ("directory", Value::from(folder)),
        ("multiple", Value::from(!folder)),
    ]);
    let _: OwnedObjectPath = portal.call("OpenFile", &("", title, options)).await?;
    let Some(answer) = answers.next().await else {
        return Ok(Vec::new());
    };
    let body = answer.body();
    let (_, mut chosen): (u32, HashMap<String, OwnedValue>) = body.deserialize()?;
    let uris = chosen.remove("uris").map(Vec::<String>::try_from);
    let uris = uris.transpose()?.unwrap_or_default();
    Ok(uris.iter().filter_map(|uri| path(uri)).collect())
}

/// `file:///a%20b`. A portal gives only those.
#[cfg(target_os = "linux")]
fn path(uri: &str) -> Option<PathBuf> {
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
pub fn choose(folder: bool, then: impl FnOnce(Chosen) + Send + 'static) {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    let main = objc2::MainThreadMarker::new().expect("the window presses on the main thread");
    let panel = NSOpenPanel::openPanel(main);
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
