//! The one queue to the server. A task of its own writes it, so the session goes on reading
//! (and answering the app) while a large paste waits for the server to take it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ironrdp_cliprdr::backend::ClipboardMessage;
use ironrdp_cliprdr::pdu::{FileContentsResponse, OwnedFormatDataResponse};
use lang::trs;
use tokio::io::{AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

pub struct Outbox {
    frames: Option<mpsc::UnboundedSender<Vec<u8>>>,
    /// Bytes not written yet.
    queued: Arc<AtomicUsize>,
    /// With this much waiting, no more clipboard contents are taken.
    limit: usize,
    /// Aborted when dropped: a stuck write must not keep the old connection open.
    writer: JoinSet<io::Error>,
}

impl Outbox {
    pub fn new(mut stream: impl AsyncWrite + Send + Unpin + 'static, limit: usize) -> Self {
        let (frames, mut waiting) = mpsc::unbounded_channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let left = Arc::clone(&queued);
        let mut writer = JoinSet::new();
        writer.spawn(async move {
            while let Some(frame) = waiting.recv().await {
                let written = async {
                    stream.write_all(&frame).await?;
                    stream.flush().await
                };
                if let Err(e) = written.await {
                    return e;
                }
                left.fetch_sub(frame.len(), Ordering::Relaxed);
            }
            // Only after `finish`.
            io::ErrorKind::BrokenPipe.into()
        });
        Self {
            frames: Some(frames),
            queued,
            limit,
            writer,
        }
    }

    /// Never waits. Input and protocol answers are always taken, so no release of a key or a
    /// button is lost; only a server that sends on and takes nothing gets to the error.
    pub fn push(&self, frame: Vec<u8>) -> io::Result<()> {
        // Above a whole clipboard bitmap (`limit`) queued behind another and its headers.
        if self.queued.load(Ordering::Relaxed) > self.limit.saturating_mul(3) {
            return Err(io::Error::other(trs!(
                "serwer przestał odbierać dane",
                "the server stopped taking data"
            )));
        }
        self.queued.fetch_add(frame.len(), Ordering::Relaxed);
        self.frames
            .as_ref()
            .and_then(|f| f.send(frame).ok())
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    /// Clipboard contents for the server, or a refusal of them while too much waits.
    pub fn bounded(&self, message: ClipboardMessage) -> ClipboardMessage {
        use ClipboardMessage as M;
        if self.queued.load(Ordering::Relaxed) < self.limit {
            return message;
        }
        match message {
            M::SendFormatData(_) => M::SendFormatData(OwnedFormatDataResponse::new_error()),
            M::SendFileContentsResponse(r) => {
                M::SendFileContentsResponse(FileContentsResponse::new_error(r.stream_id()))
            }
            other => other,
        }
    }

    /// The write that failed. Waits for one; cancel safe.
    pub async fn failed(&mut self) -> io::Error {
        match self.writer.join_next().await {
            Some(Ok(e)) => e,
            Some(Err(e)) => io::Error::other(e),
            None => io::ErrorKind::BrokenPipe.into(),
        }
    }

    /// Writes out what waits, for at most `wait`.
    pub async fn finish(mut self, wait: Duration) {
        self.frames = None;
        let _ = tokio::time::timeout(wait, self.writer.join_next()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    #[tokio::test]
    async fn a_server_that_does_not_read_stops_nothing_but_bulk() {
        let (near, mut far) = tokio::io::duplex(64);
        let outbox = Outbox::new(near, 1000);
        let data =
            || ClipboardMessage::SendFormatData(OwnedFormatDataResponse::new_data(vec![1; 10]));
        let refused = |m| matches!(m, ClipboardMessage::SendFormatData(r) if r.is_error());
        assert!(!refused(outbox.bounded(data())));
        // A large paste, then a release: both are taken at once, in order.
        outbox.push(vec![1; 2000]).unwrap();
        outbox.push(vec![2; 3]).unwrap();
        assert!(refused(outbox.bounded(data())));
        let mut got = vec![0; 2003];
        far.read_exact(&mut got).await.unwrap();
        assert_eq!(got[1999..], [1, 2, 2, 2]);
        // Never read again: the queue has a ceiling.
        assert!((0..10).any(|_| outbox.push(vec![0; 1000]).is_err()));
    }
}
