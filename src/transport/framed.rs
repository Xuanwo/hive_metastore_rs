//! The four-byte length prefixed transport.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, ReadBuf};

use crate::error::{ConfigError, Error};

/// The size of every read from the underlying stream while inside a frame.
const READ_CHUNK_SIZE: usize = 8 * 1024;

/// A length-prefixed byte transport.
///
/// This is the wire shape Hive calls `TFramedTransport`:
///
/// - Writes are buffered until [`AsyncWrite::poll_flush`] emits a four-byte
///   big-endian length followed by the buffered payload as one frame, so a
///   message that is built from several writes is still a single frame.
/// - Reads expose only the payload of the current frame; the length prefix is
///   consumed internally. The next frame starts after the current payload has
///   been fully consumed.
///
/// The maximum frame size protects against absurd length prefixes being acted
/// on. A frame with a zero length is rejected, since no Thrift message is
/// empty.
#[derive(Debug)]
pub struct Framed<S> {
    inner: S,
    max_frame_size: usize,
    read: FrameReadState,
    /// Payload bytes of the current frame that were read from the wire.
    read_buf: Vec<u8>,
    /// Consumed prefix of `read_buf`.
    read_pos: usize,
    /// Payload of the frame that is still being accumulated by writes.
    write_buf: Vec<u8>,
    /// The frame currently being written: `write_buf` prefixed with its
    /// length, or empty when no frame is in flight.
    flush_buf: Vec<u8>,
    /// Bytes of `flush_buf` already written to the inner stream.
    flush_pos: usize,
}

#[derive(Debug, Clone, Copy)]
enum FrameReadState {
    /// Reading the four-byte frame length.
    Header { header: [u8; 4], filled: usize },
    /// Reading the frame payload.
    Body { remaining: usize },
}

impl<S> Framed<S> {
    /// Wraps `inner`, rejecting frames larger than `max_frame_size`.
    ///
    /// Values larger than the four-byte length prefix can describe are
    /// clamped to `u32::MAX`.
    pub fn new(inner: S, max_frame_size: usize) -> Result<Self, Error> {
        if max_frame_size == 0 {
            return Err(Error::Config(ConfigError::ZeroMaxFrameSize));
        }
        Ok(Self {
            inner,
            max_frame_size: max_frame_size.min(u32::MAX as usize),
            read: FrameReadState::Header {
                header: [0; 4],
                filled: 0,
            },
            read_buf: Vec::new(),
            read_pos: 0,
            write_buf: Vec::new(),
            flush_buf: Vec::new(),
            flush_pos: 0,
        })
    }

    /// Returns the effective maximum frame size.
    pub fn max_frame_size(&self) -> usize {
        self.max_frame_size
    }

    /// Returns a shared reference to the underlying stream.
    pub fn get_ref(&self) -> &S {
        &self.inner
    }

    /// Returns a mutable reference to the underlying stream.
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    /// Consumes this transport and returns the underlying stream.
    pub fn into_inner(self) -> S {
        self.inner
    }

    /// Returns whether every byte of the current frame has been consumed.
    ///
    /// It is `true` before the next frame starts and after a completed frame,
    /// and `false` while a frame is partially read or its length prefix is
    /// still being read.
    pub fn is_frame_exhausted(&self) -> bool {
        self.read_pos >= self.read_buf.len()
            && matches!(self.read, FrameReadState::Header { filled: 0, .. })
    }
}

impl<S: AsyncRead + Unpin> AsyncBufRead for Framed<S> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        loop {
            if this.read_pos < this.read_buf.len() {
                return Poll::Ready(Ok(&this.read_buf[this.read_pos..]));
            }
            this.read_buf.clear();
            this.read_pos = 0;

