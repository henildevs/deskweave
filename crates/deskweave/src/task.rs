// SPDX-License-Identifier: GPL-3.0-only

//! Tasks on this thread. Tokio makes about 2 KB of program for each kind of task, and there are dozens. In a box they are
//! all of the same kind.

use std::pin::Pin;
#[cfg(any(feature = "kvm", feature = "screen"))]
use std::time::Instant;

use tokio::task::JoinHandle;

pub type Boxed<T> = Pin<Box<dyn Future<Output = T>>>;

pub fn boxed<T>(task: impl Future<Output = T> + 'static) -> Boxed<T> {
    Box::pin(task)
}

#[expect(clippy::disallowed_methods, reason = "only here, see above")]
pub fn spawn<T: 'static>(task: impl Future<Output = T> + 'static) -> JoinHandle<T> {
    tokio::task::spawn_local(boxed(task))
}

#[cfg(any(feature = "kvm", feature = "screen"))]
pub async fn wait_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}
