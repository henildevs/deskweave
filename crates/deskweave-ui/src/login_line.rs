// SPDX-License-Identifier: GPL-3.0-only
//! Hyprland, sway and niri start nothing at login by themselves: they need a line in their own settings. This says so,
//! gives the line, and never writes there.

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

/// What the last look has found.
#[derive(Default)]
pub struct Found {
    line: Option<LoginLine>,
    looked: Option<Instant>,
    copied: Option<Instant>,
    #[cfg(test)]
    says: bool,
}

impl Desk {
    /// `says`: whoever pressed is not in the settings, and hears of it.
    pub(super) fn start_at_login(&mut self, on: bool, says: bool) {
        let steps = vec![("settings", json!({ "startAtLogin": on }))];
        self.press(steps, move |desk, said| {
            desk.complain(said);
            desk.look_for_line(says);
        });
    }

    fn starts_at_login(&self) -> bool {
        self.all["settings"]["startAtLogin"] == Value::Bool(true)
    }

    /// Whether this desktop needs a line. The answer comes later.
    pub(super) fn look_for_line(&mut self, says: bool) {
        if !cfg!(target_os = "linux") || !self.starts_at_login() {
            return;
        }
        self.login.looked = Some(Instant::now());
        #[cfg(test)]
        if self.app.upgrade().is_none() {
            self.login.says = says;
            return self.looked.set(self.looked.get() + 1);
        }
        let Some(desktop) = desktop(&env) else { return };
        thread::spawn(move || {
            let line = needed(desktop);
            in_window(move |desk| desk.found_line(line, says));
        });
    }

    /// The line may have been pasted meanwhile.
    pub(super) fn look_for_line_again(&mut self) {
        let is_old = |at: Instant| at.elapsed() >= LOOK_AGAIN;
        if self.open == Open::Settings && self.login.looked.is_none_or(is_old) {
            self.look_for_line(false);
        }
    }

