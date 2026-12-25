//! A prepared download is not a completed HTTP response. Record the second
//! stage separately on the host and on the requesting browser's private core.
//! Only count body bytes handed to the server; never claim client persistence.
use super::{push, transfer, Control, Core, Direction, Event, Inner, MAX_ACTIVE};
use serde::Serialize;
use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadKind {
    File,
    Zip,
}

pub struct Delivery {
    sides: [Arc<Inner>; 2],
    id: Uuid,
    token: CancellationToken,
    kind: DownloadKind,
    name: String,
    size: u64,
    sent: u64,
    sampled: Instant,
    finished: bool,
}

impl Core {
    /// Both sides share cancellation and use their regular activity slots.
    /// A busy server must not consume the one-time URL.
    pub fn begin_download(
        &self,
        browser: &Core,
        name: &str,
        size: u64,
        kind: DownloadKind,
    ) -> Option<Delivery> {
        if self._owner.is_none()
            || browser._owner.is_some()
            || !Arc::ptr_eq(&self.inner.download_dir, &browser.inner.download_dir)
        {
            return None;
        }
        let id = Uuid::new_v4();
        let token = browser.inner.closed.child_token();
        let mut host = self.inner.active.lock();
        let mut client = browser.inner.active.lock();
        if token.is_cancelled() || host.len() >= MAX_ACTIVE || client.len() >= MAX_ACTIVE {
            return None;
        }
        for map in [&mut host, &mut client] {
            map.insert(
                id,
                Control {
                    decision: None,
                    cancel: token.clone(),
                },
            );
        }
        for (core, peer, direction) in [
            (self, browser, Direction::Send),
            (browser, self, Direction::Receive),
        ] {
            push(
                &core.inner,
                Event::DownloadStarted {
                    transfer_id: id,
                    peer: peer.name().into(),
                    direction,
                    name: name.to_owned(),
                    size,
                    kind,
                },
            );
        }
        Some(Delivery {
            sides: [self.inner.clone(), browser.inner.clone()],
            id,
            token,
            kind,
            name: name.to_owned(),
            size,
            sent: 0,
            sampled: Instant::now(),
            finished: false,
        })
    }
}
impl Delivery {
    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }
    fn report(&mut self, final_size: bool) {
        // Stored ZIPs include headers and a central directory whose exact
        // lengths only become known at EOF. Use the payload as an estimate.
        let total = if final_size {
            self.sent
        } else {
            self.size.max(self.sent)
        };
        for side in &self.sides {
            push(
                side,
                Event::Progress {
                    transfer_id: self.id,
                    completed: self.sent,
                    total,
                    current_file: self.name.clone(),
                },
            );
        }
        self.sampled = Instant::now();
    }
    pub fn advance(&mut self, count: usize) -> io::Result<()> {
        if self.token.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.sent = self
            .sent
            .checked_add(count as u64)
            .ok_or(io::ErrorKind::InvalidData)?;
        if self.kind == DownloadKind::File && self.sent > self.size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // With Content-Length, the HTTP server need not poll for EOF.
        if self.kind == DownloadKind::File && self.sent == self.size {
            self.complete()?;
        } else if self.sampled.elapsed() >= Duration::from_millis(125) {
            self.report(false);
        }
        Ok(())
    }
    pub fn complete(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        if self.token.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.sent < self.size || (self.sent == 0 && self.kind == DownloadKind::Zip) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.report(true);
        for side in &self.sides {
            transfer::finish(side, self.id, Ok(transfer::Outcome::Done));
        }
        self.finished = true;
        Ok(())
    }
}
impl Drop for Delivery {
    fn drop(&mut self) {
        if !self.finished {
            self.report(false);
            for side in &self.sides {
                let outcome = if self.token.is_cancelled() {
                    Ok(transfer::Outcome::Cancelled(
                        "下载已取消，原链接已失效".into(),
                    ))
                } else {
                    Err(anyhow::anyhow!("下载中断，需重新发送"))
                };
                transfer::finish(side, self.id, outcome);
            }
        }
    }
}