            match this.read {
                FrameReadState::Header {
                    mut header,
                    mut filled,
                } => {
                    let mut buf = ReadBuf::new(&mut header[filled..]);
                    match Pin::new(&mut this.inner).poll_read(cx, &mut buf) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                        Poll::Ready(Ok(())) => {
                            let read = buf.filled().len();
                            if read == 0 {
                                return Poll::Ready(Err(unexpected_eof(
                                    "connection closed while reading a frame length",
                                )));
                            }
                            filled += read;
                            if filled < header.len() {
                                this.read = FrameReadState::Header { header, filled };
                                continue;
                            }

                            let len = u32::from_be_bytes(header) as usize;
                            if len == 0 {
                                return Poll::Ready(Err(invalid_data("received an empty frame")));
                            }
                            if len > this.max_frame_size {
                                return Poll::Ready(Err(invalid_data(format!(
                                    "frame of {len} bytes exceeds the configured maximum of {} bytes",
                                    this.max_frame_size
                                ))));
                            }
                            this.read = FrameReadState::Body { remaining: len };
                        }
                    }
                }
                FrameReadState::Body { remaining } => {
                    let mut chunk = [0u8; READ_CHUNK_SIZE];
                    let capacity = remaining.min(READ_CHUNK_SIZE);
                    let mut buf = ReadBuf::new(&mut chunk[..capacity]);
                    match Pin::new(&mut this.inner).poll_read(cx, &mut buf) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                        Poll::Ready(Ok(())) => {
                            let read = buf.filled().len();
                            if read == 0 {
                                return Poll::Ready(Err(unexpected_eof(
                                    "connection closed before the frame was complete",
                                )));
                            }
                            this.read_buf.extend_from_slice(&chunk[..read]);
                            let remaining = remaining - read;
                            this.read = if remaining == 0 {
                                FrameReadState::Header {
                                    header: [0; 4],
                                    filled: 0,
                                }
                            } else {
                                FrameReadState::Body { remaining }
                            };
                        }
                    }
                }
            }
        }
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        let this = self.get_mut();
        assert!(
            this.read_pos + amt <= this.read_buf.len(),
            "consume called with more bytes than are buffered"
        );
        this.read_pos += amt;
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Framed<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let filled = {
            let available = match Pin::new(&mut *this).poll_fill_buf(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Ready(Ok(available)) => available,
            };
            let n = available.len().min(buf.remaining());
            buf.put_slice(&available[..n]);
            n
        };
        Pin::new(&mut *this).consume(filled);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Framed<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let len = match this.write_buf.len().checked_add(buf.len()) {
            Some(len) => len,
            None => {
                return Poll::Ready(Err(invalid_data(
                    "frame exceeds the configured maximum size",
                )));
            }
        };
        if len > this.max_frame_size {
            return Poll::Ready(Err(invalid_data(format!(
                "frame of {len} bytes exceeds the configured maximum of {} bytes",
                this.max_frame_size
            ))));
        }
        this.write_buf.extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();

        // Drain every complete frame that is pending, including payloads that
        // arrived while a previous frame was still being written.
        loop {
            if this.flush_buf.is_empty() && this.write_buf.is_empty() {
                break;
            }
            if this.flush_buf.is_empty() {
                let len = this.write_buf.len() as u32;
                this.flush_buf.reserve(4 + this.write_buf.len());
                this.flush_buf.extend_from_slice(&len.to_be_bytes());
                this.flush_buf.append(&mut this.write_buf);
                this.flush_pos = 0;
            }

            while this.flush_pos < this.flush_buf.len() {
                let written = match Pin::new(&mut this.inner)
                    .poll_write(cx, &this.flush_buf[this.flush_pos..])
                {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                    Poll::Ready(Ok(0)) => {
                        return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                    }
                    Poll::Ready(Ok(written)) => written,
                };
                this.flush_pos += written;
            }
            this.flush_buf.clear();
            this.flush_pos = 0;
        }

        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut *this).poll_flush(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
            Poll::Ready(Ok(())) => {}
        }
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

fn unexpected_eof(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, message)
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
