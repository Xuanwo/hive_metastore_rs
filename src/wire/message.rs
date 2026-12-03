#[cfg(test)]
use tokio::io::AsyncWrite;
use tokio::io::{AsyncBufRead, AsyncReadExt};

use super::budget::AllocationBudget;
use super::config::WireConfig;
use super::error::{ApplicationExceptionKind, WireError};
use super::reader::WireReader;
use super::types::{MessageType, WireType};
use super::value::ThriftValue;
use super::writer::TBinaryEncoder;
#[cfg(test)]
use super::writer::TBinaryWriter;

/// A decoded Thrift message header.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MessageHeader {
    pub(crate) method: String,
    pub(crate) message_type: MessageType,
    pub(crate) seqid: i32,
}

/// The two successful shapes of a service response.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Reply<T, E> {
    Success(T),
    Declared(E),
}

/// A generated service result struct.
pub(crate) trait ThriftResult: ThriftValue {
    type Success;
    type Declared;

    /// Convert a non-empty result into a success or a declared exception.
    ///
    /// `None` means the result struct was present but had no success value and
    /// no declared exception. The response reader turns that into
    /// `MISSING_RESULT` for non-void methods, and into `UnrecognizedResult`
    /// when the result retained only unknown fields; that case is a protocol
    /// error because the outcome is unknown rather than proven missing. A void
    /// result with no fields at all is success.
    fn into_outcome(self) -> Option<Result<Self::Success, Self::Declared>>;

    /// Returns `true` when decoding retained fields the client does not know.
    fn has_unknown_fields(&self) -> bool;
}

/// `TApplicationException`, the exception carried by an `EXCEPTION` message.
#[derive(Clone, Debug, Eq, PartialEq)]
struct ApplicationException {
    kind: ApplicationExceptionKind,
    message: String,
}

impl ThriftValue for ApplicationException {
    const WIRE_TYPE: WireType = WireType::Struct;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.enter_struct()?;
        encoder.field_begin(WireType::String, 1)?;
        encoder.write_string(&self.message)?;
        encoder.field_begin(WireType::I32, 2)?;
        encoder.write_i32(self.kind.as_i32())?;
        encoder.field_stop()?;
        encoder.leave_struct();
        Ok(())
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        let mut message = None;
        let mut kind = None;
        reader.enter_struct()?;
        loop {
            let Some(field) = reader.read_field_begin().await? else {
                break;
            };
            match field.id {
                1 if field.ty == WireType::String => {
                    let start = reader.begin_field()?;
                    message = Some(reader.read_string().await?);
                    reader.end_field(start)?;
                }
                2 if field.ty == WireType::I32 => {
                    let start = reader.begin_field()?;
                    kind = Some(reader.read_i32().await?);
                    reader.end_field(start)?;
                }
                _ => {
                    let start = reader.begin_field()?;
                    reader.skip_value(field.ty).await?;
                    reader.end_field(start)?;
                }
            }
        }
        reader.leave_struct();
        Ok(Self {
            kind: kind.map_or(
                ApplicationExceptionKind::Unknown,
                ApplicationExceptionKind::from_i32,
            ),
            message: message.unwrap_or_default(),
        })
    }
}

#[cfg(test)]
/// Read one request from a framed payload.
///
/// The caller must have consumed the 4-byte frame header and positioned the
/// reader at the start of the payload. `frame_len` is the payload length, not
/// including the prefix. The payload is read into a bounded buffer first, so
/// the decoder cannot consume bytes from a following frame even when the
/// transport's buffered reads run ahead.
pub(crate) async fn read_request_framed<R, Args>(
    reader: &mut R,
    config: WireConfig,
    frame_len: usize,
) -> Result<(MessageHeader, Args), WireError>
where
    R: AsyncBufRead + Send + Unpin,
    Args: ThriftValue,
{
    let payload = read_frame_payload(reader, config, frame_len).await?;
    read_request_payload(&payload, config).await
}

#[cfg(test)]
/// Decode one request from an already-read frame payload.
///
/// `payload` must be exactly the frame payload, without the 4-byte length
/// prefix. This entry point avoids a second copy when the transport already
/// owns the payload buffer.
pub(crate) async fn read_request_payload<Args>(
    payload: &[u8],
    config: WireConfig,
) -> Result<(MessageHeader, Args), WireError>
where
    Args: ThriftValue,
{
    let config = frame_config(config, payload.len())?;
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = payload;
    let mut parser = WireReader::new(&mut input, config, &budget);
    let header = parser.read_message_begin().await?;
    let args = decode_request_args(&mut parser, header.message_type).await?;
    ensure_exact(payload.len(), parser.bytes_read())?;
    Ok((header, args))
}

