// SPDX-License-Identifier: GPL-3.0-only

//! Tasks on this thread. Tokio makes about 2 KB of program for each kind of task, and there are dozens. In a box they are
//! all of the same kind.

use std::pin::Pin;

use tokio::task::JoinHandle;

pub type Boxed<T> = Pin<Box<dyn Future<Output = T>>>;

pub fn boxed<T>(task: impl Future<Output = T> + 'static) -> Boxed<T> {
    Box::pin(task)
}

/// Like `tokio::task::spawn_local`, which is only for what is in such a box already, and for tests.
pub fn spawn<T: 'static>(task: impl Future<Output = T> + 'static) -> JoinHandle<T> {
    tokio::task::spawn_local(boxed(task))
}
