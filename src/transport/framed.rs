//! The four-byte length prefixed transport.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, ReadBuf};

use crate::error::{ConfigError, Error};

use super::Stream;

/// The size of every read from the underlying stream while inside a frame.
const READ_CHUNK_SIZE: usize = 8 * 1024;

/// The largest frame the signed four-byte length prefix can describe.
const MAX_WIRE_FRAME_SIZE: usize = i32::MAX as usize;

/// A length-prefixed byte transport.
///
/// This is the wire shape Hive calls `TFramedTransport`. Apache Thrift uses a
/// **signed** four-byte big-endian length:
///
/// - Writes are buffered until [`AsyncWrite::poll_flush`] emits the length
///   followed by the buffered payload as one frame, so a message that is built
///   from several writes is still a single frame. The payload may not exceed
///   [`Framed::max_frame_size`], which is capped at `i32::MAX` by the wire
///   format.
/// - Reads expose only the payload of the current frame; the length prefix is
///   consumed internally. Negative, zero and oversized lengths are rejected
///   before any payload is read or allocated.
///
/// A clean EOF before a new length prefix is a normal end of stream. EOF in
/// the middle of a length prefix or a payload is reported as
/// [`io::ErrorKind::UnexpectedEof`] because the frame is truncated.
///
/// Direct [`AsyncRead`]/[`AsyncBufRead`] access walks from one frame into the
/// next. An RPC reply **must** be read through [`Framed::next_frame`], which
/// returns a [`FrameReader`] bounded to exactly one frame. `is_frame_exhausted`
/// is a diagnostic for that reader and is not sufficient by itself to prevent
/// a decoder from crossing into the next frame.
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
    /// Reading the frame payload; `remaining` bytes are still on the wire.
    Body { remaining: usize },
    /// A clean EOF was observed between frames.
    Eof,
}

#[derive(Debug, Clone, Copy)]
enum HeaderRead {
    /// A complete frame length prefix was read.
    Frame(usize),
    /// A clean EOF arrived before the next frame started.
    Eof,
}

