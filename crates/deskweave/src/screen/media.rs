// SPDX-License-Identifier: GPL-3.0-only

//! The line to `deskweave-media`, and its end. A program that takes nothing and says nothing holds nothing up here.

use std::rc::Rc;
use std::time::Duration;

use deskweave_core::screen_line::{FromMedia, MAX_LINE, ToMedia};
use log::warn;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use super::Screen;
use super::start::{Process, Started};
use crate::link::{ReadLine, read_line_limited};

/// "Stop" works within a second, whatever the program does, and also on a slow computer.
const TIME_TO_LEAVE: Duration = Duration::from_millis(700);
/// The system ends a process that is killed at once, but not always before the call returns.
const TIME_TO_DIE: Duration = Duration::from_secs(1);
const LOOKS: Duration = Duration::from_millis(10);

/// Dropping it ends the program.
pub struct Media {
    to: UnboundedSender<ToMedia>,
    _ends: oneshot::Sender<()>,
}

impl Media {
    pub fn tell(&self, message: ToMedia) {
        let _ = self.to.send(message);
    }
}

/// Also if nobody waits for its end.
struct Program(Process);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.try_wait();
    }
}

impl Program {
    async fn is_gone(&mut self) {
        while matches!(self.0.try_wait(), Ok(None)) {
            sleep(LOOKS).await;
        }
    }
}

/// Passes on what the program of session `number` says, until one of the two ends it.
pub fn tie(screen: &Rc<Screen>, number: u64, started: Started) -> (Media, JoinHandle<()>) {
    let (to, told) = unbounded_channel();
    let (ends, end) = oneshot::channel::<()>();
    let screen = Rc::clone(screen);
    let task = crate::task::spawn(async move {
        let mut program = Program(started.process);
        let (read, mut write) = tokio::io::split(started.line);
        // The session is over with it, and that wakes `end`.
        let mut hears = std::pin::pin!(async {
            let why = hear(&screen, number, read).await;
            screen.on_media(number, FromMedia::Ended { why });
            std::future::pending::<()>().await;
        });
        tokio::select! {
            () = &mut hears => {}
            () = tell(told, &mut write) => {}
            _ = end => {}
        }
        let leaves = async {
            // Its last line may be cut off. Then it ends for that.
            let _ = write_line(&mut write, &ToMedia::Stop).await;
            program.is_gone().await;
        };
        if timeout(TIME_TO_LEAVE, leaves).await.is_err() {
            warn!("screen: the program with the picture does not end by itself");
            let _ = program.0.kill();
            let _ = timeout(TIME_TO_DIE, program.is_gone()).await;
        }
        // Its last word can still be on the line. Until here nobody begins anyway.
        let _ = timeout(LOOKS, hears).await;
        screen.program_gone(number);
    });
    (Media { to, _ends: ends }, task)
}

/// Why it is over.
async fn hear(screen: &Rc<Screen>, number: u64, read: impl AsyncRead + Unpin) -> String {
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        let message = match read_line_limited(&mut reader, &mut line, MAX_LINE).await {
            Ok(ReadLine::Line(line)) => FromMedia::read(&line),
            Ok(ReadLine::Eof | ReadLine::TooLarge) | Err(_) => None,
        };
        match message {
            Some(FromMedia::Ended { why }) => return why,
            Some(message) => screen.on_media(number, message),
            None => return "broken".to_owned(),
        }
    }
}

async fn tell(mut told: UnboundedReceiver<ToMedia>, write: &mut (impl AsyncWrite + Unpin)) {
    while let Some(message) = told.recv().await {
        if write_line(write, &message).await.is_err() {
            break;
        }
    }
    // The end of the program is heard on the line.
    std::future::pending().await
}

async fn write_line(
    write: &mut (impl AsyncWrite + Unpin),
    message: &ToMedia,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message).expect("only text and numbers");
    line.push(b'\n');
    write.write_all(&line).await?;
    write.flush().await
}
