//! The default, unframed transport.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, BufReader, ReadBuf};

use super::Stream;

/// An unframed byte transport with buffered reads.
///
/// This is the wire shape Hive calls `TBufferedTransport`. Reads are buffered
/// so the protocol can parse incremental, unframed messages without requiring
/// a length prefix, while writes pass through unchanged.
#[derive(Debug)]
pub struct Buffered<S> {
    inner: BufReader<S>,
}

impl<S: AsyncRead> Buffered<S> {
    /// Wraps `inner` with the default read buffer size.
    pub fn new(inner: S) -> Self {
        Self {
            inner: BufReader::new(inner),
        }
    }

    /// Wraps `inner` with a read buffer of `capacity` bytes.
    pub fn with_capacity(capacity: usize, inner: S) -> Self {
        Self {
            inner: BufReader::with_capacity(capacity, inner),
        }
    }

    /// Returns a shared reference to the underlying stream.
    pub fn get_ref(&self) -> &S {
        self.inner.get_ref()
    }

    /// Returns a mutable reference to the underlying stream.
    pub fn get_mut(&mut self) -> &mut S {
        self.inner.get_mut()
    }

    /// Consumes this transport and returns the underlying stream.
    pub fn into_inner(self) -> S {
        self.inner.into_inner()
    }
}

impl Buffered<Stream> {
    /// Returns whether this idle buffered transport can serve another request.
    ///
    /// Bytes already buffered above the socket mean the next request cannot
    /// start at a clean message boundary, and the underlying socket check
    /// rejects a peer that has already closed the connection.
    pub(crate) fn is_idle_reusable(&mut self) -> bool {
        self.inner.buffer().is_empty() && self.inner.get_mut().is_idle_reusable()
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Buffered<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        // A zero-capacity read completes without touching the inner stream.
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + Unpin> AsyncBufRead for Buffered<S> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        Pin::new(&mut self.get_mut().inner).poll_fill_buf(cx)
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        Pin::new(&mut self.get_mut().inner).consume(amt)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Buffered<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.get_mut().inner.get_mut()).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.get_mut().inner.get_mut()).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.get_mut().inner.get_mut()).poll_shutdown(cx)
    }
}