impl<S> Framed<S> {
    /// Wraps `inner`, rejecting frames larger than `max_frame_size`.
    ///
    /// Values larger than [`i32::MAX`] are clamped to the wire limit. Smaller
    /// values stay effective and are reported by [`Framed::max_frame_size`].
    pub fn new(inner: S, max_frame_size: usize) -> Result<Self, Error> {
        if max_frame_size == 0 {
            return Err(Error::from(ConfigError::ZeroMaxFrameSize));
        }
        Ok(Self {
            inner,
            max_frame_size: max_frame_size.min(MAX_WIRE_FRAME_SIZE),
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

    /// Returns whether no bytes of a frame remain unconsumed.
    ///
    /// It is `true` between frames and after a completed frame, and `false`
    /// while a frame is partially read, its length prefix is still being read,
    /// or the stream has ended inside a truncated frame. This is a diagnostic
    /// helper: [`Framed::next_frame`] is the mechanism that keeps a reply from
    /// crossing into the next frame.
    pub fn is_frame_exhausted(&self) -> bool {
        self.read_pos >= self.read_buf.len()
            && matches!(
                self.read,
                FrameReadState::Header { filled: 0, .. } | FrameReadState::Eof
            )
    }

    /// Starts the next frame and returns a reader bounded to it.
    ///
    /// Returns `Ok(None)` on a clean EOF between frames. The returned
    /// [`FrameReader`] yields EOF once the frame payload is exhausted and never
    /// reads into the following frame.
    ///
    /// If the previous frame was not fully consumed, the frame boundaries can
    /// no longer be trusted and this returns [`io::ErrorKind::InvalidData`];
    /// the connection should be discarded.
    ///
    /// Dropping the returned future while a length prefix is partially read is
    /// safe: the state is kept and a later call resumes from the same point.
    pub async fn next_frame(&mut self) -> io::Result<Option<FrameReader<'_, S>>>
    where
        S: AsyncRead + Unpin,
    {
        match std::future::poll_fn(|cx| self.poll_next_frame(cx)).await? {
            Some(frame_len) => Ok(Some(FrameReader {
                framed: self,
                frame_len,
                remaining: frame_len,
            })),
            None => Ok(None),
        }
    }

    fn poll_next_frame(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<usize>>>
    where
        S: AsyncRead + Unpin,
    {
        if self.has_unconsumed_frame() {
            return Poll::Ready(Err(invalid_data(
                "the previous frame was not fully consumed",
            )));
        }
        match self.poll_read_header(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
            Poll::Ready(Ok(HeaderRead::Eof)) => Poll::Ready(Ok(None)),
            Poll::Ready(Ok(HeaderRead::Frame(len))) => {
                self.read = FrameReadState::Body { remaining: len };
                Poll::Ready(Ok(Some(len)))
            }
        }
    }

    /// Returns whether a started frame still has bytes that were not consumed.
    fn has_unconsumed_frame(&self) -> bool {
        self.read_pos < self.read_buf.len() || matches!(self.read, FrameReadState::Body { .. })
    }

    /// Drives the length prefix to completion without reading the payload.
    fn poll_read_header(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<HeaderRead>>
    where
        S: AsyncRead + Unpin,
    {
        loop {
            let (mut header, mut filled) = match self.read {
                FrameReadState::Header { header, filled } => (header, filled),
                FrameReadState::Body { .. } => {
                    return Poll::Ready(Err(invalid_data("a frame body is already in progress")));
                }
                FrameReadState::Eof => return Poll::Ready(Ok(HeaderRead::Eof)),
            };

            if filled < header.len() {
                let mut buf = ReadBuf::new(&mut header[filled..]);
                let ready = match Pin::new(&mut self.inner).poll_read(cx, &mut buf) {
                    Poll::Pending => None,
                    Poll::Ready(result) => Some(result),
                };
                let read = buf.filled().len();
                filled += read;
                self.read = FrameReadState::Header { header, filled };

                match ready {
                    None => return Poll::Pending,
                    Some(Err(err)) => return Poll::Ready(Err(err)),
                    Some(Ok(())) => {}
                }
                if read == 0 {
                    if filled == 0 {
                        self.read = FrameReadState::Eof;
                        return Poll::Ready(Ok(HeaderRead::Eof));
                    }
                    return Poll::Ready(Err(unexpected_eof(
                        "connection closed while reading a frame length",
                    )));
                }
                if filled < header.len() {
                    continue;
                }
            }

            let length = i32::from_be_bytes(header);
            if length <= 0 {
                return Poll::Ready(Err(invalid_data(format!(
                    "invalid frame length {length}; Apache Thrift frame lengths are positive i32 values"
                ))));
            }
            let length = length as usize;
            if length > self.max_frame_size {
                return Poll::Ready(Err(invalid_data(format!(
                    "frame of {length} bytes exceeds the configured maximum of {} bytes",
                    self.max_frame_size
                ))));
            }
            return Poll::Ready(Ok(HeaderRead::Frame(length)));
        }
    }
}

impl Framed<Stream> {
    /// Returns whether this idle framed transport can serve another request.
    ///
    /// A partially read frame, an unfinished write, or a socket that the peer
    /// already closed all make the connection unsafe to reuse.
    pub(crate) fn is_idle_reusable(&mut self) -> bool {
        self.is_frame_exhausted()
            && self.write_buf.is_empty()
            && self.flush_buf.is_empty()
            && self.inner.is_idle_reusable()
    }
}

/// A reader bounded to the payload of exactly one frame.
///
/// Created by [`Framed::next_frame`]. It implements [`AsyncRead`] and
/// [`AsyncBufRead`] over the current frame and yields EOF once the payload is
/// exhausted; it cannot consume bytes from the following frame.
///
/// If the reader is dropped before [`FrameReader::remaining`] reaches zero,
/// the frame is considered poisoned and [`Framed::next_frame`] returns
/// [`io::ErrorKind::InvalidData`] for the next call.
#[derive(Debug)]
pub struct FrameReader<'a, S> {
    framed: &'a mut Framed<S>,
    /// Total payload length of the frame, excluding the length prefix.
    frame_len: usize,
    /// Payload bytes not yet consumed.
    remaining: usize,
}

impl<S> FrameReader<'_, S> {
    /// Returns the frame payload length, excluding the four-byte prefix.
    ///
    /// This is the length the wire decoder must be given for this frame. It is
    /// stable for the lifetime of the reader.
    pub fn frame_len(&self) -> usize {
        self.frame_len
    }

    /// Returns the number of payload bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.remaining
    }

    /// Returns whether the frame payload has been fully consumed.
    pub fn is_exhausted(&self) -> bool {
        self.remaining == 0
    }
}

impl<S: AsyncRead + Unpin> AsyncBufRead for FrameReader<'_, S> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        if this.remaining == 0 {
            return Poll::Ready(Ok(&[]));
        }
        let available = match Pin::new(&mut *this.framed).poll_fill_buf(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
            Poll::Ready(Ok(available)) => available,
        };
        let limit = available.len().min(this.remaining);
        Poll::Ready(Ok(&available[..limit]))
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        let this = self.get_mut();
        assert!(
            amt <= this.remaining,
            "consume called with more bytes than remain in the frame"
        );
        this.remaining -= amt;
        Pin::new(&mut *this.framed).consume(amt);
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for FrameReader<'_, S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let filled = {
            let available = match Pin::new(&mut *this).poll_fill_buf(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Ready(Ok(available)) => available,
            };
            if available.is_empty() {
                return Poll::Ready(Ok(()));
            }
            let n = available.len().min(buf.remaining());
            buf.put_slice(&available[..n]);
            n
        };
        Pin::new(&mut *this).consume(filled);
        Poll::Ready(Ok(()))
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
                FrameReadState::Eof => return Poll::Ready(Ok(&[])),
                FrameReadState::Header { .. } => match this.poll_read_header(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                    Poll::Ready(Ok(HeaderRead::Eof)) => return Poll::Ready(Ok(&[])),
                    Poll::Ready(Ok(HeaderRead::Frame(len))) => {
                        this.read = FrameReadState::Body { remaining: len };
                    }
                },
                FrameReadState::Body { remaining } => {
                    let mut chunk = [0u8; READ_CHUNK_SIZE];
                    let capacity = remaining.min(READ_CHUNK_SIZE);
                    let mut buf = ReadBuf::new(&mut chunk[..capacity]);
                    let ready = match Pin::new(&mut this.inner).poll_read(cx, &mut buf) {
                        Poll::Pending => None,
                        Poll::Ready(result) => Some(result),
                    };
                    let read = buf.filled().len();
                    match ready {
                        None => return Poll::Pending,
                        Some(Err(err)) => return Poll::Ready(Err(err)),
                        Some(Ok(())) => {}
                    }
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
        // A zero-capacity read completes without touching the inner stream or
        // starting a frame.
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let filled = {
            let available = match Pin::new(&mut *this).poll_fill_buf(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Ready(Ok(available)) => available,
            };
            if available.is_empty() {
                return Poll::Ready(Ok(()));
            }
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
                let len = this.write_buf.len() as i32;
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
