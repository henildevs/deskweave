// SPDX-License-Identifier: GPL-3.0-only

use std::io::{BufRead, BufReader, ErrorKind, IsTerminal, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use deskweave::features::{self, PHONES, WORDS, Word};
use deskweave::packet::sanitize_name;
use deskweave_core::ipc::{self, ErrorCode, Request, Response};
#[cfg(windows)]
use deskweave_core::pipe::Pipe as UnixStream;
use deskweave_core::{name, paths};
use serde_json::{Map, Value, json};

const USAGE: &str = "\
Usage: deskweave <command>
Commands:
  status [--json]     Show whether deskweaved is running
  stop                Stop deskweaved
  devices [--json]    List known and connected devices
  connect <ip:port>   Connect to a device by address
  refresh             Re-announce on discovery addresses
  pair <device>       Ask a device to pair
  accept <code>       Accept the request with this code
  reject <code>       Reject or cancel the request with this code
  unpair <device>     Unpair a paired device
  ping <device>       Send a ping to a paired device
  allow <device>                    Show what you can allow a paired device
  allow <device> <word>...          Let it use a feature; after pairing it may do nothing.
       The words, for this computer's side:
         clipboard      share copied text and images, both ways
         files          send it files, folders and links, and receive them
         drag           send it files by dragging them over the edge (from a Mac)
         control        use this mouse and keyboard on it
         be-controlled  let it control the mouse and keyboard here
  deny <device> <word>...           Take it away
  clipboard                         Show how the clipboard works now
  send <device> <file, folder or link>...  Send them to a paired device
       After --, nothing is a link. \"sent\": all bytes left this computer; the other device
       does not confirm that it saved them. --no-wait after \"send\": do not wait for the end.
  files                             Show received files, links and texts, and what is sent
  files folder <path>|default       Choose the folder for received files
  files cancel <number>             Stop a transfer
  files text                        Print the last received text
  kvm                               Show how sharing the mouse and keyboard works now
  kvm place <device> <edge>         Say at which edge a computer is: left, right, top or bottom
  kvm unplace <device>              Take a computer away from its edge
  kvm swap-control on|off           Control and Command (Super) change places in what another
                                    computer types here
  features [--json]                 Show which devices may use what
  feature off <word>                Take a feature away from all devices
  feature on|off mdns               Turn finding devices by mDNS on or off
  feature on|off icon               Turn the icon in the panel on or off (Linux, Windows)
  login [on|off]                    Show or choose whether deskweaved starts when you log in
  pause on|off                      Turn everything off for now, or on again
With a phone:
  allow <device> notifications      show its notifications here
  notifications                     Show the notifications of your phones
  notifications dismiss <number>    Take one away, on the phone too
  notifications action <number> <button>  Press its button 1, 2 or 3
  notifications reply <number>      Send the text from standard input as a reply
  With clipboard, copied text goes to the phone by itself. From it, tap \"Send clipboard\" in the app.
A <device> is a name, an ID, or the start of an ID (4 characters or more).
Options: --version, --help";

/// Without the code itself: the user has to read it on the other device.
const HOW_TO_ACCEPT: &str = "  \
To accept, type the code that the other device shows:  deskweave accept <code>";
const PAUSED: &str = "everything is off for now; to go on, type:  deskweave pause off";
const MIN_ID_LEN: usize = 32;

/// 5,000 characters and a line end. The daemon counts the characters.
const MAX_REPLY_BYTES: usize = 5000 * 4 + 1;

const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// `send` waits for the disk: one that sleeps needs some time.
const SEND_TIMEOUT: Duration = Duration::from_secs(60);
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(50);

enum SendError {
    NotRunning,
    Busy,
    BadResponse,
    TooLong,
    Io(std::io::Error),
}

fn answer_timeout(cmd: &str) -> Duration {
    // They may have to wait for a sleeping disk, another device, or until everything is closed.
    if matches!(
        cmd,
        "send" | "files" | "allow" | "deny" | "feature" | "connect" | "pause"
    ) {
        SEND_TIMEOUT
    } else {
        IO_TIMEOUT
    }
}

fn send_request(
    sock_path: &Path,
    cmd: &str,
    args: Map<String, Value>,
) -> Result<Response, SendError> {
    let req = Request {
        id: 1,
        cmd: cmd.to_owned(),
        args,
    };
    let encoded = ipc::encode_request(&req);
    if encoded.len() > ipc::MAX_LINE {
        return Err(SendError::TooLong);
    }
    let mut stream = match UnixStream::connect(sock_path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::ConnectionRefused || e.kind() == ErrorKind::NotFound => {
            return Err(SendError::NotRunning);
        }
        Err(e) if cfg!(windows) && e.kind() == ErrorKind::TimedOut => return Err(SendError::Busy),
        Err(e) => return Err(SendError::Io(e)),
    };

    stream
        .set_read_timeout(Some(answer_timeout(cmd)))
        .map_err(SendError::Io)?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(SendError::Io)?;

    stream.write_all(&encoded).map_err(SendError::Io)?;
    stream.flush().map_err(SendError::Io)?;

    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let n = reader.read_until(b'\n', &mut line).map_err(SendError::Io)?;
    if n == 0 {
        return Err(SendError::BadResponse);
    }

    ipc::decode_response(&line).map_err(|_| SendError::BadResponse)
}

fn call_daemon(sock_path: &Path, cmd: &str, args: Map<String, Value>) -> Result<Value, ExitCode> {
    let resp = match send_request(sock_path, cmd, args) {
        Ok(r) => r,
        Err(SendError::NotRunning) => {
            eprintln!("deskweaved is not running");
            return Err(ExitCode::from(1));
        }
        Err(SendError::Busy) => {
            eprintln!("error: deskweaved is busy; try again");
            return Err(ExitCode::from(1));
        }
        Err(SendError::BadResponse) => {
            eprintln!("error: bad response from deskweaved");
            return Err(ExitCode::from(1));
        }
        Err(SendError::TooLong) => {
            eprintln!("error: these are too many at once; nothing was sent");
            return Err(ExitCode::from(1));
        }
        Err(SendError::Io(e)) => {
            if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut {
                let seconds = answer_timeout(cmd).as_secs();
                eprintln!("error: deskweaved did not answer within {seconds} s");
            } else {
                eprintln!("error: {e}");
            }
            return Err(ExitCode::from(1));
        }
    };

    if !resp.ok {
        let error = resp.error;
        let is_older = error.as_ref().map(|e| e.code) == Some(ErrorCode::UnknownCmd);
        let msg = error.map_or_else(|| "unknown error".to_owned(), |e| e.message);
        let hint = if is_older { "; restart deskweaved" } else { "" };
        eprintln!("error: {}{hint}", for_terminal(&msg));
        return Err(ExitCode::from(1));
    }

    match resp.result {
        Some(val) => {
            if let Some(warning) = val.get("warning").and_then(Value::as_str) {
                eprintln!("warning: {warning}");
            }
            Ok(val)
        }
        None => {
            eprintln!("error: bad response from deskweaved");
            Err(ExitCode::from(1))
        }
    }
}

fn text<'a>(dev: &'a Value, field: &str) -> &'a str {
    dev.get(field).and_then(Value::as_str).unwrap_or("")
}

/// The user's own name for a device, or the one that it has.
fn shown_name(dev: &Value) -> &str {
    dev["label"].as_str().unwrap_or(text(dev, "name"))
}

/// The devices that the user can mean. A request is known by its code only: any device can take
/// any name, but the code is right only if the user reads it on the device they want.
fn find<'a>(devices: &'a [Value], cmd: &str, word: &str) -> Vec<&'a Value> {
    if let Some(dev) = devices.iter().find(|d| text(d, "id") == word) {
        return vec![dev];
    }
    let name = sanitize_name(word);
    let is_meant = |dev: &&Value| {
        if matches!(cmd, "accept" | "reject") {
            return !word.is_empty() && text(dev, "verification").eq_ignore_ascii_case(word);
        }
        let has_name = |field: &str| text(dev, field).eq_ignore_ascii_case(&name);
        (!name.is_empty() && (has_name("name") || has_name("label")))
            || (word.len() >= 4 && text(dev, "id").starts_with(word))
    };
    devices.iter().filter(is_meant).collect()
}