/// Read and validate one response from a framed payload.
///
/// The caller must have consumed the 4-byte frame header and positioned the
/// reader at the start of the payload. `frame_len` is the payload length, not
/// including the prefix. The payload is read into a bounded buffer first, so
/// the decoder cannot consume bytes from a following frame even when the
/// transport's buffered reads run ahead.
pub(crate) async fn read_response_framed<R, Res>(
    reader: &mut R,
    config: WireConfig,
    method: &str,
    seqid: i32,
    frame_len: usize,
) -> Result<Reply<Res::Success, Res::Declared>, WireError>
where
    R: AsyncBufRead + Send + Unpin,
    Res: ThriftResult,
{
    let payload = read_frame_payload(reader, config, frame_len).await?;
    read_response_payload::<Res>(&payload, config, method, seqid).await
}

/// Decode one response from an already-read frame payload.
///
/// `payload` must be exactly the frame payload, without the 4-byte length
/// prefix. A fully decoded reply, including an application exception or a
/// `MISSING_RESULT` outcome, must consume the whole payload before it is
/// exposed. Parse, I/O, and budget errors are returned unchanged.
pub(crate) async fn read_response_payload<Res>(
    payload: &[u8],
    config: WireConfig,
    method: &str,
    seqid: i32,
) -> Result<Reply<Res::Success, Res::Declared>, WireError>
where
    Res: ThriftResult,
{
    let config = frame_config(config, payload.len())?;
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = payload;
    let mut parser = WireReader::new(&mut input, config, &budget);
    let header = parser.read_message_begin().await?;
    let header = validate_identity(header, method, seqid)?;
    let MessageHeader {
        method: decoded_method,
        message_type,
        ..
    } = header;
    let result =
        decode_response_body::<&[u8], Res>(&mut parser, decoded_method, message_type).await;
    if is_semantic_outcome(&result) {
        ensure_exact(payload.len(), parser.bytes_read())?;
    }
    result
}

fn is_semantic_outcome<T, E>(result: &Result<Reply<T, E>, WireError>) -> bool {
    matches!(
        result,
        Ok(_) | Err(WireError::ApplicationException { .. }) | Err(WireError::MissingResult { .. })
    )
}

fn ensure_exact(expected: usize, actual: usize) -> Result<(), WireError> {
    if actual == expected {
        Ok(())
    } else {
        Err(WireError::FrameBoundaryViolation { expected, actual })
    }
}

async fn read_frame_payload<R>(
    reader: &mut R,
    config: WireConfig,
    frame_len: usize,
) -> Result<Vec<u8>, WireError>
where
    R: AsyncBufRead + Send + Unpin,
{
    if frame_len > config.max_message_bytes {
        return Err(WireError::MessageBytesLimitExceeded {
            limit: config.max_message_bytes,
        });
    }
    if frame_len > config.max_allocated_bytes {
        return Err(WireError::AllocationLimitExceeded {
            limit: config.max_allocated_bytes,
        });
    }
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(frame_len)
        .map_err(|_| WireError::AllocationFailed {
            what: "frame payload",
            size: frame_len,
        })?;
    payload.resize(frame_len, 0);
    reader.read_exact(&mut payload).await?;
    Ok(payload)
}

fn frame_config(mut config: WireConfig, frame_len: usize) -> Result<WireConfig, WireError> {
    if frame_len > config.max_message_bytes {
        return Err(WireError::MessageBytesLimitExceeded {
            limit: config.max_message_bytes,
        });
    }
    if frame_len > config.max_allocated_bytes {
        return Err(WireError::AllocationLimitExceeded {
            limit: config.max_allocated_bytes,
        });
    }
    config.max_message_bytes = frame_len;
    // The frame payload itself is already allocated; the decoder's remaining
    // allocation budget must account for it.
    config.max_allocated_bytes = config.max_allocated_bytes.saturating_sub(frame_len);
    Ok(config)
}

#[cfg(test)]
/// Read a service request from an unframed stream.
///
/// The caller receives the header so it can dispatch on the method name. Both
/// `CALL` and `ONEWAY` messages are accepted; the latter carries no response.
pub(crate) async fn read_request<R, Args>(
    reader: &mut R,
    config: WireConfig,
) -> Result<(MessageHeader, Args), WireError>
where
    R: AsyncBufRead + Send + Unpin,
    Args: ThriftValue,
{
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut parser = WireReader::new(reader, config, &budget);
    let header = parser.read_message_begin().await?;
    let args = decode_request_args(&mut parser, header.message_type).await?;
    Ok((header, args))
}