    fn found_line(&mut self, line: Option<LoginLine>, says: bool) {
        if says && line.is_some() {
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

/// `None`: it is sure that Weave starts, or nobody knows where the settings are.
fn needed(desktop: &'static str) -> Option<LoginLine> {
    if starts_the_entry() {
        return None;
    }
    let folder = |name| Some(PathBuf::from(env(name))).filter(|dir| dir.is_absolute());
    let home = folder("HOME")?;
    let config = folder("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let main = main_file(desktop, &home, &config, &env);
    if files(&main).iter().any(|file| has_line(&read(file), &main)) {
        return None;
    }
    // As the service names it, in login.rs.
    let entry = match config == home.join(".config") {
        true => "~/.config/autostart/deskweave.desktop".into(),
        false => config.join("autostart/deskweave.desktop"),
    };
    let program = daemon::beside().ok();
    let line = program.and_then(|program| line(desktop, &main, &entry, &program));
    let copied = false;
    Some(LoginLine {
        desktop,
        line,
        copied,
    })
}

/// Where systemd leads the session it starts what lies in the autostart folder: with uwsm, `niri-session`, and what
/// some people have added to sway.
fn starts_the_entry() -> bool {
    let mut ask = Command::new("systemctl");
    ask.args([
        "--user",
        "--quiet",
        "is-active",
        "xdg-desktop-autostart.target",
    ]);
    // In seconds. A bus that hangs must not keep it for long.
    ask.env("SYSTEMD_BUS_TIMEOUT", "5");
    ask.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ask.status().is_ok_and(|status| status.success())
}

/// The main file of its settings: the first one that is there, in the order of each desktop.
fn main_file(desktop: &str, home: &Path, config: &Path, env: &dyn Fn(&str) -> String) -> PathBuf {
    let (named, order) = match desktop {
        // From 0.55 on Hyprland takes the first one if both are there. From 0.57 on it reads only that and makes one.
        "Hyprland" => (
            env("HYPRLAND_CONFIG"),
            vec![
                config.join("hypr/hyprland.lua"),
                config.join("hypr/hyprland.conf"),
            ],
        ),
        "niri" => (
            env("NIRI_CONFIG"),
            vec![
                config.join("niri/config.kdl"),
                "/etc/niri/config.kdl".into(),
            ],
        ),
        _ => (
            String::new(),
            vec![
                home.join(".sway/config"),
                config.join("sway/config"),
                home.join(".i3/config"),
                config.join("i3/config"),
                "/etc/sway/config".into(),
            ],
        ),
    };
    if !named.is_empty() {
        return named.into();
    }
    let there = order.iter().find(|file| file.is_file());
    there.unwrap_or(&order[0]).clone()
}

/// The main file, and those in the same language in its folder and one level below.
/// Nobody looks which of them are included. If the line lies elsewhere, the app asks for it although it is there. If it
/// lies in a file here that is not included, the app says nothing.
fn files(main: &Path) -> Vec<PathBuf> {
    let (mut all, mut below) = (vec![main.to_owned()], Vec::new());
    add_files(main.parent().unwrap_or(main), main, &mut all, &mut below);
    for folder in below {
        add_files(&folder, main, &mut all, &mut Vec::new());
    }
    all
}

fn add_files(folder: &Path, main: &Path, all: &mut Vec<PathBuf>, folders: &mut Vec<PathBuf>) {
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
            folders.push(file);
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

/// Whether a line here starts the service, or `dex`, which starts what lies in the autostart folder. Of what is unclear
/// it says no.
fn has_line(text: &str, main: &Path) -> bool {
    let language = main.extension().and_then(|it| it.to_str());
    // What begins a comment, what begins and ends a longer one, and what starts a program.
    let (comment, opens, closes, starts): (_, _, _, &[&str]) = match language {
        Some("lua") => (
            "--",
            "--[",
            "]]",
            &["hl.exec_cmd(", "hl.on(\"hyprland.start\","],
        ),
        Some("kdl") => (
            "//",
            "/*",
            "*/",
            &["spawn-at-startup", "spawn-sh-at-startup"],
        ),
        Some("conf") => (
            "#",
            "\n",
            "\n",
            &["exec-once", "execr-once", "exec", "execr"],
        ),
        _ => ("#", "\n", "\n", &["exec", "exec_always"]),
    };
    let mut is_off = false;
    for line in text.lines() {
        let mut line = line.trim();
        if is_off || line.contains(opens) {
            is_off = !line.contains(closes);
            continue;
        }
        let ends = |rest: &str| rest.starts_with([' ', '\t', '=']) || language == Some("lua");
        if !starts
            .iter()
            .any(|it| line.strip_prefix(it).is_some_and(ends))
        {
            continue;
        }
        // What stands in quotes is no comment.
        let mut is_quoted = false;
        for (at, c) in line.char_indices() {
            is_quoted ^= c == '"';
            if !is_quoted && line[at..].starts_with(comment) {
                line = &line[..at];
                break;
            }
        }
        let (mut dex, mut all) = (false, false);
        for word in line.split(|c: char| !(c.is_alphanumeric() || "._-".contains(c))) {
            match word {
                "deskweaved" => return true,
                "dex" => dex = true,
                "-a" | "--autostart" => all = true,
                _ => {}
            }
        }
        if dex && all {
            return true;
        }
    }
    false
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
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "~/._+-".contains(c);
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
    use crate::{Act, view};
    use std::collections::HashMap;

    const LINES: [(&str, &str, &str); 4] = [
        (
            "Hyprland",
            "hyprland.lua",
            r#"hl.on("hyprland.start", function() hl.exec_cmd("test -e ~/.config/autostart/deskweave.desktop && /usr/bin/deskweaved") end)"#,
        ),
        (
            "Hyprland",
            "hyprland.conf",
            "exec-once = test -e ~/.config/autostart/deskweave.desktop && /usr/bin/deskweaved",
        ),
        (
            "sway",
            "config",
            "exec test -e ~/.config/autostart/deskweave.desktop && /usr/bin/deskweaved",
        ),
        (
            "niri",
            "config.kdl",
            r#"spawn-at-startup "sh" "-c" "test -e ~/.config/autostart/deskweave.desktop && /usr/bin/deskweaved""#,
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
        let entry = Path::new("~/.config/autostart/deskweave.desktop");
        for (desktop, main, expected) in LINES {
            let main = Path::new(main);
            let made = line(desktop, main, entry, Path::new("/usr/bin/deskweaved"));
            assert_eq!(made.as_deref(), Some(expected));
            assert!(has_line(&format!("a\n  {expected}\nb"), main), "{expected}");
            let made = line(desktop, main, entry, Path::new("/home/a b/deskweaved"));
            let made = made.expect("a space is no problem");
            assert!(made.contains("&& '/home/a b/deskweaved'") && has_line(&made, main));
            for bad in ["/it's/x", "/a\"b", "/a$b", "/a\\b", "/a#b", "/a`b", "/a\nb"] {
                assert_eq!(line(desktop, main, entry, Path::new(bad)), None, "{bad}");
                assert_eq!(line(desktop, main, Path::new(bad), entry), None, "{bad}");
            }
        }
    }

    #[test]
    fn what_counts_as_the_line() {
        let (lua, conf, sway, niri) = ("a.lua", "a.conf", "config", "a.kdl");
        for (file, text, counts) in [
            (conf, "exec-once=deskweaved", true),
            (conf, "exec = /opt/x/deskweaved &", true),
            (conf, "exec-once = dex -a", true),
            (conf, "exec-once = dex ~/x.desktop", false),
            (conf, "#exec-once = deskweaved", false),
            (conf, "exec-once = waybar # not deskweaved", false),
            (conf, "exec-shutdown = deskweaved", false),
            (conf, "bind = SUPER, D, exec, deskweaved", false),
            (conf, "exec-once = deskweave-ui", false),
            (conf, "exec-once = tail deskweaved.log", false),
            (sway, "exec_always deskweaved", true),
            (sway, "exec dex --autostart --environment sway", true),
            (sway, "  # exec deskweaved", false),
            (sway, "bindsym $mod+w exec deskweaved", false),
            (niri, "spawn-sh-at-startup \"deskweaved\"", true),
            (niri, "/-spawn-at-startup \"deskweaved\"", false),
            (niri, "// spawn-at-startup \"deskweaved\"", false),
            (niri, "/*\nspawn-at-startup \"deskweaved\"\n*/", false),
            (niri, "/* a */\nspawn-at-startup \"deskweaved\"", true),
            (niri, "spawn-at-startup \"a//b\" \"deskweaved\"", true),
            (
                lua,
                "hl.on(\"hyprland.start\", function ()\n  hl.exec_cmd(\"deskweaved\")\nend)",
                true,
            ),
            (lua, "hl.exec_cmd(\"uwsm app -- deskweaved\")", true),
            (lua, "-- hl.exec_cmd(\"deskweaved\")", false),
            (lua, "hl.exec_cmd(\"waybar\") -- deskweaved", false),
            (lua, "--[[\nhl.exec_cmd(\"deskweaved\")\n]]", false),
            (
                lua,
                "hl.on(\"hyprland.shutdown\", function() hl.exec_cmd(\"deskweaved\") end)",
                false,
            ),
            (
                lua,
                "hl.bind(\"X\", hl.dsp.exec_cmd(\"deskweaved\"))",
                false,
            ),
        ] {
            assert_eq!(has_line(text, Path::new(file)), counts, "{file}: {text}");
        }
    }

    #[test]
    fn the_settings_that_each_desktop_reads() {
        let folder = Folder::new("main");
        let (home, config) = (folder.0.join("home"), folder.0.join("config"));
        let find = |desktop, all| main_file(desktop, &home, &config, &from(all));
        // The newest Hyprland makes this one.
        assert_eq!(find("Hyprland", &[]), config.join("hypr/hyprland.lua"));
        let old = folder.put("config/hypr/hyprland.conf", "");
        assert_eq!(find("Hyprland", &[]), old);
        let new = folder.put("config/hypr/hyprland.lua", "");
        assert_eq!(find("Hyprland", &[]), new);
        assert_eq!(
            find("Hyprland", &[("HYPRLAND_CONFIG", "/x.conf")]),
            Path::new("/x.conf")
        );
        let niri = folder.put("config/niri/config.kdl", "");
        assert_eq!(find("niri", &[]), niri);
        assert_eq!(
            find("niri", &[("NIRI_CONFIG", "/x.kdl")]),
            Path::new("/x.kdl")
        );
        let sway = folder.put("config/sway/config", "");
        assert_eq!(find("sway", &[]), sway);
        let first = folder.put("home/.sway/config", "");
        assert_eq!(find("sway", &[]), first);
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
        assert!(has_line(&read(&link), Path::new("config")));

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
        desk.found_line(line_of("niri"), false);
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
        desk.found_line(None, false);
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
                desk.found_line(line_of("sway").filter(|_| needs), true);
            }
            let is_said = desk.bar.is_some_and(|bar| bar.text == w::ONE_MORE_STEP);
            assert_eq!(is_said, says);
        }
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
        assert_eq!(looks(&mut desk), 0, "just looked");
        desk.login.looked = Instant::now().checked_sub(LOOK_AGAIN);
        assert_eq!((looks(&mut desk), looks(&mut desk)), (1, 0));
        desk.login.looked = None;
        desk.all["settings"]["startAtLogin"] = json!(false);
        assert_eq!(looks(&mut desk), 0, "it is off");
    }
}
