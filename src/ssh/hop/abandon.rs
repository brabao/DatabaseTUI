//! Stopping a handshake whose caller went away. `russh` runs the session,
//! the host key check included, in a task of its own, which outlives the
//! dropped `connect_stream` future: without this, a host key question
//! would stay open and the connection would linger until the server gave
//! up. A [`Handshake`] guard lives in the caller's future; when that is
//! dropped before the handshake finished, the host key check gives up
//! (its question goes away) and the transport fails, so the session task
//! ends and closes the connection.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::watch;

/// The caller's side: `None` while the handshake runs, then whether it was
/// abandoned.
pub(super) struct Handshake {
    tx: watch::Sender<Option<bool>>,
}

impl Handshake {
    /// A guard, and what the session side watches.
    pub(super) fn start() -> (Handshake, watch::Receiver<Option<bool>>) {
        let (tx, rx) = watch::channel(None);
        (Handshake { tx }, rx)
    }

    /// The handshake finished: the session goes on for good.
    pub(super) fn finished(self) {
        self.tx.send_replace(Some(false));
    }
}

impl Drop for Handshake {
    fn drop(&mut self) {
        if self.tx.borrow().is_none() {
            self.tx.send_replace(Some(true));
        }
    }
}

/// Completes when the handshake is abandoned; never once it finished.
pub(super) async fn abandoned(mut rx: watch::Receiver<Option<bool>>) {
    let finished = match rx.wait_for(Option::is_some).await {
        Ok(state) => *state == Some(false),
        // Never happens: the guard always says how it ended.
        Err(_) => false,
    };
    if finished {
        std::future::pending::<()>().await;
    }
}

/// A transport that fails every read and write once its handshake is
/// abandoned.
pub(super) struct Cut<S> {
    inner: S,
    abandoned: Pin<Box<dyn Future<Output = ()> + Send>>,
    cut: bool,
}

impl<S> Cut<S> {
    pub(super) fn new(inner: S, rx: watch::Receiver<Option<bool>>) -> Cut<S> {
        Cut {
            inner,
            abandoned: Box::pin(abandoned(rx)),
            cut: false,
        }
    }

    /// Whether the handshake was abandoned (registers for the wake-up
    /// when not yet).
    fn is_cut(&mut self, cx: &mut Context<'_>) -> bool {
        if !self.cut && self.abandoned.as_mut().poll(cx).is_ready() {
            self.cut = true;
        }
        self.cut
    }
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "handshake abandoned")
}

impl<S: AsyncRead + Unpin> AsyncRead for Cut<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.is_cut(cx) {
            return Poll::Ready(Err(gone()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Cut<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.is_cut(cx) {
            return Poll::Ready(Err(gone()));
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.is_cut(cx) {
            return Poll::Ready(Err(gone()));
        }
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn abandoned_cuts_a_pending_read() {
        let (a, mut b) = tokio::io::duplex(64);
        let (guard, rx) = Handshake::start();
        let mut cut = Cut::new(a, rx);
        b.write_all(b"hi").await.unwrap();
        let mut buf = [0u8; 2];
        cut.read_exact(&mut buf).await.unwrap();
        let reading = tokio::spawn(async move {
            let mut buf = [0u8; 1];
            cut.read(&mut buf).await
        });
        tokio::task::yield_now().await;
        drop(guard);
        let r = tokio::time::timeout(std::time::Duration::from_secs(5), reading)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
        drop(b);
    }

    #[tokio::test]
    async fn finished_never_cuts() {
        let (a, mut b) = tokio::io::duplex(64);
        let (guard, rx) = Handshake::start();
        let mut cut = Cut::new(a, rx.clone());
        guard.finished();
        b.write_all(b"ok").await.unwrap();
        let mut buf = [0u8; 2];
        cut.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ok");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), abandoned(rx))
                .await
                .is_err()
        );
    }
}
