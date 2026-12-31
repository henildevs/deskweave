// SPDX-License-Identifier: GPL-3.0-only
//! Hyprland, sway and niri start nothing at login by themselves: they need a line in their own settings. This says so,
//! gives the line, and never writes there. If it cannot tell whether the line is there, it asks for it: better once too
//! often than a Weave that does not start.

use super::{Desk, Open, Value, daemon, in_window, json, later, w};
use deskweave_ui::state::LoginLine;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, io::Read, thread};

/// It asks another program and reads files, so not each time the app comes to the front.
const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// How long the button says "Copied".
const COPIED: Duration = Duration::from_secs(2);
/// How long `systemctl` may take. Its own limit is 90 s.
const ANSWERS: Duration = Duration::from_secs(5);
/// Where the service puts the entry (login.rs), in the folder of the settings.
const ENTRY: &str = "autostart/deskweave.desktop";

/// What the last look has found.
#[derive(Default)]
pub struct Found {
    line: Option<LoginLine>,
    looked: Option<Instant>,
    copied: Option<Instant>,
    is_looking: bool,
    /// Whoever pressed is not in the settings, and shall hear of it.
    says: bool,
}

impl Desk {
    /// `says`: whoever pressed is not in the settings, and hears of it.
    pub(super) fn start_at_login(&mut self, on: bool, says: bool) {
        let steps = vec![("settings", json!({ "startAtLogin": on }))];
        self.press(steps, move |desk, said| {
            desk.complain(said);
            desk.login.says = says && desk.starts_at_login();
            desk.look_for_line();
        });
    }

    fn starts_at_login(&self) -> bool {
        self.all["settings"]["startAtLogin"] == Value::Bool(true)
    }

    /// Whether this desktop needs a line. The answer comes later, and one look at a time is enough.
    pub(super) fn look_for_line(&mut self) {
        if !cfg!(target_os = "linux") || self.login.is_looking || !self.starts_at_login() {
            return;
        }
        self.login.looked = Some(Instant::now());
        self.login.is_looking = true;
        #[cfg(test)]
        if self.app.upgrade().is_none() {
            return self.looked.set(self.looked.get() + 1);
        }
        thread::spawn(|| {
            let is_started = || starts_the_entry(Command::new("systemctl"), ANSWERS);
            let line = needed(&env, &is_started);
            in_window(|desk| desk.found_line(line));
        });
    }

    /// The line may have been pasted meanwhile.
    pub(super) fn look_for_line_again(&mut self) {
        let is_old = |at: Instant| at.elapsed() >= LOOK_AGAIN;
        if self.open == Open::Settings && self.login.looked.is_none_or(is_old) {
            self.look_for_line();
        }
    }

    fn found_line(&mut self, line: Option<LoginLine>) {
        self.login.is_looking = false;
        if std::mem::take(&mut self.login.says) && line.is_some() {
            self.say(w::ONE_MORE_STEP.into());
        }
        self.login.line = line;
    }

    pub(super) fn login_line(&self) -> Option<LoginLine> {
        let line = self.login.line.clone().filter(|_| self.starts_at_login())?;
        let copied = self.login.copied.is_some();
        Some(LoginLine { copied, ..line })
    }

    pub(super) fn copy_line(&mut self) {
        let line = self.login.line.as_ref().and_then(|it| it.line.as_ref());
        let Some(line) = line else { return };
        if let Some(app) = self.app.upgrade() {
            app.invoke_copy(line.into());
        }
        // Whoever comes back from the settings has pasted it.
        self.login.looked = None;
        let now = Instant::now();
        self.login.copied = Some(now);
        later(COPIED, move |desk| {
            desk.login.copied.take_if(|copied| *copied == now);
        });
    }
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// The desktop that runs, if it is one of these. sway does not set the first one itself, and niri not always.
fn desktop(env: &dyn Fn(&str) -> String) -> Option<&'static str> {
    let all = [
        ("Hyprland", "HYPRLAND_INSTANCE_SIGNATURE"),
        ("sway", "SWAYSOCK"),
        ("niri", "NIRI_SOCKET"),
    ];
    let said = env("XDG_CURRENT_DESKTOP");
    let is_it = |(name, socket): &(&str, &str)| match said.as_str() {
        "" => !env(socket).is_empty(),
        said => said.split(':').any(|part| part.eq_ignore_ascii_case(name)),
    };
    all.into_iter().find(is_it).map(|(name, _)| name)
}

