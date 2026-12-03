#[cfg(test)]
use tokio::io::{AsyncWrite, AsyncWriteExt};

use super::config::WireConfig;
use super::error::WireError;
use super::types::{MessageType, VERSION_1, WireType};
use super::value::ThriftValue;

/// Synchronous Thrift binary encoder.
///
/// Values are encoded into a bounded buffer and written to the socket by the
/// async envelope writer. Buffering an outgoing message keeps field ordering,
/// unknown-field merging, and length checks in one place; incoming messages
/// are still parsed incrementally from `AsyncBufRead`.
#[derive(Debug)]
pub(crate) struct TBinaryEncoder {
    buf: Vec<u8>,
    config: WireConfig,
    depth: usize,
}

impl TBinaryEncoder {
    pub(crate) fn new(config: WireConfig) -> Self {
        Self {
            buf: Vec::new(),
            config,
            depth: 0,
        }
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub(crate) fn field_begin(&mut self, ty: WireType, id: i16) -> Result<(), WireError> {
        self.write_u8(ty.as_u8())?;
        self.write_i16(id)
    }

    pub(crate) fn field_stop(&mut self) -> Result<(), WireError> {
        self.write_u8(0)
    }

    pub(crate) fn list_begin(&mut self, element: WireType, len: usize) -> Result<(), WireError> {
        self.enter_container()?;
        self.check_container_len(len)?;
        self.write_u8(element.as_u8())?;
        self.write_i32_len(len, "container")?;
        Ok(())
    }

    pub(crate) fn list_end(&mut self) {
        self.leave_container();
    }

    pub(crate) fn set_begin(&mut self, element: WireType, len: usize) -> Result<(), WireError> {
        self.list_begin(element, len)
    }

    pub(crate) fn set_end(&mut self) {
        self.list_end();
    }

    pub(crate) fn map_begin(
        &mut self,
        key: WireType,
        value: WireType,
        len: usize,
    ) -> Result<(), WireError> {
        self.enter_container()?;
        self.check_container_len(len)?;
        self.write_u8(key.as_u8())?;
        self.write_u8(value.as_u8())?;
        self.write_i32_len(len, "map")?;
        Ok(())
    }

    pub(crate) fn map_end(&mut self) {
        self.leave_container();
    }

    pub(crate) fn enter_struct(&mut self) -> Result<(), WireError> {
        self.enter_nested()
    }

    pub(crate) fn leave_struct(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn enter_container(&mut self) -> Result<(), WireError> {
        self.enter_nested()
    }

    fn leave_container(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn enter_nested(&mut self) -> Result<(), WireError> {
        if self.depth >= self.config.max_depth {
            return Err(WireError::DepthLimitExceeded {
                limit: self.config.max_depth,
            });
        }
        self.depth += 1;
        Ok(())
    }

    pub(crate) fn write_bool(&mut self, value: bool) -> Result<(), WireError> {
        self.write_u8(u8::from(value))
    }

    pub(crate) fn write_i8(&mut self, value: i8) -> Result<(), WireError> {
        self.write_u8(value as u8)
    }

    pub(crate) fn write_i16(&mut self, value: i16) -> Result<(), WireError> {
        self.write_bytes(&value.to_be_bytes())
    }

    pub(crate) fn write_i32(&mut self, value: i32) -> Result<(), WireError> {
        self.write_bytes(&value.to_be_bytes())
    }

    pub(crate) fn write_i64(&mut self, value: i64) -> Result<(), WireError> {
        self.write_bytes(&value.to_be_bytes())
    }

    pub(crate) fn write_f64(&mut self, value: f64) -> Result<(), WireError> {
        self.write_bytes(&value.to_bits().to_be_bytes())
    }

    pub(crate) fn write_string(&mut self, value: &str) -> Result<(), WireError> {
        let bytes = value.as_bytes();
        self.check_field_len(bytes.len())?;
        self.write_i32_len(bytes.len(), "string")?;
        self.write_bytes(bytes)
    }

    pub(crate) fn write_binary(&mut self, value: &[u8]) -> Result<(), WireError> {
        self.check_field_len(value.len())?;
        self.write_i32_len(value.len(), "binary")?;
        self.write_bytes(value)
    }

    /// Returns the current encoded length before a field value is written.
    ///
    /// Pair this with [`Self::field_value_end`] around a complete known field
    /// value to apply the documented field byte limit to composite values, not
    /// only to their inner strings and binaries.
    pub(crate) fn field_value_begin(&self) -> usize {
        self.buf.len()
    }

    /// Checks one complete known field value against the field byte limit.
    pub(crate) fn field_value_end(&self, start: usize) -> Result<(), WireError> {
        let len = self.buf.len().saturating_sub(start);
        if len > self.config.max_field_bytes {
            return Err(WireError::FieldBytesLimitExceeded {
                limit: self.config.max_field_bytes,
            });
        }
        Ok(())
    }

    /// Appends a complete, already-encoded field value.
    ///
    /// Retained values are checked against the field byte limit and the active
    /// container and nesting budgets before they are written, so a value
    /// preserved under a larger decode configuration cannot bypass the limits
    /// of the client that writes it back.
    pub(crate) fn write_raw(&mut self, ty: WireType, value: &[u8]) -> Result<(), WireError> {
        self.check_field_len(value.len())?;
        super::raw::check_preserved_value(ty, value, self.config, self.depth)?;
        self.write_bytes(value)
    }

    pub(crate) fn write_u8(&mut self, value: u8) -> Result<(), WireError> {
        self.reserve(1)?;
        self.buf.push(value);
        Ok(())
    }

    pub(crate) fn write_bytes(&mut self, value: &[u8]) -> Result<(), WireError> {
        self.reserve(value.len())?;
        self.buf.extend_from_slice(value);
        Ok(())
    }

    fn write_i32_len(&mut self, len: usize, what: &'static str) -> Result<(), WireError> {
        let len = i32::try_from(len).map_err(|_| WireError::LengthOverflow { what, value: len })?;
        self.write_i32(len)
    }

    fn check_container_len(&self, len: usize) -> Result<(), WireError> {
        if len > self.config.max_container_len {
            return Err(WireError::ContainerLengthLimitExceeded {
                limit: self.config.max_container_len,
            });
        }
        Ok(())
    }

    fn check_field_len(&self, len: usize) -> Result<(), WireError> {
        if len > self.config.max_field_bytes {
            return Err(WireError::FieldBytesLimitExceeded {
                limit: self.config.max_field_bytes,
            });
        }
        Ok(())
    }

    fn reserve(&mut self, additional: usize) -> Result<(), WireError> {
        let required = self.buf.len().checked_add(additional).ok_or(
            WireError::EncodeMessageLimitExceeded {
                limit: self.config.max_message_bytes,
            },
        )?;
        if required > self.config.max_message_bytes {
            return Err(WireError::EncodeMessageLimitExceeded {
                limit: self.config.max_message_bytes,
            });
        }
        self.buf
            .try_reserve(additional)
            .map_err(|_| WireError::AllocationFailed {
                what: "encoded message",
                size: additional,
            })
    }
}

/// Async Thrift binary envelope writer.
///
/// A message is encoded into one bounded buffer so the header and body are
/// written together. The bytes are then handed to `AsyncWrite`, which keeps
/// the transport free to decide between buffered and framed delivery.
#[cfg(test)]
pub(crate) struct TBinaryWriter<'a, W> {
    writer: &'a mut W,
    config: WireConfig,
}

#[cfg(test)]
impl<'a, W: AsyncWrite + Unpin> TBinaryWriter<'a, W> {
    pub(crate) fn new(writer: &'a mut W, config: WireConfig) -> Self {
        Self { writer, config }
    }

    pub(crate) async fn write_message<M: ThriftValue>(
        &mut self,
        method: &str,
        message_type: MessageType,
        seqid: i32,
        body: &M,
    ) -> Result<(), WireError> {
        let bytes = encode_message(self.config, method, message_type, seqid, body)?;
        self.writer.write_all(&bytes).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

/// Encode one complete unframed Thrift message.
///
/// Framed transports prepend their own 4-byte payload length to these bytes;
/// the length is not part of this buffer.
pub(crate) fn encode_message<M: ThriftValue>(
    config: WireConfig,
    method: &str,
    message_type: MessageType,
    seqid: i32,
    body: &M,
) -> Result<Vec<u8>, WireError> {
    let mut encoder = TBinaryEncoder::new(config);
    encode_message_begin(&mut encoder, method, message_type, seqid)?;
    body.encode(&mut encoder)?;
    Ok(encoder.into_bytes())
}

fn encode_message_begin(
    encoder: &mut TBinaryEncoder,
    method: &str,
    message_type: MessageType,
    seqid: i32,
) -> Result<(), WireError> {
    let version = VERSION_1 | u32::from(message_type.as_u8());
    encoder.write_i32(version as i32)?;
    encoder.write_string(method)?;
    encoder.write_i32(seqid)
}
