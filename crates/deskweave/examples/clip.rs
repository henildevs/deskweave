// SPDX-License-Identifier: GPL-3.0-only

//! For the try only: the clipboard as the daemon uses it. It ends when its input ends.

use std::cell::Cell;
use std::rc::Rc;

use deskweave::clipboard::{Backend, Tasks};
use tokio::io::AsyncReadExt;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let images = Rc::new(Cell::new((true, 8 << 20)));
            let mut backend = Backend::open(images, Tasks::default());
            println!("ready {}", backend.name());
            let mut stdin = tokio::io::stdin();
            let mut byte = [0];
            loop {
                tokio::select! {
                    _ = stdin.read(&mut byte) => break,
                    change = backend.next_change() => println!(
                        "change text {:?} image {:?}",
                        change.text.map(|t| t.len()),
                        change.image_png.map(|i| i.len())
                    ),
                }
            }
            backend.close().await;
        })
        .await;
}