/// Whoever does not type the whole ID acts on what we saw: with the code, the daemon refuses if
/// another request came since then.
fn device_args(dev: &Value, word: &str) -> Map<String, Value> {
    if dev.is_null() || text(dev, "id") == word {
        return Map::from_iter([("id".to_owned(), json!(word))]);
    }
    let field = |name: &str, from: &str| (name.to_owned(), dev[from].clone());
    Map::from_iter([field("id", "id"), field("code", "verification")])
}

const SAME_CODE: &str = "several requests have this code: reject them all and ask again";
const SAME_NAME: &str = "several devices match; use the whole ID:";

fn ambiguous(error: &str, devices: &[&Value]) -> ExitCode {
    eprintln!("error: {error}");
    for dev in devices {
        eprintln!("  {}  {}", text(dev, "id"), shown_name(dev));
    }
    ExitCode::from(1)
}

fn all_devices(sock_path: &Path) -> Result<Vec<Value>, ExitCode> {
    devices_and_pause(sock_path).map(|(devices, _)| devices)
}

fn devices_and_pause(sock_path: &Path) -> Result<(Vec<Value>, bool), ExitCode> {
    let mut result = call_daemon(sock_path, "devices", Map::new())?;
    match result["devices"].take() {
        Value::Array(devices) => Ok((devices, result["paused"] == true)),
        _ => {
            eprintln!("error: bad response from deskweaved");
            Err(ExitCode::from(1))
        }
    }
}

/// The devices that the user can mean with `kvm place`, `send`, `allow` and `deny` (paired ones, if
/// there are any) and `kvm unplace`.
fn meant<'a>(devices: &'a [Value], cmd: &str, word: &str) -> Vec<&'a Value> {
    let mut meant = find(devices, cmd, word);
    let is_paired = |d: &&Value| d["paired"] == true;
    if cmd != "unplace" && meant.iter().any(is_paired) {
        meant.retain(is_paired);
    }
    meant
}

/// The ID of the one that is meant. What fits none goes to the daemon as it is, which says what is
/// wrong.
fn device_id(devices: &[Value], cmd: &str, word: &str) -> Result<String, ExitCode> {
    match meant(devices, cmd, word)[..] {
        [] => Ok(word.to_owned()),
        [dev] => Ok(text(dev, "id").to_owned()),
        ref several => Err(ambiguous(SAME_NAME, several)),
    }
}

/// `pair`, `accept`, `reject`, `unpair` and `ping`.
fn cmd_device(sock_path: &Path, cmd: &str, word: &str) -> ExitCode {
    let by_code = matches!(cmd, "accept" | "reject");
    let devices = match all_devices(sock_path) {
        Ok(devices) => devices,
        Err(code) => return code,
    };
    let dev = match find(&devices, cmd, word)[..] {
        [] if by_code && word.len() < MIN_ID_LEN => {
            eprintln!("error: no request has this code. A request ends after 30 seconds.");
            return ExitCode::from(1);
        }
        [] => &Value::Null, // the daemon says what is wrong
        [dev] => dev,
        ref several => {
            return ambiguous(if by_code { SAME_CODE } else { SAME_NAME }, several);
        }
    };
    if !dev.is_null() && text(dev, "id") != word {
        // `pair` would accept the request without a look at the code.
        if cmd == "pair" && text(dev, "pair_state") == "requested_by_peer" {
            let (name, code) = (shown_name(dev), text(dev, "verification"));
            eprintln!("{name} already asks to pair (code {code})");
            eprintln!("{HOW_TO_ACCEPT}");
            return ExitCode::from(1);
        }
    }

    let result = match call_daemon(sock_path, cmd, device_args(dev, word)) {
        Ok(result) => result,
        Err(code) => return code,
    };
    match cmd {
        "pair" if text(&result, "pair_state") != "paired" => {
            let (name, id) = (shown_name(dev), text(dev, "id"));
            let code = text(&result, "verification");
            println!("asked {name} ({id}) to pair, code {code}");
            println!("Accept it there within 30 seconds, but only if the code there is the same.");
            println!(
                "If it is a computer with {}, type there:  deskweave accept {code}",
                name!()
            );
            println!(
                "If it shows no code or another one, a stranger may have answered. Type here:"
            );
            println!("  deskweave unpair {id}");
            // Until then, any device can take its name.
            println!("When it is paired, choose what it may do:  deskweave allow {id}");
        }
        "pair" | "accept" => {
            let (name, id) = (shown_name(dev), text(dev, "id"));
            let choices = match all_devices(sock_path) {
                Ok(devices) => choices(&devices, id),
                Err(code) => return code,
            };
            println!(
                "{}",
                choices.unwrap_or_else(|| format!("{name} is paired."))
            );
        }
        "reject" => println!("rejected"),
        "unpair" => println!("unpaired"),
        _ => println!("ping sent"),
    }
    ExitCode::SUCCESS
}

fn print_json(val: &Value) -> ExitCode {
    match serde_json::to_string(val) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(_) => {
            eprintln!("error: bad response from deskweaved");
            ExitCode::from(1)
        }
    }
}