/// `None`: another desktop, or Weave starts, or nobody knows.
fn needed(env: &dyn Fn(&str) -> String, is_started: &dyn Fn() -> bool) -> Option<LoginLine> {
    let desktop = desktop(env)?;
    if is_started() {
        return None;
    }
    let folder = |name| Some(PathBuf::from(env(name))).filter(|dir| dir.is_absolute());
    let home = folder("HOME")?;
    let config = folder("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    // The service has written there where it lies. This app may be of another copy.
    let entry = config.join(ENTRY);
    let text = read(&entry);
    let program = text.lines().find_map(|line| line.strip_prefix("Exec="))?;
    let program = program.trim_matches('"');
    let main = match env("HYPRLAND_CONFIG") {
        named if desktop == "Hyprland" && !named.is_empty() => named.into(),
        _ => main_file(desktop, &home, &config),
    };
    let is_there = |file: &PathBuf| has_line(&read(file), program);
    if files(&main).iter().any(is_there) {
        return None;
    }
    Some(LoginLine {
        desktop,
        line: line(desktop, &main, &entry, Path::new(program)),
        copied: false,
    })
}

/// Where systemd leads the session it starts what lies in the autostart folder: with uwsm, `niri-session`, and what
/// some people have added to sway. Without systemd it does not. If it says nothing in time, nobody knows: then the app
/// says nothing either.
fn starts_the_entry(mut systemctl: Command, limit: Duration) -> bool {
    systemctl.args(["--user", "is-active", "xdg-desktop-autostart.target"]);
    systemctl.stdin(Stdio::null());
    systemctl.stdout(Stdio::null()).stderr(Stdio::null());
    systemctl.spawn().is_ok_and(|mut child| {
        let end = daemon::end_of(&mut child, limit);
        end.is_none_or(|end| end.success())
    })
}

/// The main file of its settings: the first one that is there, in the order of each desktop.
fn main_file(desktop: &str, home: &Path, config: &Path) -> PathBuf {
    let names: &[&str] = match desktop {
        // From 0.55 on Hyprland takes the first one if both are there. From 0.57 on it reads only that and makes one.
        "Hyprland" => &["hypr/hyprland.lua", "hypr/hyprland.conf"],
        "niri" => &["niri/config.kdl", "/etc/niri/config.kdl"],
        _ => &[
            ".sway/config",
            "sway/config",
            ".i3/config",
            "i3/config",
            "/etc/sway/config",
        ],
    };
    // A name that begins with "/" stays as it is.
    let at = |name: &&str| match name.starts_with('.') {
        true => home.join(name),
        false => config.join(name),
    };
    let there = names.iter().map(at).find(|file| file.is_file());
    there.unwrap_or_else(|| at(&names[0]))
}

/// The main file, and those in the same language in its folder and one level below.
/// Nobody looks which of them are included. If the line lies elsewhere, the app asks for it although it is there. If it
/// lies in a file here that is not included, the app says nothing.
fn files(main: &Path) -> Vec<PathBuf> {
    let mut all = vec![main.to_owned()];
    add_files(main.parent().unwrap_or(main), main, true, &mut all);
    all
}

fn add_files(folder: &Path, main: &Path, goes_down: bool, all: &mut Vec<PathBuf>) {
    let Ok(list) = fs::read_dir(folder) else {
        return;
    };
    for entry in list.take(10_000).flatten() {
        let file = entry.path();
        let is_same = match (main.extension(), file.extension()) {
            // sway: "config", and mostly "config.d/name.conf". Editors keep the text of before in "config~".
            (None, None) => !file.to_string_lossy().ends_with('~'),
            (None, Some(end)) => end == "conf",
            (own, end) => own == end,
        };
        if file.is_dir() {
            if goes_down {
                add_files(&file, main, false, all);
            }
        } else if is_same && file != main && all.len() < 100 {
            all.push(file);
        }
    }
}

/// No settings are longer than that.
fn read(file: &Path) -> String {
    let mut text = Vec::new();
    // Links count as what they lead to. Something else, such as a pipe, could hang.
    if file.is_file()
        && let Ok(file) = fs::File::open(file)
    {
        let _ = file.take(1 << 20).read_to_end(&mut text);
    }
    String::from_utf8_lossy(&text).into_owned()
}

/// Whether a line here starts `program`, or `dex`, which starts what lies in the autostart folder.
/// It does not read these languages: it knows only how such a line begins, in all of them, and what ends it.
fn has_line(text: &str, program: &str) -> bool {
    let starts = [
        "exec-once",
        "execr",
        "exec_always",
        "exec ",
        "exec\t",
        "exec=",
        "spawn-at-startup",
        "spawn-sh-at-startup",
        "hl.exec_cmd(",
        "hl.on(\"hyprland.start\"",
    ];
    let mut is_off = false;
    text.lines().any(|line| {
        let mut line = line.trim();
        // A comment of several lines.
        is_off |= line.starts_with("/*") || line.starts_with("--[[");
        if is_off {
            is_off = !(line.contains("*/") || line.contains("]]"));
            return false;
        }
        for comment in [" #", " //", " -- "] {
            line = line.split(comment).next().unwrap_or(line);
        }
        // Alone, and not the end of another path.
        let ends = |c: char| c.is_whitespace() || "\"'=();&".contains(c);
        let names = |word: &str| {
            line.match_indices(word).any(|(at, _)| {
                let after = &line[at + word.len()..];
                line[..at].ends_with(ends) && (after.is_empty() || after.starts_with(ends))
            })
        };
        starts.iter().any(|it| line.starts_with(it))
            && (names(program)
                || names("deskweaved")
                || names("dex") && (names("-a") || names("--autostart")))
    })
}

/// It starts Weave only while the entry is there. So the switch still turns it off, and nobody has to take the line away.
fn line(desktop: &str, main: &Path, entry: &Path, program: &Path) -> Option<String> {
    let start = format!("test -e {} && {}", word(entry)?, word(program)?);
    Some(match desktop {
        "Hyprland" if main.extension().is_some_and(|it| it == "lua") => {
            format!(r#"hl.on("hyprland.start", function() hl.exec_cmd("{start}") end)"#)
        }
        "Hyprland" => format!("exec-once = {start}"),
        // `spawn-sh-at-startup` is there only from 25.08 on.
        "niri" => format!(r#"spawn-at-startup "sh" "-c" "{start}""#),
        _ => format!("exec {start}"),
    })
}

/// As a shell and all of these settings read it. `None`: one of them would read it as something else.
fn word(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "/._+-".contains(c);
    let is_bad = |c: char| c.is_control() || "'\"\\$%`#{}".contains(c);
    match () {
        () if path.chars().all(is_plain) => Some(path.into()),
        () if path.contains(is_bad) => None,
        () => Some(format!("'{path}'")),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::tests::*;
    use crate::{Act, App, DESK, view, with};
    use slint::ComponentHandle;
    use std::collections::HashMap;

    const LINES: [(&str, &str, &str); 4] = [
        (
            "Hyprland",
            "hyprland.lua",
            r#"hl.on("hyprland.start", function() hl.exec_cmd("test -e /home/me/.config/autostart/deskweave.desktop && /usr/bin/deskweaved") end)"#,
        ),
        (
            "Hyprland",
            "hyprland.conf",
            "exec-once = test -e /home/me/.config/autostart/deskweave.desktop && /usr/bin/deskweaved",
        ),
        (
            "sway",
            "config",
            "exec test -e /home/me/.config/autostart/deskweave.desktop && /usr/bin/deskweaved",
        ),
        (
            "niri",
            "config.kdl",
            r#"spawn-at-startup "sh" "-c" "test -e /home/me/.config/autostart/deskweave.desktop && /usr/bin/deskweaved""#,
        ),
    ];

    fn from<'a>(all: &'a [(&str, &str)]) -> impl Fn(&str) -> String + 'a {
        let all: HashMap<_, _> = all.iter().copied().collect();
        move |name| all.get(name).copied().unwrap_or_default().into()
    }

    /// A folder of its own, gone at the end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("deskweave-line-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            fs::create_dir(&folder).expect("a new folder");
            Self(folder)
        }
        fn put(&self, name: &str, text: &str) -> PathBuf {
            let file = self.0.join(name);
            fs::create_dir_all(file.parent().expect("a folder")).expect("mkdir");
            fs::write(&file, text).expect("write");
            file
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn which_desktop_runs() {
        for (all, is) in [
            (&[][..], None),
            (&[("XDG_CURRENT_DESKTOP", "Hyprland")], Some("Hyprland")),
            (&[("XDG_CURRENT_DESKTOP", "sway:wlroots")], Some("sway")),
            (&[("SWAYSOCK", "/run/x")], Some("sway")),
            (&[("NIRI_SOCKET", "/run/x")], Some("niri")),
            (&[("HYPRLAND_INSTANCE_SIGNATURE", "x")], Some("Hyprland")),
            (&[("XDG_CURRENT_DESKTOP", "own:hyprland")], Some("Hyprland")),
            // It may have been started from sway.
            (
                &[("SWAYSOCK", "x"), ("HYPRLAND_INSTANCE_SIGNATURE", "x")],
                Some("Hyprland"),
            ),
            (&[("XDG_CURRENT_DESKTOP", "KDE")], None),
            // Left over from the session before.
            (
                &[("XDG_CURRENT_DESKTOP", "GNOME"), ("SWAYSOCK", "/run/x")],
                None,
            ),
        ] {
            assert_eq!(desktop(&from(all)), is, "{all:?}");
        }
    }

    #[test]
    fn each_desktop_gets_its_own_line_and_finds_it_again() {
        let entry = Path::new("/home/me/.config").join(ENTRY);
        for (desktop, main, expected) in LINES {
            let main = Path::new(main);
            let line = |entry: &Path, program: &str| line(desktop, main, entry, program.as_ref());
            let there = "/usr/bin/deskweaved";
            assert_eq!(line(&entry, there).as_deref(), Some(expected));
            assert!(has_line(&format!("a\n  {expected}\nb"), there));
            // Weave was moved: this line starts nothing any more.
            assert!(!has_line(expected, "/opt/usr/bin/deskweaved"));
            assert!(!has_line(expected, "/bin/deskweaved"));
            for odd in ["/home/a b/deskweaved", "/a;b/deskweaved", "/a&b/deskweaved"] {
                let made = line(&entry, odd).expect("quotes are enough");
                assert!(made.contains(&format!("&& '{odd}'")) && has_line(&made, odd));
            }
            for bad in [
                "/it's", "/\"b", "/$b", "/\\b", "/#b", "/`b", "/\nb", "/%b", "/{b", "/b}",
            ] {
                assert_eq!(line(&entry, bad), None, "{bad}");
                assert_eq!(line(Path::new(bad), there), None, "{bad}");
            }
        }
    }

    #[test]
    fn what_counts_as_the_line() {
        for text in [
            "exec-once=deskweaved",
            "exec = /opt/x/deskweaved &",
            "execr-once = deskweaved",
            "exec\tdeskweaved",
            "exec-once = dex -a",
            "exec_always deskweaved",
            "exec dex --autostart --environment sway",
            "exec --no-startup-id deskweaved",
            "spawn-sh-at-startup \"deskweaved\"",
            "/* a */\nspawn-at-startup \"deskweaved\"",
            "spawn-at-startup \"a\" \"~/pictures/*\"\nspawn-at-startup \"deskweaved\"",
            "hl.on(\"hyprland.start\", function ()\n  hl.exec_cmd(\"deskweaved\")\nend)",
            "--[ a ]--\nhl.exec_cmd(\"deskweaved\") --[[ mine ]]",
        ] {
            assert!(has_line(text, "/opt/x/deskweaved"), "{text}");
        }
        for text in [
            "exec-once = /old/deskweaved",
            "exec-once = ~/opt/x/deskweaved",
            "exec-once = dex ~/x.desktop",
            "#exec-once = deskweaved",
            "exec-once = waybar # not deskweaved",
            "exec-shutdown = deskweaved",
            "bind = SUPER, D, exec, deskweaved",
            "exec-once = deskweave-ui",
            "exec-once = tail deskweaved.log",
            "  # exec deskweaved",
            "bindsym $mod+w exec deskweaved",
            "/-spawn-at-startup \"deskweaved\"",
            "// spawn-at-startup \"deskweaved\"",
            "spawn-at-startup \"a\" // deskweaved",
            "/*\nspawn-at-startup \"deskweaved\"\n*/",
            "-- hl.exec_cmd(\"deskweaved\")",
            "hl.exec_cmd(\"waybar\") -- deskweaved",
            "--[[\nhl.exec_cmd(\"deskweaved\")\n]]",
            "hl.on(\"hyprland.shutdown\", function() hl.exec_cmd(\"deskweaved\") end)",
            "hl.bind(\"X\", hl.dsp.exec_cmd(\"deskweaved\"))",
        ] {
            assert!(!has_line(text, "/opt/x/deskweaved"), "{text}");
        }
    }

    /// From the desktop, its settings and systemd to what the app says.
    #[test]
    fn when_a_line_is_needed() {
        let folder = Folder::new("needed");
        let [home, own] = ["home", "own"].map(|name| folder.0.join(name));
        let [home, own] = [&home, &own].map(|it| it.to_str().expect("a plain name"));
        let written = "[Desktop Entry]\nName=Weave\nExec=\"/opt/a b/deskweaved\"\n";
        folder.put(&format!("home/.config/{ENTRY}"), written);
        folder.put(&format!("own/{ENTRY}"), written);
        let look = |all: &[(&str, &str)], is_started: bool| {
            needed(&from(all), &|| is_started).map(|it| (it.desktop, it.line))
        };
        let sway = [("SWAYSOCK", "x"), ("HOME", home)];
        let asks = |config: &str| {
            let line = format!("exec test -e {config}/{ENTRY} && '/opt/a b/deskweaved'");
            Some(("sway", Some(line)))
        };
        let expected = asks(&format!("{home}/.config"));
        assert_eq!(look(&sway, false), expected);
        assert_eq!(look(&sway, true), None, "systemd starts it");
        assert_eq!(look(&[("HOME", home)], false), None, "another desktop");
        assert_eq!(look(&[("SWAYSOCK", "x")], false), None, "no folder");
        let config = [sway[0], sway[1], ("XDG_CONFIG_HOME", own)];
        assert_eq!(look(&config, false), asks(own));

        let text = expected.and_then(|it| it.1).expect("a line");
        folder.put("home/.config/sway/config", "include config.d/*");
        folder.put("home/.config/sway/config.d/a.conf", &text);
        assert_eq!(look(&sway, false), None, "it is there");
        assert_eq!(look(&config, false), asks(own), "but not here");

        let named = folder.put("named.conf", "");
        let named = ("HYPRLAND_CONFIG", named.to_str().expect("a plain name"));
        let hyprland = ("XDG_CURRENT_DESKTOP", "Hyprland");
        let made = look(&[hyprland, sway[1], named], false).and_then(|it| it.1);
        assert!(made.is_some_and(|line| line.starts_with("exec-once = ")));
        assert_eq!(look(&[sway[0], sway[1], named], false), None, "of another");

        fs::remove_dir_all(own).expect("gone");
        assert_eq!(look(&config, false), None, "no entry");

        let service = include_str!("../../deskweave/src/login.rs");
        assert!(service.contains(&format!("config.join(\"{ENTRY}\")")));
        assert!(service.contains(r#"\nExec=\"{program}\"\n"#));
    }

    #[test]
    fn systemd_is_asked_and_not_waited_for_long() {
        let ask = |script: &str, limit| {
            let mut stand_in = Command::new("sh");
            stand_in.args(["-c", script, "systemctl"]);
            starts_the_entry(stand_in, limit)
        };
        let right = r#"[ "$*" = "--user is-active xdg-desktop-autostart.target" ]"#;
        assert!(ask(right, ANSWERS));
        assert!(!ask("exit 3", ANSWERS));
        assert!(!starts_the_entry(Command::new("/nowhere"), ANSWERS));
        let start = Instant::now();
        assert!(ask("exec sleep 60", Duration::from_millis(100)), "unknown");
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn the_settings_that_each_desktop_reads() {
        let folder = Folder::new("main");
        let (home, config) = (folder.0.join("home"), folder.0.join("config"));
        let find = |desktop| main_file(desktop, &home, &config);
        // The newest Hyprland makes this one.
        assert_eq!(find("Hyprland"), config.join("hypr/hyprland.lua"));
        let old = folder.put("config/hypr/hyprland.conf", "");
        assert_eq!(find("Hyprland"), old);
        let new = folder.put("config/hypr/hyprland.lua", "");
        assert_eq!(find("Hyprland"), new);
        let niri = folder.put("config/niri/config.kdl", "");
        assert_eq!(find("niri"), niri);
        // The first one last.
        for name in [
            "config/i3/config",
            "home/.i3/config",
            "config/sway/config",
            "home/.sway/config",
        ] {
            let file = folder.put(name, "");
            assert_eq!(find("sway"), file);
        }
    }

    #[test]
    fn only_the_settings_of_that_language_are_read() {
        let folder = Folder::new("files");
        let main = folder.put("sway/config", "");
        let below = folder.put("sway/config.d/50-own.conf", "");
        for other in [
            "sway/config~",
            "sway/config.bak",
            "sway/a/b/config",
            "other/config",
        ] {
            folder.put(other, "");
        }
        let away = folder.put("dotfiles/own", "exec deskweaved");
        let link = folder.0.join("sway/own");
        std::os::unix::fs::symlink(&away, &link).expect("a link");
        let status = Command::new("mkfifo")
            .arg(folder.0.join("sway/pipe"))
            .status();
        assert!(status.expect("mkfifo").success());
        let mut all = files(&main);
        assert_eq!(all[0], main);
        all.sort();
        all.dedup();
        let pipe = folder.0.join("sway/pipe");
        assert_eq!(all, [main, below, link.clone(), pipe.clone()]);
        let (tell, heard) = std::sync::mpsc::channel();
        thread::spawn(move || tell.send(read(&pipe)));
        let text = heard.recv_timeout(Duration::from_secs(10));
        assert_eq!(text.as_deref(), Ok(""), "it waits for somebody who writes");
        assert!(has_line(&read(&link), "/x/deskweaved"));
        fs::write(&away, b"# \xff\nexec deskweaved").expect("write");
        assert!(has_line(&read(&link), "/x/deskweaved"));

        let lua = folder.put("hypr/hyprland.lua", "");
        folder.put("hypr/hyprland.conf", "exec-once = deskweaved");
        assert!(files(&lua).iter().all(|file| *file == lua));
        for n in 0..150 {
            folder.put(&format!("hypr/more/{n}.lua"), "");
        }
        assert_eq!(files(&lua).len(), 100);
        let long = folder.put("hypr/long.lua", &"-".repeat(3 << 20));
        assert_eq!(read(&long).len(), 1 << 20);
        assert_eq!(read(Path::new("/nowhere")), "");
    }

    fn line_of(name: &'static str) -> Option<LoginLine> {
        let line = Some("exec x".into());
        Some(LoginLine {
            desktop: name,
            line,
            copied: false,
        })
    }

    /// The row below the switch: its words and its button.
    fn row(desk: &Desk) -> Option<(String, String)> {
        let lines = view(&desk.known(), &Open::Settings).right.lines;
        let at = lines.iter().position(|line| line.name == w::BY_ITSELF);
        let next = &lines[at.expect("the switch") + 1];
        let is_it = next.name.contains("needs one line");
        is_it.then(|| (next.name.to_string(), next.press.text.to_string()))
    }

    #[test]
    fn the_row_stands_there_only_while_the_switch_is_on() {
        let mut desk = beside();
        desk.open = Open::Settings;
        desk.all["settings"] = json!({ "startAtLogin": true, "icon": true });
        assert_eq!(row(&desk), None);
        desk.found_line(line_of("niri"));
        assert!(desk.bar.is_none(), "whoever is in the settings sees it");
        let words = "niri needs one line in its own settings.".to_owned();
        assert_eq!(row(&desk), Some((words.clone(), "Copy the line".into())));
        desk.act(Act::CopyLine, "");
        assert_eq!(row(&desk), Some((words.clone(), "Copied".into())));
        desk.login.copied = None;
        desk.all["settings"]["startAtLogin"] = json!(false);
        assert_eq!(row(&desk), None);
        desk.all["settings"]["startAtLogin"] = json!(true);
        // Its path cannot be written there.
        desk.login.line.as_mut().expect("a line").line = None;
        desk.act(Act::CopyLine, "");
        assert_eq!(row(&desk), Some((words, String::new())));
        assert!(desk.login.copied.is_none());
        desk.found_line(None);
        assert_eq!(row(&desk), None);
    }

    #[test]
    fn your_desk_says_it_after_a_yes_that_was_saved() {
        for (saved, needs, says) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut desk = beside();
            desk.open = Open::Map;
            desk.all["settings"] = json!({ "startAtLogin": false });
            desk.act(Act::Login, "yes");
            assert_eq!(desk.looked.get(), 0, "it is not saved yet");
            let answer = desk.waits.remove(0);
            desk.all["settings"]["startAtLogin"] = json!(saved);
            desk.answered(vec![Ok(json!({}))], None, answer);
            assert_eq!(
                (desk.looked.get(), desk.login.says),
                (u32::from(saved), saved)
            );
            if saved {
                desk.found_line(line_of("sway").filter(|_| needs));
            }
            let is_said = desk.bar.is_some_and(|bar| bar.text == w::ONE_MORE_STEP);
            assert_eq!(is_said, says);
            assert!(!desk.login.says);
        }
    }

    /// From the switch to the row, and back.
    #[test]
    fn the_switch_looks_and_the_row_comes() {
        let mut desk = beside();
        desk.open = Open::Settings;
        desk.all["settings"] = json!({ "startAtLogin": false, "icon": true });
        desk.act(Act::AtLogin, "");
        assert_eq!(desk.tried, [("settings", json!({ "startAtLogin": true }))]);
        desk.all["settings"]["startAtLogin"] = json!(true);
        answer(&mut desk, Ok(json!({})));
        assert_eq!(desk.looked.take(), 1);
        desk.look_for_line();
        assert_eq!(desk.looked.take(), 0, "one look at a time");
        desk.found_line(line_of("niri"));
        assert!(row(&desk).is_some());
        assert!(desk.bar.is_none(), "whoever is in the settings sees it");
        // Whoever has copied it goes and pastes it, and comes back at once.
        desk.look_for_line_again();
        assert_eq!(desk.looked.take(), 0);
        desk.act(Act::CopyLine, "");
        desk.look_for_line_again();
        assert_eq!(desk.looked.take(), 1);
    }

    #[test]
    fn the_button_copies_the_line_and_says_so_for_a_moment() {
        let mut desk = beside();
        desk.open = Open::Settings;
        desk.all["settings"] = json!({ "startAtLogin": true, "icon": true });
        desk.found_line(line_of("niri"));
        on_the_clock(desk);
        let app = App::new().expect("a window");
        DESK.with_borrow_mut(|desk| desk.as_mut().expect("a desk").app = app.as_weak());
        let says = || ask(|desk| row(desk).expect("the row").1);
        let wait = |ms| i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
        with(|desk| desk.act(Act::CopyLine, ""));
        let there = i_slint_core::with_global_context(
            || panic!("the test has a platform"),
            |it| {
                it.platform()
                    .clipboard_text(i_slint_core::platform::Clipboard::DefaultClipboard)
            },
        );
        assert_eq!(there.ok().flatten().as_deref(), Some("exec x"));
        wait(1500);
        assert_eq!(says(), w::LINE_COPIED);
        // The first press does not end what the second one says.
        with(|desk| desk.act(Act::CopyLine, ""));
        wait(1500);
        assert_eq!(says(), w::LINE_COPIED);
        wait(1000);
        assert_eq!(says(), w::COPY_THE_LINE);
    }

    #[test]
    fn it_looks_only_when_somebody_may_see_it() {
        let mut desk = beside();
        desk.all["settings"] = json!({ "startAtLogin": true });
        let looks = |desk: &mut Desk| {
            desk.look_for_line_again();
            desk.looked.take()
        };
        assert_eq!(looks(&mut desk), 0, "another page");
        desk.open = Open::Settings;
        desk.entered(&Open::Map);
        assert_eq!(desk.looked.take(), 1);
        desk.found_line(None);
        assert_eq!(looks(&mut desk), 0, "just looked");
        desk.login.looked = Instant::now().checked_sub(LOOK_AGAIN);
        assert_eq!((looks(&mut desk), looks(&mut desk)), (1, 0));
        desk.found_line(None);
        desk.login.looked = None;
        desk.all["settings"]["startAtLogin"] = json!(false);
        assert_eq!(looks(&mut desk), 0, "it is off");
    }
}
