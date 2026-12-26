// SPDX-License-Identifier: GPL-3.0-only

//! What the daemon says goes to stderr, or to a file on Windows.

use std::io::{self, Write};
use std::sync::{Mutex, PoisonError};

use log::{LevelFilter, Log, Metadata, Record};

use crate::packet::is_harmful;

struct Logger {
    /// The beginning of a module's path, and how much of it is told. The longest that fits counts.
    rules: Vec<(String, LevelFilter)>,
    out: Mutex<Box<dyn Write + Send>>,
}

/// `words`: such as `info`, or `info,deskweave::link=debug`. A module without a level tells all, and nothing at all means
/// errors.
fn rules(words: &str) -> Vec<(String, LevelFilter)> {
    let mut rules = Vec::new();
    for word in words.split(',').map(str::trim).filter(|w| !w.is_empty()) {
        let (module, level) = match (word.split_once('='), word.parse()) {
            (Some((module, "")), _) => (module.trim(), Some(LevelFilter::Trace)),
            (Some((module, level)), _) => (module.trim(), level.trim().parse().ok()),
            (None, Ok(level)) => ("", Some(level)),
            (None, Err(_)) => (word, (!word.contains('/')).then_some(LevelFilter::Trace)),
        };
        match level {
            Some(level) => rules.push((module.to_owned(), level)),
            // `eprintln` would end the program if nobody can hear it.
            None => {
                let _ = writeln!(io::stderr(), "DESKWEAVE_LOG: '{word}' is not known");
            }
        }
    }
    if rules.is_empty() {
        rules.push((String::new(), LevelFilter::Error));
    }
    rules
}

/// Other devices write some of the text. It must not make lines, control the terminal, or fill the disk.
fn line(record: &Record<'_>) -> String {
    let mut line = format!("[{:<5} {}] ", record.level(), record.target());
    for c in record.args().to_string().chars().take(2000) {
        match is_harmful(c) {
            true => line.extend(c.escape_default()),
            false => line.push(c),
        }
    }
    line + "\n"
}

impl Log for Logger {
    fn enabled(&self, about: &Metadata<'_>) -> bool {
        let fits = |rule: &&(String, LevelFilter)| about.target().starts_with(&rule.0);
        let rule = self.rules.iter().filter(fits).max_by_key(|r| r.0.len());
        rule.is_some_and(|rule| about.level() <= rule.1)
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            let line = line(record);
            let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
            // All at once: the file on Windows begins anew between two lines.
            let _ = out.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

fn output() -> Box<dyn Write + Send> {
    #[cfg(windows)]
    if let Some(log) = crate::windows_log::open() {
        std::panic::set_hook(Box::new(|why| log::error!("{why}")));
        return Box::new(log);
    }
    Box::new(io::stderr())
}

/// Only once, before anything else.
pub fn start() {
    let words = std::env::var("DESKWEAVE_LOG").unwrap_or_else(|_| "info".to_owned());
    let rules = rules(&words);
    let most = rules.iter().map(|rule| rule.1).max();
    let out = Mutex::new(output());
    // It stays until the end.
    let logger = Box::leak(Box::new(Logger { rules, out }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(most.unwrap_or(LevelFilter::Off));
    }
}

#[cfg(test)]
mod tests {
    use log::Level::{self, Debug, Error, Info, Trace, Warn};

    use super::*;

    fn tells(words: &str, module: &str, level: Level) -> bool {
        let rules = rules(words);
        let out: Mutex<Box<dyn Write + Send>> = Mutex::new(Box::new(io::sink()));
        let about = Metadata::builder().target(module).level(level).build();
        Logger { rules, out }.enabled(&about)
    }

    #[test]
    fn the_words_say_what_is_told() {
        const LINK: &str = "deskweave::link";
        for (words, module, most) in [
            ("info", LINK, Some(Info)),
            ("INFO", LINK, Some(Info)),
            ("deskweave=debug", LINK, Some(Debug)),
            ("deskweave=debug", "rustls::conn", None),
            ("deskweave::link", LINK, Some(Trace)),
            ("deskweave::link=", LINK, Some(Trace)),
            // The longest one counts, wherever it stands, and of two for the same module the last.
            ("deskweave::link=trace,warn", LINK, Some(Trace)),
            ("deskweave::link=trace,warn", "deskweave::app", Some(Warn)),
            (" warn , deskweave = off ", LINK, None),
            ("info,debug", LINK, Some(Debug)),
            // What nobody knows is as if it were not there.
            ("warn,deskweave=loud", LINK, Some(Warn)),
            ("warn,info/link", LINK, Some(Warn)),
            ("", LINK, Some(Error)),
            ("off", LINK, None),
        ] {
            for level in [Error, Warn, Info, Debug, Trace] {
                let want = most.is_some_and(|most| level <= most);
                assert_eq!(
                    tells(words, module, level),
                    want,
                    "{words:?} {module} {level}"
                );
            }
        }
    }

    #[test]
    fn a_text_of_somebody_else_stays_one_line_and_short() {
        let told = |text: &str| {
            let record = &mut Record::builder();
            let record = record.level(Warn).target("deskweave::link");
            line(&record.args(format_args!("{text}")).build())
        };
        assert_eq!(told("no answer"), "[WARN  deskweave::link] no answer\n");
        let harm = told("a\n[INFO  deskweave] b\r\x1b[2J\u{202e}\u{2028}c");
        let harmless = r"a\n[INFO  deskweave] b\r\u{1b}[2J\u{202e}\u{2028}c";
        assert_eq!(harm, format!("[WARN  deskweave::link] {harmless}\n"));
        assert_eq!(
            told(&"é".repeat(5000)),
            format!("[WARN  deskweave::link] {}\n", "é".repeat(2000))
        );
    }
}