fn cmd_status(sock_path: &Path, json_out: bool) -> ExitCode {
    let result = match call_daemon(sock_path, "status", Map::new()) {
        Ok(r) => r,
        Err(code) => return code,
    };

    if json_out {
        return print_json(&result);
    }

    let version = result.get("version").and_then(Value::as_str);
    let pid = result.get("pid").and_then(Value::as_u64);
    let uptime_ms = result.get("uptime_ms").and_then(Value::as_u64);
    let dev_name = result.get("device_name").and_then(Value::as_str);
    let dev_id = result.get("device_id").and_then(Value::as_str);
    let tcp_port = result.get("tcp_port").and_then(Value::as_u64);
    let udp_port = result.get("udp_port").and_then(Value::as_u64);
    let mdns = result.get("mdns").and_then(Value::as_bool);
    let addresses = result.get("addresses").and_then(Value::as_array);
    match (
        version, pid, uptime_ms, dev_name, dev_id, tcp_port, udp_port, mdns, addresses,
    ) {
        (
            Some(v),
            Some(p),
            Some(ms),
            Some(name),
            Some(id),
            Some(tcp),
            Some(udp),
            Some(mdns_on),
            Some(addrs),
        ) => {
            println!("deskweaved {v} is running (pid {p}, up {} s)", ms / 1000);
            let udp_str = if udp == 0 {
                "off".to_owned()
            } else {
                udp.to_string()
            };
            let mdns_str = if mdns_on { "on" } else { "off" };
            if result["paused"] == true {
                println!("{PAUSED}");
            }
            if let Some(file) = result["settings_unread"].as_str() {
                println!(
                    "the settings cannot be read, so the defaults are used and no change can be saved: {file}"
                );
                println!("repair or delete that file, then start deskweaved again");
            }
            println!("device {name} ({id}), tcp {tcp}, udp {udp_str}, mdns {mdns_str}");
            if result["udp_blocked"] == true {
                println!(
                    "udp port {udp} is in use by another program or kept by the system: this computer does not hear when others search"
                );
                println!("free that port, then start deskweaved again");
            }
            let addr_list: Vec<&str> = addrs.iter().filter_map(Value::as_str).collect();
            if addr_list.is_empty() {
                println!("addresses: none");
            } else {
                println!("addresses: {}", addr_list.join(", "));
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("error: bad response from deskweaved");
            ExitCode::from(1)
        }
    }
}

#[cfg(not(windows))]
fn is_gone(sock_path: &Path) -> bool {
    !sock_path.exists()
}

/// Looking opens the pipe, and then it is busy for the next one who looks. That is not gone.
#[cfg(windows)]
fn is_gone(pipe: &Path) -> bool {
    UnixStream::connect(pipe).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn cmd_stop(sock_path: &Path) -> ExitCode {
    if let Err(code) = call_daemon(sock_path, "shutdown", Map::new()) {
        return code;
    }

    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        if is_gone(sock_path) {
            println!("stopped");
            return ExitCode::SUCCESS;
        }
        if Instant::now() >= deadline {
            eprintln!("error: timed out waiting for deskweaved to stop");
            return ExitCode::from(1);
        }
        thread::sleep(STOP_POLL_INTERVAL);
    }
}

fn cmd_devices(sock_path: &Path, json_out: bool) -> ExitCode {
    let (devices, is_paused) = match devices_and_pause(sock_path) {
        Ok(answer) => answer,
        Err(code) => return code,
    };

    if json_out {
        return print_json(&Value::Array(devices));
    }

    if is_paused {
        println!("{PAUSED}");
    }
    if devices.is_empty() {
        println!("no devices");
        return ExitCode::SUCCESS;
    }

    for dev in &devices {
        let (name, id) = (shown_name(dev), text(dev, "id"));
        let (pair_state, code) = (text(dev, "pair_state"), text(dev, "verification"));
        let connected = dev
            .get("connected")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let state = match pair_state {
            "paired" => "paired".to_owned(),
            "requested" => format!("pairing requested (code {code})"),
            "requested_by_peer" => format!("wants to pair (code {code})"),
            "accepted_by_peer" => format!("said yes to pairing (code {code})"),
            _ => "not paired".to_owned(),
        };
        let online = if connected { "connected" } else { "offline" };
        println!("{name}  {id}  {state}  {online}");
        match pair_state {
            "requested_by_peer" => println!("{HOW_TO_ACCEPT}"),
            // The other device shows it no more.
            "accepted_by_peer" => {
                println!("  If the code was the same there, type:  deskweave accept {code}");
            }
            "not_paired" if connected => {
                let start = id.get(..8).unwrap_or(id);
                println!("  to pair, type:  deskweave pair {start}");
            }
            "paired" => print!("{}", may_line(dev)),
            _ => {}
        }
    }
    ExitCode::SUCCESS
}

/// The words that a device may use, also if they are off for now. IDs stand in the note only where the parts of a word differ.
fn allowed(entry: &Value) -> impl Iterator<Item = (&'static Word, String)> {
    WORDS.iter().filter_map(move |word| {
        let is_off = |id: &&&str| !matches!(text(&entry["features"], id), "on" | "paused");
        let off: Vec<&str> = word.features.iter().filter(is_off).copied().collect();
        match off.len() {
            0 => Some((word, String::new())),
            n if n == word.features.len() => None,
            _ => Some((word, format!(" (without {})", off.join(", ")))),
        }
    })
}

fn may_use(entry: &Value) -> String {
    let words = allowed(entry).map(|(word, note)| format!("{}{note}", word.word));
    words.collect::<Vec<_>>().join(", ")
}

/// Whether `allow` takes this word for this device, and for no other one.
fn means(devices: &[Value], word: &str, id: &str) -> bool {
    matches!(meant(devices, "allow", word)[..], [one] if text(one, "id") == id)
}

/// The start of an ID, or all of it if another device has the same one, or has it as its name.
fn short_id<'a>(devices: &[Value], id: &'a str) -> &'a str {
    let start = id.get(..8).unwrap_or(id);
    if means(devices, start, id) { start } else { id }
}

/// Empty if we do not know: the daemon is an older one, or the pairing could not be saved.
fn may_line(dev: &Value) -> String {
    match may_use(dev) {
        _ if !dev["features"].is_object() => String::new(),
        may if may.is_empty() => "  may: nothing yet\n".to_owned(),
        may => format!("  may: {may}\n"),
    }
}

/// How a printed command names a device. The name comes from the other side or is any text of the
/// user, and people paste these lines, so it must be harmless and mean this device only. Else it is the ID.
fn handle<'a>(devices: &[Value], dev: &'a Value) -> &'a str {
    let (name, id) = (shown_name(dev), text(dev, "id"));
    let is_plain = name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !name.contains(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'));
    if is_plain && means(devices, name, id) {
        name
    } else {
        short_id(devices, id)
    }
}

/// What can be allowed to a paired device. `None` if there is no choice for it: the daemon says why.
fn choices(devices: &[Value], id: &str) -> Option<String> {
    let dev = devices.iter().find(|d| text(d, "id") == id)?;
    let offers = dev["offers"].as_array()?;
    let may = match may_use(dev) {
        may if may.is_empty() => "It may do nothing yet".to_owned(),
        may => format!("It may use: {may}"),
    };
    let mut lines = format!("{} is paired. {may}.", shown_name(dev));
    let word = |offer: &Value| WORDS.iter().find(|w| offer == w.word);
    let offered: Vec<&Word> = offers.iter().filter_map(word).collect();
    if offered.is_empty() {
        return Some(lines + " Nothing can be allowed here: deskweave features");
    }
    lines += " Choose:";
    let command = format!("deskweave allow {}", handle(devices, dev));
    for w in &offered {
        lines += &format!("\n  {command} {:<13} {}", w.word, w.text);
    }
    if let [one, two, ..] = offered[..] {
        lines += &format!("\nSeveral at once: {command} {} {}", one.word, two.word);
    }
    Some(lines)
}