#[cfg(test)]
async fn decode_request_args<R, Args>(
    parser: &mut WireReader<'_, R>,
    message_type: MessageType,
) -> Result<Args, WireError>
where
    R: AsyncBufRead + Send + Unpin,
    Args: ThriftValue,
{
    match message_type {
        MessageType::Call | MessageType::Oneway => Args::decode(parser).await,
        actual => Err(WireError::UnexpectedMessageType {
            expected: "CALL or ONEWAY",
            actual,
        }),
    }
}

#[cfg(test)]
/// Write a service request. `oneway` selects the `ONEWAY` message type.
pub(crate) async fn write_request<W, Args>(
    writer: &mut W,
    config: WireConfig,
    method: &str,
    seqid: i32,
    oneway: bool,
    args: &Args,
) -> Result<(), WireError>
where
    W: AsyncWrite + Unpin,
    Args: ThriftValue,
{
    let message_type = if oneway {
        MessageType::Oneway
    } else {
        MessageType::Call
    };
    TBinaryWriter::new(writer, config)
        .write_message(method, message_type, seqid, args)
        .await
}

/// Read and validate a service response.
///
/// The envelope is checked before the body is decoded: method name, sequence
/// id, and message type must all match the request. An `EXCEPTION` message is
/// returned as [`WireError::ApplicationException`]. A `REPLY` with no success
/// value and no declared exception is `MISSING_RESULT` for non-void methods.
pub(crate) async fn read_response<R, Res>(
    reader: &mut R,
    config: WireConfig,
    method: &str,
    seqid: i32,
) -> Result<Reply<Res::Success, Res::Declared>, WireError>
where
    R: AsyncBufRead + Send + Unpin,
    Res: ThriftResult,
{
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut parser = WireReader::new(reader, config, &budget);
    let header = parser.read_message_begin().await?;
    let header = validate_identity(header, method, seqid)?;
    let MessageHeader {
        method: decoded_method,
        message_type,
        ..
    } = header;
    decode_response_body::<R, Res>(&mut parser, decoded_method, message_type).await
}

fn validate_identity(
    header: MessageHeader,
    method: &str,
    seqid: i32,
) -> Result<MessageHeader, WireError> {
    if header.method != method {
        return Err(WireError::MethodMismatch {
            expected_len: method.len(),
            actual: header.method,
        });
    }
    if header.seqid != seqid {
        return Err(WireError::SeqIdMismatch {
            expected: seqid,
            actual: header.seqid,
        });
    }
    Ok(header)
}

async fn decode_response_body<R, Res>(
    parser: &mut WireReader<'_, R>,
    method: String,
    message_type: MessageType,
) -> Result<Reply<Res::Success, Res::Declared>, WireError>
where
    R: AsyncBufRead + Send + Unpin,
    Res: ThriftResult,
{
    match message_type {
        MessageType::Reply => {
            let result = Res::decode(parser).await?;
            let has_unknown_fields = result.has_unknown_fields();
            match result.into_outcome() {
                Some(Ok(value)) => Ok(Reply::Success(value)),
                Some(Err(exception)) => Ok(Reply::Declared(exception)),
                None if has_unknown_fields => Err(WireError::UnrecognizedResult { method }),
                None => Err(WireError::MissingResult { method }),
            }
        }
        MessageType::Exception => {
            let exception = ApplicationException::decode(parser).await?;
            Err(WireError::ApplicationException {
                kind: exception.kind,
                message: exception.message,
            })
        }
        actual => Err(WireError::UnexpectedMessageType {
            expected: "REPLY or EXCEPTION",
            actual,
        }),
    }
}

#[cfg(test)]
/// Write a normal `REPLY` envelope.
pub(crate) async fn write_response<W, Res>(
    writer: &mut W,
    config: WireConfig,
    method: &str,
    seqid: i32,
    result: &Res,
) -> Result<(), WireError>
where
    W: AsyncWrite + Unpin,
    Res: ThriftValue,
{
    TBinaryWriter::new(writer, config)
        .write_message(method, MessageType::Reply, seqid, result)
        .await
}

#[cfg(test)]
/// Write an `EXCEPTION` envelope.
pub(crate) async fn write_application_exception<W>(
    writer: &mut W,
    config: WireConfig,
    method: &str,
    seqid: i32,
    kind: ApplicationExceptionKind,
    message: &str,
) -> Result<(), WireError>
where
    W: AsyncWrite + Unpin,
{
    let exception = ApplicationException {
        kind,
        message: message.to_owned(),
    };
    TBinaryWriter::new(writer, config)
        .write_message(method, MessageType::Exception, seqid, &exception)
        .await
}
