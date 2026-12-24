// SPDX-License-Identifier: GPL-3.0-only
//! Also for the tests inside of `deskweave` and `deskweave-ui`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes a program that the test starts at once. A child writes it: if this process did, a program that
/// another test starts just then would hold the file open for writing for a moment, and Linux starts no
/// such file ("Text file busy").
pub fn put_program(path: &Path, content: impl AsRef<[u8]>) {
    let mut write = Command::new("sh");
    write
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path);
    let mut write = write.stdin(Stdio::piped()).spawn().expect("sh");
    let mut into = write.stdin.take().expect("a pipe");
    into.write_all(content.as_ref()).expect("written");
    drop(into);
    assert!(write.wait().expect("sh").success());
}