/// `allow` and `deny`.
fn cmd_choice(
    sock_path: &Path,
    cmd: &str,
    device: &str,
    words: &[&str],
) -> Result<ExitCode, ExitCode> {
    let devices = all_devices(sock_path)?;
    let id = device_id(&devices, cmd, device)?;
    if cmd == "allow"
        && words.is_empty()
        && let Some(choices) = choices(&devices, &id)
    {
        println!("{choices}");
        return Ok(ExitCode::SUCCESS);
    }
    let args = json!({ "id": id, "features": words });
    let args = args.as_object().cloned().unwrap_or_default();
    let entry = call_daemon(sock_path, cmd, args)?;
    let name = shown_name(&entry);
    if cmd == "deny" {
        println!("{name} may no longer:");
        for word in words {
            match WORDS
                .iter()
                .find(|w| w.word == *word || w.features == [*word])
            {
                Some(w) => println!("  {:<13} {}", w.word, w.text),
                None => println!("  {word}"),
            }
        }
        match may_use(&entry) {
            may if may.is_empty() => println!("It may do nothing now."),
            may => println!("It may still use: {may}"),
        }
        return Ok(ExitCode::SUCCESS);
    }
    println!("{name} may now:");
    for (w, note) in allowed(&entry) {
        println!("  {:<13} {}{note}", w.word, w.text);
        if w.word == "clipboard" && PHONES.contains(&text(&entry, "type")) {
            println!(
                "    Copied text goes to it by itself. From it, tap \"Send clipboard\" in the app."
            );
        }
        let mut not_there = entry["notThere"].as_array().into_iter().flatten();
        if not_there.any(|word| word == w.word) {
            println!(
                "    {name} does not allow this yet. {}",
                what_to_do_there(&entry, w.word)
            );
        }
        if w.word == "drag" && !allowed(&entry).any(|(w, _)| w.word == "control") {
            println!("    Only a pointer can take them there. Allow control, too.");
        }
        if w.word == "control" {
            let kvm = call_daemon(sock_path, "kvm", Map::new()).unwrap_or_default();
            let mut places = kvm["neighbours"].as_object().into_iter().flatten();
            if !places.any(|(_, placed)| *placed == entry["id"]) {
                let device = handle(&devices, &entry);
                println!("    Say where it is (left, right, top or bottom), for example:");
                let edge = free_edge(&kvm["neighbours"]);
                println!("    deskweave kvm place {device} {edge}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Not one where another computer is: `kvm place` would take that away.
fn free_edge(neighbours: &Value) -> &'static str {
    let mut edges = ["right", "left", "top", "bottom"].into_iter();
    let is_free = |edge: &&str| neighbours.get(edge).is_none();
    edges.find(is_free).unwrap_or("<edge>")
}

/// Another program than Deskweave has no words.
fn what_to_do_there(dev: &Value, word: &str) -> String {
    let there = match word {
        _ if PHONES.contains(&text(dev, "type")) => return "Allow it there too.".to_owned(),
        "control" => "be-controlled",
        "be-controlled" => "control",
        "drag" => "files",
        same => same,
    };
    format!(
        "If it has {}, allow it there too, with the word {there}.",
        name!()
    )
}

/// For the switches of older versions, which counted for all devices.
fn moved(switch: &str, word: &str) -> ExitCode {
    eprintln!("error: each device has its own choice now. Type:");
    if switch == "on" {
        eprintln!("  deskweave allow <device> {word}");
    } else {
        eprintln!("  deskweave deny <device> {word}");
        eprintln!("or, for all devices:  deskweave feature off {word}");
    }
    ExitCode::from(2)
}

fn cmd_clipboard(sock_path: &Path) -> ExitCode {
    let result = match call_daemon(sock_path, "clipboard", Map::new()) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let sync = result.get("sync").and_then(Value::as_bool);
    let images = result.get("images").and_then(Value::as_bool);
    let send_concealed = result.get("sendConcealed").and_then(Value::as_bool);
    let backend = result.get("backend").and_then(Value::as_str);
    match (sync, images, send_concealed, backend) {
        (Some(sync_on), Some(images_on), Some(concealed_on), Some(backend_name)) => {
            let sync_str = if sync_on { "on" } else { "off" };
            let images_str = if images_on { "on" } else { "off" };
            let concealed_str = if concealed_on { "sent" } else { "skipped" };
            println!(
                "sync {sync_str}, images {images_str}, concealed items {concealed_str}, backend {backend_name}"
            );
            for note in result["notes"].as_array().into_iter().flatten() {
                println!("{}", note.as_str().unwrap_or(""));
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("error: bad response from deskweaved");
            ExitCode::from(1)
        }
    }
}

fn cmd_kvm(sock_path: &Path, change: Option<(&str, Value)>) -> ExitCode {
    let change = change.map(|(name, value)| (name.to_owned(), value));
    let result = match call_daemon(sock_path, "kvm", change.into_iter().collect()) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let receive = result.get("receive").and_then(Value::as_bool);
    let backend = result.get("backend").and_then(Value::as_str);
    let lane_port = result.get("lanePort").and_then(Value::as_u64);
    let sessions = result.get("sessions").and_then(Value::as_array);
    match (receive, backend, lane_port, sessions) {
        (Some(recv_on), Some(backend_name), Some(port), Some(sess)) => {
            let recv_str = if recv_on { "on" } else { "off" };
            let reason = result
                .get("reason")
                .and_then(Value::as_str)
                .map(|r| format!(" ({r})"))
                .unwrap_or_default();
            println!(
                "receive {recv_str}, backend {backend_name}{reason}, lane port {port}, sessions {}",
                sess.len()
            );
            print_kvm_send(&result);
            if result["swapControl"] == true {
                println!("Control and Command (Super) change places in what comes from others");
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("error: bad response from deskweaved");
            ExitCode::from(1)
        }
    }
}

fn print_kvm_send(result: &Value) {
    let text = |name: &str| result.get(name).and_then(Value::as_str);
    let send = if result["send"] == true { "on" } else { "off" };
    let reason = text("captureReason").map(|r| format!(" ({r})"));
    println!(
        "send {send}, capture {}{}, {}",
        text("capture").unwrap_or("none"),
        reason.unwrap_or_default(),
        text("state").unwrap_or("home"),
    );
    let neighbours = result.get("neighbours").and_then(Value::as_object);
    for (edge, device) in neighbours.into_iter().flatten() {
        println!("  {edge}: {}", device.as_str().unwrap_or_default());
    }
}

/// What the state of a feature means, for people.
fn feature_state(entry: &Value) -> &str {
    match text(entry, "state") {
        "locked" => "locked off",
        "not-built" => "not built in",
        "paused" => "off for now",
        state => state,
    }
}

fn files_done(t: &Value) -> String {
    let number = |key: &str| t[key].as_u64().unwrap_or(0);
    let total = t["bytes"].as_u64();
    let total = total.map_or(String::new(), |total| format!(" of {total}"));
    let (files_done, files) = (number("filesDone"), number("files"));
    let done = number("bytesDone");
    format!("{files_done} of {files} files, {done}{total} bytes")
}

/// Links, pipes and what went away meanwhile, in a folder that was sent. Empty if there are none.
fn not_sent(t: &Value) -> String {
    match t["skipped"].as_u64() {
        None | Some(0) => String::new(),
        Some(1) => ", 1 item was not sent".to_owned(),
        Some(n) => format!(", {n} items were not sent"),
    }
}

fn print_transfer(t: &Value) {
    let text = |key: &str| t[key].as_str().unwrap_or("?").to_owned();
    let number = |key: &str| t[key].as_u64().unwrap_or(0);
    let what = match t["kind"].as_str() {
        Some("link") => text("url"),
        Some("text") => format!("text, {} bytes", number("bytes")),
        _ => files_done(t) + &not_sent(t),
    };
    let (id, direction, state) = (number("id"), text("direction"), text("state"));
    println!("{id:<4} {direction:<3} {state:<10} {what}");
    if let Some(error) = t["error"].as_str() {
        println!("     {}", for_terminal(error));
    }
    for file in t["received"].as_array().into_iter().flatten() {
        let note = if file["sizeUnknown"] == true {
            "  (size unknown: it may be incomplete)"
        } else {
            ""
        };
        println!("     {}{note}", file["path"].as_str().unwrap_or("?"));
    }
}

fn cmd_files(sock_path: &Path, args: Map<String, Value>) -> ExitCode {
    let result = match call_daemon(sock_path, "files", args) {
        Ok(r) => r,
        Err(code) => return code,
    };
    for switch in ["receive", "send"] {
        let on = result[switch] == true;
        println!(
            "{:<8} {}",
            format!("{switch}:"),
            if on { "on" } else { "off" }
        );
    }
    println!("folder:  {}", result["folder"].as_str().unwrap_or("none"));
    let transfers = result["transfers"].as_array();
    transfers.into_iter().flatten().for_each(print_transfer);
    if transfers.into_iter().flatten().any(|t| t["kind"] == "text") {
        println!("the last text: deskweave files text");
    }
    ExitCode::SUCCESS
}

/// `send [--no-wait] <device> <file, folder or link>...`. After `--`, nothing is a link.
fn cmd_send(sock_path: &Path, args: &[&str]) -> ExitCode {
    let (wait, args) = match args {
        ["--no-wait", rest @ ..] => (false, rest),
        all => (true, all),
    };
    let [device, items @ ..] = args else {
        return missing_arg();
    };
    if items.iter().all(|item| *item == "--") {
        return missing_arg();
    }
    let (mut paths, mut urls, mut only_files) = (Vec::new(), Vec::new(), false);
    for item in items {
        if !only_files && *item == "--" {
            only_files = true;
        } else if !only_files && (item.starts_with("http://") || item.starts_with("https://")) {
            urls.push(*item);
        } else {
            // The daemon has another working folder.
            let path = std::path::absolute(item).map(PathBuf::into_os_string);
            match path.map(std::ffi::OsString::into_string) {
                Ok(Ok(path)) => paths.push(path),
                _ => {
                    eprintln!("error: '{}' cannot be sent", for_terminal(item));
                    return ExitCode::from(1);
                }
            }
        }
    }
    let id = match all_devices(sock_path).and_then(|all| device_id(&all, "send", device)) {
        Ok(id) => id,
        Err(code) => return code,
    };
    let is_folder = |path: &String| Path::new(path).is_dir();
    let what = match &paths[..] {
        [path] if is_folder(path) => {
            let name = Path::new(path).file_name().and_then(|name| name.to_str());
            name.unwrap_or(path).to_owned()
        }
        all if all.iter().any(is_folder) => format!("{} items", all.len()),
        all => format!("{} files", all.len()),
    };
    let args = json!({ "id": id, "paths": paths, "urls": urls });
    let args = args.as_object().cloned().unwrap_or_default();
    let result = match call_daemon(sock_path, "send", args) {
        Ok(result) => result,
        Err(code) => return code,
    };
    match result["transfer"].as_u64() {
        None => println!("sent"),
        Some(id) if wait => return watch_sending(sock_path, id, &what),
        Some(id) => println!("transfer {id} started"),
    }
    ExitCode::SUCCESS
}

/// Shows a transfer until it ends. `what` is sent.
fn watch_sending(sock_path: &Path, id: u64, what: &str) -> ExitCode {
    let show = std::io::stdout().is_terminal();
    println!("transfer {id} started. Ctrl-C ends only this display. To stop it, type:");
    println!("  deskweave files cancel {id}");
    loop {
        let result = match call_daemon(sock_path, "files", Map::new()) {
            Ok(result) => result,
            Err(code) => return code,
        };
        let transfers = result["transfers"].as_array().into_iter().flatten();
        let Some(t) = transfers.into_iter().find(|t| t["id"] == id) else {
            eprintln!(
                "error: the transfer is not listed any more, so its result is unknown. Sending was \
                 turned off, or many others ended since."
            );
            return ExitCode::from(1);
        };
        let state = text(t, "state");
        if show {
            print!("\r\x1b[K{state}: {}", files_done(t));
            let _ = std::io::stdout().flush();
        }
        if !matches!(state, "waiting" | "running") {
            if show {
                println!();
            }
            if state == "done" {
                println!("sent {}{}", for_terminal(what), not_sent(t));
                return ExitCode::SUCCESS;
            }
            let error = t["error"].as_str().unwrap_or("it was cancelled");
            eprintln!("error: {}", for_terminal(error));
            return ExitCode::from(1);
        }
        thread::sleep(PROGRESS_INTERVAL);
    }
}

fn cmd_files_folder(sock_path: &Path, folder: &str) -> ExitCode {
    let path = match folder {
        "default" => String::new(),
        // Not `canonicalize`: a link stays the user's choice.
        path => match std::path::absolute(path) {
            Ok(path) => path.to_string_lossy().into_owned(),
            Err(e) => {
                eprintln!("error: {path}: {e}");
                return ExitCode::from(2);
            }
        },
    };
    let args = Map::from_iter([("folder".to_owned(), json!(path))]);
    cmd_files(sock_path, args)
}

fn cmd_files_cancel(sock_path: &Path, number: &str) -> ExitCode {
    let Ok(id) = number.parse::<u64>() else {
        eprintln!("error: '{number}' is not a number of a transfer");
        return ExitCode::from(2);
    };
    let args = Map::from_iter([("cancel".to_owned(), json!(id))]);
    cmd_files(sock_path, args)
}

/// Prints it in pieces that fit into a terminal, each with a mark: no line of it can pretend to be
/// another entry, or a button.
fn print_text(mut mark: &str, mut text: &str) {
    loop {
        let mut columns = 0;
        let too_long = text.char_indices().find(|(_, c)| {
            columns += if *c < '\u{1100}' { 1 } else { 2 };
            columns > 70
        });
        let Some((end, _)) = too_long else {
            println!("{mark} {text}");
            return;
        };
        let end = text[..end].rfind(' ').map_or(end, |space| space + 1);
        println!("{mark} {}", &text[..end]);
        (mark, text) = ("     |", &text[end..]);
    }
}

fn print_notification(item: &Value, device: &str) {
    let text = |key: &str| item[key].as_str().unwrap_or("?");
    let number = item["n"].as_u64().unwrap_or(0);
    let title = format!("{device}, {}: {}", text("app"), text("title"));
    print_text(&format!("{number:<4}"), &title);
    for line in text("text").lines() {
        print_text("     |", line);
    }
    let buttons = item["buttons"].as_array().into_iter().flatten();
    let buttons = buttons.filter_map(Value::as_str).enumerate();
    for (i, label) in buttons {
        println!("     button {}: {label}", i + 1);
    }
    if item["canReply"] == true {
        println!("     to reply:  deskweave notifications reply {number}");
    }
}

fn cmd_notifications(sock_path: &Path, change: Option<(&str, Value)>) -> ExitCode {
    let change = change.map(|(name, value)| (name.to_owned(), value));
    let answers = call_daemon(sock_path, "notifications", change.into_iter().collect())
        .and_then(|list| Ok((list, call_daemon(sock_path, "devices", Map::new())?)));
    let (result, devices) = match answers {
        Ok(answers) => answers,
        Err(code) => return code,
    };
    let on = result["receive"] == true;
    println!("receive: {}", if on { "on" } else { "off" });
    let reason = result["reason"].as_str().map(|r| format!(" ({r})"));
    println!(
        "pop-ups: {}{}",
        result["backend"].as_str().unwrap_or("?"),
        reason.unwrap_or_default()
    );
    for item in result["items"].as_array().into_iter().flatten() {
        let mut devices = devices["devices"].as_array().into_iter().flatten();
        let device = devices.find(|d| d["id"] == item["device"]);
        print_notification(item, device.map_or("?", |d| shown_name(d)));
    }
    ExitCode::SUCCESS
}

/// `dismiss`, `action` and `reply`.
fn change_notification(what: &str, number: &str, button: Option<&str>) -> Result<Value, String> {
    let parse = |word: &str| {
        word.parse::<u64>()
            .map_err(|_| format!("'{word}' is not a number"))
    };
    let n = parse(number)?;
    if let Some(button) = button {
        return Ok(json!({ "n": n, "button": parse(button)? }));
    }
    if what == "dismiss" {
        return Ok(json!(n));
    }
    if std::io::stdin().is_terminal() {
        eprintln!("Type the reply, then Enter and Ctrl+D:");
    }
    let mut reply = Vec::new();
    let mut input = std::io::stdin().take(MAX_REPLY_BYTES as u64 + 1);
    let read = input.read_to_end(&mut reply);
    read.map_err(|e| format!("cannot read the reply: {e}"))?;
    if reply.len() > MAX_REPLY_BYTES {
        return Err("a reply has at most 5000 characters".to_owned());
    }
    let reply = String::from_utf8(reply).map_err(|_| "the reply is not UTF-8 text")?;
    Ok(json!({ "n": n, "text": reply.strip_suffix('\n').unwrap_or(&reply) }))
}

fn cmd_change_notification(
    sock_path: impl Fn() -> Result<PathBuf, ExitCode>,
    what: &str,
    number: &str,
    button: Option<&str>,
) -> ExitCode {
    let change = match change_notification(what, number, button) {
        Ok(change) => change,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    match sock_path() {
        Ok(p) => cmd_notifications(&p, Some((what, change))),
        Err(code) => code,
    }
}

fn cmd_files_text(sock_path: &Path) -> ExitCode {
    let result = match call_daemon(sock_path, "files-text", Map::new()) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let Some(text) = result["text"].as_str() else {
        eprintln!("no text received");
        return ExitCode::from(1);
    };
    if std::io::stdout().is_terminal() {
        println!("{}", for_terminal(text));
    } else {
        print!("{text}");
    }
    ExitCode::SUCCESS
}

/// Without the codes that could control the terminal.
fn for_terminal(text: &str) -> String {
    let harmless = |c: char| c == '\n' || c == '\t' || !c.is_control();
    text.chars()
        .map(|c| if harmless(c) { c } else { '?' })
        .collect()
}

fn cmd_features(sock_path: &Path, json_out: bool) -> ExitCode {
    let result = match call_daemon(sock_path, "features", Map::new()) {
        Ok(r) => r,
        Err(code) => return code,
    };
    if json_out {
        return print_json(&result);
    }
    match all_devices(sock_path) {
        Ok(devices) => match who_may(&result, &devices) {
            Some(lines) => {
                println!("{lines}");
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("error: deskweaved is an older version; restart deskweaved");
                ExitCode::from(1)
            }
        },
        Err(code) => code,
    }
}

/// Who may use what: a line for each word that is of use here. What is not a name of a device is in
/// brackets, as no name can have them. `None` if the daemon is an older one.
fn who_may(result: &Value, devices: &[Value]) -> Option<String> {
    result.get("choices")?;
    let entry = |id: &str| {
        let mut all = result["features"].as_array().into_iter().flatten();
        all.find(|e| e["id"] == id).unwrap_or(&Value::Null)
    };
    // Why nobody can use it: the reason can be in what it needs.
    let blocked = |id: &'static str| {
        let needs = entry(id)["needs"].as_array().into_iter().flatten();
        let ids = std::iter::once(id).chain(needs.filter_map(Value::as_str));
        let mut states = ids.map(|id| feature_state(entry(id)));
        Some((id, states.find(|s| !matches!(*s, "on" | "off" | "needs"))?))
    };
    // Without a pairing that could not be saved.
    let paired: Vec<&Value> = devices.iter().filter(|d| d["offers"].is_array()).collect();
    let name = |dev: &Value| {
        let name = shown_name(dev);
        let is_same = |d: &&&Value| shown_name(d).eq_ignore_ascii_case(name);
        if paired.iter().filter(is_same).count() > 1 {
            format!("{name} ({})", short_id(devices, text(dev, "id")))
        } else {
            name.to_owned()
        }
    };
    let mut lines = Vec::new();
    let mut fits_none = Vec::new();
    for w in WORDS {
        let blocked: Vec<_> = w.features.iter().filter_map(|id| blocked(id)).collect();
        if blocked.len() == w.features.len() {
            lines.push(format!("{:<13} ({})", w.word, blocked[0].1));
            continue;
        }
        let mut offers = paired.iter().filter_map(|d| d["offers"].as_array());
        if !offers.any(|words| words.iter().any(|word| word == w.word)) {
            fits_none.push(w.word);
            continue;
        }
        let who = paired.iter().filter_map(|d| {
            let (_, note) = allowed(d).find(|(word, _)| word.word == w.word)?;
            Some(name(d) + &note)
        });
        let who = who.collect::<Vec<_>>().join(", ");
        let who = if who.is_empty() { "(off)" } else { &who };
        let mut line = format!("{:<13} {who}", w.word);
        for (id, why) in blocked {
            line += &format!("; {id} is {why}");
        }
        lines.push(line);
    }
    for id in features::global() {
        lines.push(format!("{id:<13} ({})", feature_state(entry(id))));
    }
    if !fits_none.is_empty() {
        let why = if paired.is_empty() {
            "No device is paired yet for"
        } else {
            "Fits none of your devices"
        };
        lines.push(format!("{why}: {}", fits_none.join(", ")));
    }
    Some(lines.join("\n"))
}

/// `on`: `None` only shows it.
fn cmd_login(sock_path: &Path, on: Option<bool>) -> ExitCode {
    let args = on.map(|on| ("startAtLogin".to_owned(), json!(on)));
    let result = match call_daemon(sock_path, "settings", Map::from_iter(args)) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let is_on = result["startAtLogin"] == true;
    println!("start at login: {}", if is_on { "on" } else { "off" });
    ExitCode::SUCCESS
}

fn cmd_feature(sock_path: &Path, id: &str, on: bool) -> ExitCode {
    let mut args = Map::from_iter([("id".to_owned(), json!(id))]);
    args.insert("on".to_owned(), json!(on));
    let result = match call_daemon(sock_path, "feature", args) {
        Ok(r) => r,
        Err(code) => return code,
    };
    if !features::global().any(|global| global == id) {
        println!("no device may use {id} now");
        return ExitCode::SUCCESS;
    }
    let entries = result["features"].as_array();
    let entry = entries.and_then(|all| all.iter().find(|e| e["id"] == id));
    match entry {
        Some(entry) => {
            println!("{id} {}", feature_state(entry));
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("error: bad response from deskweaved");
            ExitCode::from(1)
        }
    }
}

/// The lines of the usage text about one command.
fn usage_of(cmd: &str) -> impl Iterator<Item = &'static str> {
    let is_its = move |line: &&str| {
        let line = line.strip_prefix("  ").unwrap_or_default();
        !cmd.is_empty() && line.split(' ').next() == Some(cmd)
    };
    USAGE.lines().filter(is_its)
}

fn missing_arg() -> ExitCode {
    eprintln!("deskweave: missing argument\n{USAGE}");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).map(|arg| arg.into_string());
    let args: Vec<String> = match args.collect() {
        Ok(args) => args,
        Err(arg) => {
            let arg = for_terminal(&arg.to_string_lossy());
            eprintln!("error: '{arg}' is not valid UTF-8");
            return ExitCode::from(2);
        }
    };
    if args.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let sock_path = || match paths::socket_path() {
        Ok(p) => Ok(p),
        Err(e) => {
            eprintln!("error: {e}");
            Err(ExitCode::from(2))
        }
    };

    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] | ["-V"] => {
            println!("deskweave {}", deskweave_core::VERSION);
            ExitCode::SUCCESS
        }
        ["--help"] | ["-h"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        ["status"] => match sock_path() {
            Ok(p) => cmd_status(&p, false),
            Err(code) => code,
        },
        ["status", "--json"] => match sock_path() {
            Ok(p) => cmd_status(&p, true),
            Err(code) => code,
        },
        ["stop"] => match sock_path() {
            Ok(p) => cmd_stop(&p),
            Err(code) => code,
        },
        ["devices"] => match sock_path() {
            Ok(p) => cmd_devices(&p, false),
            Err(code) => code,
        },
        ["devices", "--json"] => match sock_path() {
            Ok(p) => cmd_devices(&p, true),
            Err(code) => code,
        },
        ["connect"] => missing_arg(),
        ["connect", addr] => match sock_path() {
            Ok(p) => {
                let mut m = Map::new();
                m.insert("address".to_owned(), json!(addr));
                match call_daemon(&p, "connect", m) {
                    Ok(res) => {
                        // An older daemon answers before it knows.
                        let is_there = res["connected"] == json!(true);
                        println!(
                            "{} to {addr}",
                            if is_there { "connected" } else { "connecting" }
                        );
                        ExitCode::SUCCESS
                    }
                    Err(code) => code,
                }
            }
            Err(code) => code,
        },
        ["refresh"] => match sock_path() {
            Ok(p) => match call_daemon(&p, "refresh", Map::new()) {
                Ok(res) => {
                    let n = res.get("announced").and_then(Value::as_u64).unwrap_or(0);
                    println!("announced to {n} address(es)");
                    ExitCode::SUCCESS
                }
                Err(code) => code,
            },
            Err(code) => code,
        },
        ["pair" | "accept" | "reject" | "unpair" | "ping"] => missing_arg(),
        [
            cmd @ ("pair" | "accept" | "reject" | "unpair" | "ping"),
            device @ ..,
        ] => {
            match sock_path() {
                // A name may have spaces.
                Ok(p) => cmd_device(&p, cmd, &device.join(" ")),
                Err(code) => code,
            }
        }
        ["allow" | "deny"] => missing_arg(),
        [cmd @ ("allow" | "deny"), device, words @ ..] => match sock_path() {
            Ok(p) => cmd_choice(&p, cmd, device, words).unwrap_or_else(|code| code),
            Err(code) => code,
        },
        ["clipboard"] => match sock_path() {
            Ok(p) => cmd_clipboard(&p),
            Err(code) => code,
        },
        ["clipboard", on @ ("on" | "off")] => moved(on, "clipboard"),
        ["clipboard", "images", on @ ("on" | "off")] => moved(on, "clipboard-images"),
        ["kvm", "receive", on @ ("on" | "off")] => moved(on, "be-controlled"),
        ["kvm", "send", on @ ("on" | "off")] => moved(on, "control"),
        ["notifications", "receive", on @ ("on" | "off")] => moved(on, "notifications"),
        ["send", args @ ..] => match sock_path() {
            Ok(p) => cmd_send(&p, args),
            Err(code) => code,
        },
        ["files"] => match sock_path() {
            Ok(p) => cmd_files(&p, Map::new()),
            Err(code) => code,
        },
        ["files", "text"] => match sock_path() {
            Ok(p) => cmd_files_text(&p),
            Err(code) => code,
        },
        ["files", "folder", folder] => match sock_path() {
            Ok(p) => cmd_files_folder(&p, folder),
            Err(code) => code,
        },
        ["files", "cancel", number] => match sock_path() {
            Ok(p) => cmd_files_cancel(&p, number),
            Err(code) => code,
        },
        ["files", "folder" | "cancel"] => missing_arg(),
        ["kvm"] => match sock_path() {
            Ok(p) => cmd_kvm(&p, None),
            Err(code) => code,
        },
        ["kvm", "place", device @ .., edge] if !device.is_empty() => {
            let place = |p: PathBuf| {
                let place = json!({ "device": device_id(&all_devices(&p)?, "place", &device.join(" "))?, "edge": edge });
                Ok(cmd_kvm(&p, Some(("place", place))))
            };
            sock_path().and_then(place).unwrap_or_else(|code| code)
        }
        ["kvm", "unplace", device @ ..] if !device.is_empty() => {
            let unplace = |p: PathBuf| {
                let id = device_id(&all_devices(&p)?, "unplace", &device.join(" "))?;
                Ok(cmd_kvm(&p, Some(("unplace", json!(id)))))
            };
            sock_path().and_then(unplace).unwrap_or_else(|code| code)
        }
        ["kvm", "swap-control", on @ ("on" | "off")] => match sock_path() {
            Ok(p) => cmd_kvm(&p, Some(("swapControl", json!(*on == "on")))),
            Err(code) => code,
        },
        ["notifications"] => match sock_path() {
            Ok(p) => cmd_notifications(&p, None),
            Err(code) => code,
        },
        ["notifications", "dismiss" | "action" | "reply"] | ["notifications", "action", _] => {
            missing_arg()
        }
        ["notifications", what @ ("dismiss" | "reply"), number] => {
            cmd_change_notification(sock_path, what, number, None)
        }
        ["notifications", "action", number, button] => {
            cmd_change_notification(sock_path, "action", number, Some(button))
        }
        ["features"] => match sock_path() {
            Ok(p) => cmd_features(&p, false),
            Err(code) => code,
        },
        ["features", "--json"] => match sock_path() {
            Ok(p) => cmd_features(&p, true),
            Err(code) => code,
        },
        ["pause"] => missing_arg(),
        ["pause", switch @ ("on" | "off")] => match sock_path() {
            Ok(p) => {
                let args = Map::from_iter([("on".to_owned(), json!(*switch == "on"))]);
                match call_daemon(&p, "pause", args) {
                    Ok(result) if result["paused"] == true => {
                        println!("{PAUSED}");
                        ExitCode::SUCCESS
                    }
                    Ok(_) => {
                        println!("everything is on again as before");
                        ExitCode::SUCCESS
                    }
                    Err(code) => code,
                }
            }
            Err(code) => code,
        },
        ["login"] => match sock_path() {
            Ok(p) => cmd_login(&p, None),
            Err(code) => code,
        },
        ["login", switch @ ("on" | "off")] => match sock_path() {
            Ok(p) => cmd_login(&p, Some(*switch == "on")),
            Err(code) => code,
        },
        ["feature"] | ["feature", "on" | "off"] => missing_arg(),
        ["feature", switch @ ("on" | "off"), id] => match sock_path() {
            Ok(p) => cmd_feature(&p, id, *switch == "on"),
            Err(code) => code,
        },
        [cmd, rest @ ..] if usage_of(cmd).next().is_some() => {
            eprintln!(
                "deskweave: '{cmd}' does not take '{}'. It is:",
                rest.join(" ")
            );
            usage_of(cmd).for_each(|line| eprintln!("{line}"));
            ExitCode::from(2)
        }
        [unknown, ..] => {
            eprintln!("deskweave: unknown command '{unknown}'\n{USAGE}");
            ExitCode::from(2)
        }
        [] => unreachable!("checked args.is_empty() above"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_codes_are_not_printed() {
        let text = for_terminal("a\u{1b}[2J\r\u{9b}b\n\tc\u{e9}");
        assert_eq!(text, "a?[2J??b\n\tc\u{e9}");
    }

    #[test]
    fn what_a_device_may_use_in_words() {
        let entry = |on: &[&str]| {
            let features = on.iter().map(|id| ((*id).to_owned(), json!("on")));
            let mut entry = json!({ "features": Map::from_iter(features) });
            entry["features"]["notifications-receive"] = json!("locked");
            may_use(&entry)
        };
        assert_eq!(entry(&[]), "");
        assert_eq!(
            entry(&["clipboard"]),
            "clipboard (without clipboard-images)"
        );
        let some = entry(&["files-send", "kvm-receive"]);
        assert_eq!(some, "files (without files-receive), be-controlled");
        let all = [
            "clipboard",
            "clipboard-images",
            "files-receive",
            "files-send",
            "kvm-send",
        ];
        assert_eq!(entry(&all), "clipboard, files, control");
    }

    #[test]
    fn the_help_has_the_words_as_they_are_printed() {
        for w in WORDS {
            assert!(
                USAGE.contains(w.word) && USAGE.contains(w.text),
                "{}",
                w.word
            );
        }
        let (all, phone) = USAGE
            .split_once("With a phone:")
            .expect("the phone is last");
        assert!(!all.contains("notifications") && phone.contains("notifications reply"));
    }

    #[test]
    fn no_computer_is_pushed_from_its_edge() {
        assert_eq!(free_edge(&json!({})), "right");
        assert_eq!(free_edge(&json!({ "right": "a", "top": "b" })), "left");
        let all = json!({ "right": "a", "left": "b", "top": "c", "bottom": "d" });
        assert_eq!(free_edge(&all), "<edge>");
    }

    #[test]
    fn a_phone_is_told_no_word() {
        let hint = |kind: &str| what_to_do_there(&json!({ "type": kind }), "control");
        assert_eq!(hint("phone"), "Allow it there too.");
        assert!(hint("laptop").ends_with("with the word be-controlled."));
    }

    #[test]
    fn an_older_daemon_is_not_taken_for_a_choice() {
        let mut dev = json!({ "name": "MacBook", "paired": true });
        assert_eq!(may_line(&dev), "");
        assert_eq!(who_may(&json!({ "features": [] }), &[dev.clone()]), None);
        dev["features"] = json!({});
        assert_eq!(may_line(&dev), "  may: nothing yet\n");
    }

    /// People paste these lines, and a name comes from the other device.
    #[test]
    fn only_a_harmless_name_of_one_device_is_in_a_command() {
        let device = |id: &str, name: &str, paired: bool| {
            let mut dev = json!({ "id": id, "name": name, "paired": paired });
            if paired {
                (dev["offers"], dev["features"]) = (json!(["clipboard", "files"]), json!({}));
            }
            dev
        };
        let mut devices = vec![
            device("aaaa1111-1", "Two", true),
            device("bbbb2222-2", "two", true),
        ];
        for (name, is_used) in [
            ("MacBook", true),
            ("My_Phone-2", true),
            ("2nd", true),
            ("two", false),
            ("Stranger", true),
            ("My phone", false),
            ("a`id`", false),
            ("a|sh", false),
            ("a$HOME", false),
            ("a&b", false),
            ("a\\b", false),
            ("--help", false),
            ("-x", false),
            ("_x", false),
            ("Küche", false),
            ("aaaa", false), // another one's ID starts so
            ("aaaa1111-1", false),
            ("dddd4444-4", false),
            ("", false),
        ] {
            devices.truncate(2);
            devices.push(device("cccc3333-3", name, true));
            devices.push(device("dddd4444-4", "Stranger", false));
            let expected = if is_used { name } else { "cccc3333" };
            assert_eq!(handle(&devices, &devices[2]), expected, "{name}");
            let lines = choices(&devices, "cccc3333-3").expect("choices");
            let expected = format!(
                "{name} is paired. It may do nothing yet. Choose:\n  \
                 deskweave allow {expected} clipboard     share copied text and images, both ways\n  \
                 deskweave allow {expected} files         send it files, folders and links, and receive them\n\
                 Several at once: deskweave allow {expected} clipboard files"
            );
            assert_eq!(lines, expected);
        }
        assert_eq!(choices(&devices, "dddd4444-4"), None, "not paired");

        // Another one can have the start of the ID as its name, or in its own ID.
        devices.truncate(2);
        devices.push(device("cccc3333-3", "a b", true));
        for (id, name) in [("eeee5555-5", "CCCC3333"), ("cccc3333-4", "Other")] {
            devices.truncate(3);
            devices.push(device(id, name, true));
            assert_eq!(handle(&devices, &devices[2]), "cccc3333-3", "{id} {name}");
        }
    }

    /// The same rules for the user's own name: it can be any text, and that of another device.
    #[test]
    fn a_label_is_shown_and_accepted_like_a_name() {
        let device = |id: &str, name: &str, label: Value| json!({ "id": id, "name": name, "label": label, "paired": true });
        let mut devices = vec![
            device("aaaa1111-1", "MacBook", Value::Null),
            device("bbbb2222-2", "laptop-4711", json!("Studio")),
        ];
        assert_eq!(shown_name(&devices[0]), "MacBook");
        assert_eq!(shown_name(&devices[1]), "Studio");
        for word in ["studio", "Laptop-4711", "bbbb"] {
            assert_eq!(meant(&devices, "allow", word), [&devices[1]], "{word}");
        }
        assert_eq!(handle(&devices, &devices[1]), "Studio");
        for label in ["macbook", "My Mac", "a`id`", "--help", "aaaa"] {
            devices[1]["label"] = json!(label);
            assert_eq!(handle(&devices, &devices[1]), "bbbb2222", "{label}");
        }
    }

    #[test]
    fn who_may_use_what() {
        let device = |name: &str, offers: &[&str], on: &[&str]| {
            let on = on.iter().map(|id| ((*id).to_owned(), json!("on")));
            json!({ "name": name, "paired": true, "offers": offers, "features": Map::from_iter(on) })
        };
        let list = |locked: &[&str]| {
            let state = |id: &&str| if locked.contains(id) { "locked" } else { "off" };
            let ids = WORDS.iter().flat_map(|w| w.features);
            let mut all: Vec<Value> = ids
                .map(|id| json!({ "id": id, "state": state(id) }))
                .collect();
            all[1]["needs"] = json!(["clipboard"]);
            all.extend(features::global().map(|id| json!({ "id": id, "state": "on" })));
            json!({ "features": all, "choices": [] })
        };
        let words = ["clipboard", "files", "drag", "control", "be-controlled"];
        let both = ["clipboard", "clipboard-images", "kvm-send"];
        let devices = [
            device("Kitchen laptop", &words, &both[..1]),
            device("MacBook", &words, &both),
            json!({ "name": "Stranger", "paired": false }),
        ];
        assert_eq!(
            who_may(&list(&[]), &devices).expect("lines"),
            "clipboard     Kitchen laptop (without clipboard-images), MacBook\n\
             files         (off)\n\
             drag          (off)\n\
             control       MacBook\n\
             be-controlled (off)\n\
             mdns          (on)\n\
             icon          (on)\n\
             Fits none of your devices: notifications"
        );
        // An administrator looks here whether a lock works.
        let mut locked = list(&["clipboard", "files-send", "notifications-receive"]);
        locked["features"][6]["state"] = json!("not-built");
        let locked = who_may(&locked, &devices[..1]).expect("lines");
        assert_eq!(
            locked,
            "clipboard     (locked off)\n\
             files         (off); files-send is locked off\n\
             drag          (off)\n\
             control       (off)\n\
             be-controlled (not built in)\n\
             notifications (locked off)\n\
             mdns          (on)\n\
             icon          (on)"
        );
        let nobody = who_may(&list(&[]), &devices[2..]).expect("lines");
        let lines =
            "mdns          (on)\nicon          (on)\nNo device is paired yet for: clipboard, files";
        assert!(nobody.starts_with(lines), "{nobody}");

        // A name cannot look like a state, and devices with one name can be told apart.
        let mut same = ["locked off", "Twin", "twin"].map(|name| device(name, &words, &both[..2]));
        for (dev, id) in same
            .iter_mut()
            .zip(["aaaa1111-1", "bbbb2222-2", "cccc3333-3"])
        {
            dev["id"] = json!(id);
        }
        let says = who_may(&list(&["files-receive", "files-send"]), &same).expect("lines");
        let lines = "clipboard     locked off, Twin (bbbb2222), twin (cccc3333)\n\
                     files         (locked off)\n";
        assert!(says.starts_with(lines), "{says}");
    }

    #[test]
    fn the_daemon_is_told_which_request_was_seen() {
        let dev = json!({ "id": "aaaa1111", "verification": null });
        let args = |dev: &Value, word: &str| Value::Object(device_args(dev, word));
        assert_eq!(
            args(&dev, "aaaa"),
            json!({ "id": "aaaa1111", "code": null })
        );
        assert_eq!(args(&dev, "aaaa1111"), json!({ "id": "aaaa1111" }));
        assert_eq!(args(&Value::Null, "word"), json!({ "id": "word" }));
    }

    #[test]
    fn a_device_is_found_by_name_id_or_code() {
        let devices = [
            json!({ "id": "aaaa1111", "name": "Living Room", "verification": null }),
            json!({ "id": "aaaa2222", "name": "Phone", "verification": "3C56E01E" }),
            // Took the name and the start of the ID from the code of the phone.
            json!({ "id": "3C56E01E9", "name": "3c56e01e", "verification": "00000000" }),
            json!({ "id": "bbbb3333", "name": "phone", "verification": "" }),
            // Took the ID of another one as its name.
            json!({ "id": "cccc4444", "name": "bbbb3333", "verification": null }),
            json!({ "id": "dddd5555", "name": "Bobs Phone", "verification": null }),
        ];
        for (cmd, word, found) in [
            ("pair", "living room", &["aaaa1111"][..]),
            ("pair", "aaaa1", &["aaaa1111"]),
            ("ping", "aaaa", &["aaaa1111", "aaaa2222"]),
            ("ping", "aaa", &[]),
            ("ping", "aaaa1111", &["aaaa1111"]),
            ("unpair", "PHONE", &["aaaa2222", "bbbb3333"]),
            ("unpair", "", &[]),
            ("unpair", "...", &[]),
            ("ping", "bbbb3333", &["bbbb3333"]),
            ("ping", "bob's phone", &["dddd5555"]),
            ("accept", "3c56e01e", &["aaaa2222"]),
            ("reject", "3C56E01E", &["aaaa2222"]),
            ("accept", "aaaa2222", &["aaaa2222"]),
            ("accept", "Phone", &[]),
            ("accept", "aaaa", &[]),
            ("accept", "", &[]),
        ] {
            let ids: Vec<_> = find(&devices, cmd, word)
                .iter()
                .map(|d| text(d, "id"))
                .collect();
            assert_eq!(ids, found, "{cmd} {word}");
        }
    }
}
