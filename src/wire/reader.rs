use std::future::Future;
use std::pin::Pin;

use tokio::io::{AsyncBufRead, AsyncReadExt};

use super::budget::AllocationBudget;
use super::config::WireConfig;
use super::error::WireError;
use super::message::MessageHeader;
use super::types::{MessageType, VERSION_1, VERSION_MASK, WireType};
use super::unknown::{UNKNOWN_FIELD_ENTRY_BYTES, UnknownFields};

const SKIP_CHUNK: usize = 8 * 1024;

type BoxedSkipFuture<'a> = Pin<Box<dyn Future<Output = Result<(), WireError>> + Send + 'a>>;

/// One field header read from the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FieldHeader {
    pub(crate) ty: WireType,
    pub(crate) id: i16,
}

#[derive(Clone, Copy)]
enum CaptureLimitKind {
    Field,
    Unknown,
    Allocation,
}

struct Recorder {
    bytes: Vec<u8>,
    limit: usize,
    limit_kind: CaptureLimitKind,
}

impl Recorder {
    fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.bytes.len())
    }

    fn limit_error(&self) -> WireError {
        match self.limit_kind {
            CaptureLimitKind::Field => WireError::FieldBytesLimitExceeded { limit: self.limit },
            CaptureLimitKind::Unknown => {
                WireError::UnknownRetentionLimitExceeded { limit: self.limit }
            }
            CaptureLimitKind::Allocation => {
                WireError::AllocationLimitExceeded { limit: self.limit }
            }
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        let required = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .ok_or_else(|| self.limit_error())?;
        if required > self.limit {
            return Err(self.limit_error());
        }
        self.bytes
            .try_reserve_exact(bytes.len())
            .map_err(|_| WireError::AllocationFailed {
                what: "unknown field",
                size: bytes.len(),
            })?;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

/// Async Thrift binary protocol reader.
///
/// The reader consumes exactly the bytes belonging to one message. It never
/// waits for the end of the underlying stream, so an unframed
/// `TBufferedTransport` can deliver a partial message, a complete message, or
/// several coalesced messages.
pub(crate) struct WireReader<'a, R> {
    reader: &'a mut R,
    config: WireConfig,
    bytes_read: usize,
    budget: &'a AllocationBudget,
    unknown_bytes: usize,
    depth: usize,
    field_ends: Vec<(usize, usize)>,
    recorder: Option<Recorder>,
}

impl<'a, R: AsyncBufRead + Send + Unpin> WireReader<'a, R> {
    pub(crate) fn new(reader: &'a mut R, config: WireConfig, budget: &'a AllocationBudget) -> Self {
        Self {
            reader,
            config,
            bytes_read: 0,
            budget,
            unknown_bytes: 0,
            depth: 0,
            field_ends: Vec::new(),
            recorder: None,
        }
    }

    /// Reserve part of the per-message allocation budget.
    ///
    /// This does not allocate; it only makes the caller check the budget before
    /// sizing a `Vec`, set, or map from a wire-supplied count.
    pub(crate) fn bytes_read(&self) -> usize {
        self.bytes_read
    }

    pub(crate) fn remaining_allocation(&self) -> usize {
        self.budget.remaining()
    }

    pub(crate) fn budget_handle(&self) -> &'a AllocationBudget {
        self.budget
    }

    fn remaining_field_bytes(&self) -> usize {
        self.field_ends
            .last()
            .map_or(usize::MAX, |(_, end)| end.saturating_sub(self.bytes_read))
    }

    pub(crate) fn reserve_allocation(&mut self, bytes: usize) -> Result<(), WireError> {
        self.budget.reserve(bytes)
    }

    pub(crate) async fn read_message_begin(&mut self) -> Result<MessageHeader, WireError> {
        let first = self.read_u32().await?;
        if first & 0x8000_0000 != 0 {
            let version = first & VERSION_MASK;
            if version != VERSION_1 {
                return Err(WireError::InvalidMessageVersion { version: first });
            }
            let message_type = MessageType::from_u8((first & 0xff) as u8).ok_or(
                WireError::InvalidMessageType {
                    value: (first & 0xff) as u8,
                },
            )?;
            let method = self.read_string().await?;
            let seqid = self.read_i32().await?;
            return Ok(MessageHeader {
                method,
                message_type,
                seqid,
            });
        }

        if self.config.strict_read {
            return Err(WireError::LegacyMessageDisallowed);
        }

        let method_len = first as i32;
        if method_len < 0 {
            return Err(WireError::NegativeLength {
                what: "method name",
                value: method_len,
            });
        }
        let method = self.read_string_body(method_len as usize).await?;
        let type_byte = self.read_u8().await?;
        let message_type = MessageType::from_u8(type_byte)
            .ok_or(WireError::InvalidMessageType { value: type_byte })?;
        let seqid = self.read_i32().await?;
        Ok(MessageHeader {
            method,
            message_type,
            seqid,
        })
    }

    pub(crate) async fn read_field_begin(&mut self) -> Result<Option<FieldHeader>, WireError> {
        let type_byte = self.read_u8().await?;
        if type_byte == 0 {
            return Ok(None);
        }
        let ty =
            WireType::from_u8(type_byte).ok_or(WireError::InvalidWireType { value: type_byte })?;
        let id = self.read_i16().await?;
        Ok(Some(FieldHeader { ty, id }))
    }

    /// Mark the start of a field value and install its byte ceiling.
    ///
    /// Nested field ceilings are intersected with the enclosing one, so a
    /// composite field cannot exceed its own limit by reading deeper values.
    pub(crate) fn begin_field(&mut self) -> Result<usize, WireError> {
        let start = self.bytes_read;
        let mut end = start.saturating_add(self.config.max_field_bytes);
        if let Some((_, parent_end)) = self.field_ends.last() {
            end = end.min(*parent_end);
        }
        if self.field_ends.len() == self.field_ends.capacity() {
            self.reserve_allocation(std::mem::size_of::<(usize, usize)>())?;
        }
        self.field_ends
            .try_reserve_exact(1)
            .map_err(|_| WireError::AllocationFailed {
                what: "field scope stack",
                size: std::mem::size_of::<(usize, usize)>(),
            })?;
        self.field_ends.push((start, end));
        Ok(start)
    }

    pub(crate) fn end_field(&mut self, start: usize) -> Result<(), WireError> {
        let (scope_start, end) = self.field_ends.pop().ok_or(WireError::Internal {
            reason: "field scope underflow",
        })?;
        if scope_start != start {
            return Err(WireError::Internal {
                reason: "field scope mismatch",
            });
        }
        let consumed = self.bytes_read.saturating_sub(start);
        if self.bytes_read > end || consumed > self.config.max_field_bytes {
            return Err(WireError::FieldBytesLimitExceeded {
                limit: self.config.max_field_bytes,
            });
        }
        Ok(())
    }

    pub(crate) fn enter_struct(&mut self) -> Result<(), WireError> {
        self.enter_nested()
    }

    pub(crate) fn leave_struct(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    pub(crate) fn enter_container(&mut self) -> Result<(), WireError> {
        self.enter_nested()
    }

    pub(crate) fn leave_container(&mut self) {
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

    pub(crate) async fn read_list_begin(&mut self) -> Result<(WireType, usize), WireError> {
        let type_byte = self.read_u8().await?;
        let element = WireType::from_u8(type_byte)
            .ok_or(WireError::InvalidElementType { value: type_byte })?;
        let len = self.read_container_len("list").await?;
        self.enter_container()?;
        self.check_container_capacity(len, element.minimum_size())?;
        Ok((element, len))
    }

    pub(crate) async fn read_set_begin(&mut self) -> Result<(WireType, usize), WireError> {
        let type_byte = self.read_u8().await?;
        let element = WireType::from_u8(type_byte)
            .ok_or(WireError::InvalidElementType { value: type_byte })?;
        let len = self.read_container_len("set").await?;
        self.enter_container()?;
        self.check_container_capacity(len, element.minimum_size())?;
        Ok((element, len))
    }

    pub(crate) async fn read_map_begin(
        &mut self,
    ) -> Result<(WireType, WireType, usize), WireError> {
        let key_byte = self.read_u8().await?;
        let key =
            WireType::from_u8(key_byte).ok_or(WireError::InvalidElementType { value: key_byte })?;
        let value_byte = self.read_u8().await?;
        let value = WireType::from_u8(value_byte)
            .ok_or(WireError::InvalidElementType { value: value_byte })?;
        let len = self.read_container_len("map").await?;
        self.enter_container()?;
        self.check_container_capacity(
            len,
            key.minimum_size().saturating_add(value.minimum_size()),
        )?;
        Ok((key, value, len))
    }

    async fn read_container_len(&mut self, what: &'static str) -> Result<usize, WireError> {
        let value = self.read_i32().await?;
        if value < 0 {
            return Err(WireError::NegativeLength { what, value });
        }
        let len = value as usize;
        if len > self.config.max_container_len {
            return Err(WireError::ContainerLengthLimitExceeded {
                limit: self.config.max_container_len,
            });
        }
        Ok(len)
    }

    fn check_container_capacity(
        &self,
        len: usize,
        minimum_element_size: usize,
    ) -> Result<(), WireError> {
        let required = len.saturating_mul(minimum_element_size);
        if required > self.remaining_field_bytes() {
            return Err(WireError::FieldBytesLimitExceeded {
                limit: self.config.max_field_bytes,
            });
        }
        if required > self.remaining_message_bytes() {
            return Err(WireError::MessageBytesLimitExceeded {
                limit: self.config.max_message_bytes,
            });
        }
        Ok(())
    }

    pub(crate) async fn read_bool(&mut self) -> Result<bool, WireError> {
        match self.read_u8().await? {
            0 => Ok(false),
            1 => Ok(true),
            value => Err(WireError::InvalidBool { value }),
        }
    }

    pub(crate) async fn read_i8(&mut self) -> Result<i8, WireError> {
        Ok(self.read_u8().await? as i8)
    }

    pub(crate) async fn read_i16(&mut self) -> Result<i16, WireError> {
        Ok(i16::from_be_bytes(self.read_array().await?))
    }

    pub(crate) async fn read_i32(&mut self) -> Result<i32, WireError> {
        Ok(i32::from_be_bytes(self.read_array().await?))
    }

    pub(crate) async fn read_i64(&mut self) -> Result<i64, WireError> {
        Ok(i64::from_be_bytes(self.read_array().await?))
    }

    pub(crate) async fn read_f64(&mut self) -> Result<f64, WireError> {
        Ok(f64::from_bits(u64::from_be_bytes(self.read_array().await?)))
    }

    pub(crate) async fn read_u8(&mut self) -> Result<u8, WireError> {
        let mut buf = [0u8; 1];
        self.read_exact(&mut buf).await?;
        Ok(buf[0])
    }

    async fn read_u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_be_bytes(self.read_array().await?))
    }

    async fn read_array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut buf = [0u8; N];
        self.read_exact(&mut buf).await?;
        Ok(buf)
    }

    pub(crate) async fn read_string(&mut self) -> Result<String, WireError> {
        let len = self.read_length("string").await?;
        self.read_string_body(len).await
    }

    async fn read_string_body(&mut self, len: usize) -> Result<String, WireError> {
        let bytes = self.read_bytes_owned(len, "string").await?;
        String::from_utf8(bytes).map_err(|_| WireError::InvalidUtf8)
    }

    pub(crate) async fn read_binary(&mut self) -> Result<Vec<u8>, WireError> {
        let len = self.read_length("binary").await?;
        self.read_bytes_owned(len, "binary").await
    }

    async fn read_length(&mut self, what: &'static str) -> Result<usize, WireError> {
        let value = self.read_i32().await?;
        if value < 0 {
            return Err(WireError::NegativeLength { what, value });
        }
        let len = value as usize;
        if len > self.config.max_field_bytes || len > self.remaining_field_bytes() {
            return Err(WireError::FieldBytesLimitExceeded {
                limit: self.config.max_field_bytes,
            });
        }
        Ok(len)
    }

    async fn read_bytes_owned(
        &mut self,
        len: usize,
        what: &'static str,
    ) -> Result<Vec<u8>, WireError> {
        if len > self.config.max_field_bytes || len > self.remaining_field_bytes() {
            return Err(WireError::FieldBytesLimitExceeded {
                limit: self.config.max_field_bytes,
            });
        }
        if len > self.remaining_message_bytes() {
            return Err(WireError::MessageBytesLimitExceeded {
                limit: self.config.max_message_bytes,
            });
        }
        self.reserve_allocation(len)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed { what, size: len })?;
        bytes.resize(len, 0);
        self.read_exact(&mut bytes).await?;
        Ok(bytes)
    }

    /// Read the next field as exact value bytes and retain it.
    pub(crate) async fn read_unknown_field(
        &mut self,
        field: FieldHeader,
        unknown_fields: &mut UnknownFields,
    ) -> Result<(), WireError> {
        let start = self.begin_field()?;
        let existing_charge = unknown_fields.charge_for(field.id);
        let remaining_unknown = self
            .config
            .max_unknown_bytes
            .saturating_sub(self.unknown_bytes.saturating_sub(existing_charge));
        let field_limit = self.config.max_field_bytes;
        let allocation_limit = self.remaining_allocation();
        let (limit, limit_kind) =
            if remaining_unknown <= field_limit && remaining_unknown <= allocation_limit {
                (remaining_unknown, CaptureLimitKind::Unknown)
            } else if allocation_limit < field_limit {
                (allocation_limit, CaptureLimitKind::Allocation)
            } else {
                (field_limit, CaptureLimitKind::Field)
            };
        let bytes = self.capture_value(field.ty, limit, limit_kind).await?;
        self.reserve_allocation(bytes.capacity().saturating_sub(bytes.len()))?;
        let new_charge = bytes.capacity().saturating_add(UNKNOWN_FIELD_ENTRY_BYTES);
        let total = self
            .unknown_bytes
            .saturating_sub(existing_charge)
            .saturating_add(new_charge);
        if total > self.config.max_unknown_bytes {
            return Err(WireError::UnknownRetentionLimitExceeded {
                limit: self.config.max_unknown_bytes,
            });
        }
        if existing_charge == 0 {
            self.reserve_allocation(UNKNOWN_FIELD_ENTRY_BYTES)?;
        }
        self.unknown_bytes = total;
        self.end_field(start)?;
        unknown_fields.insert(field.id, field.ty, bytes)
    }

    async fn capture_value(
        &mut self,
        ty: WireType,
        limit: usize,
        limit_kind: CaptureLimitKind,
    ) -> Result<Vec<u8>, WireError> {
        debug_assert!(self.recorder.is_none());
        self.recorder = Some(Recorder {
            bytes: Vec::new(),
            limit,
            limit_kind,
        });
        let result = self.skip_value(ty).await;
        let recorder = self.recorder.take().expect("recorder was just installed");
        result?;
        Ok(recorder.bytes)
    }

    pub(crate) async fn skip_struct(&mut self) -> Result<(), WireError> {
        self.enter_struct()?;
        self.skip_struct_body().await?;
        self.leave_struct();
        Ok(())
    }

    async fn skip_struct_body(&mut self) -> Result<(), WireError> {
        while let Some(field) = self.read_field_begin().await? {
            let start = self.begin_field()?;
            self.skip_nested_value(field.ty)?.await?;
            self.end_field(start)?;
        }
        Ok(())
    }

    /// Box one recursive skip future and charge its actual size before the
    /// heap allocation.
    ///
    /// This is a synchronous helper so the concrete recursive future is not
    /// part of an async state machine. The budget handle is cloned before the
    /// future borrows `self`, so the charge does not conflict with that borrow.
    fn skip_nested_value<'b>(&'b mut self, ty: WireType) -> Result<BoxedSkipFuture<'b>, WireError> {
        let budget = self.budget_handle();
        let future = self.skip_value(ty);
        let size = std::mem::size_of_val(&future);
        budget.reserve(size)?;
        Ok(Box::pin(future))
    }

    pub(crate) async fn skip_value(&mut self, ty: WireType) -> Result<(), WireError> {
        match ty {
            WireType::Bool | WireType::Byte => {
                let mut buf = [0u8; 1];
                self.read_exact(&mut buf).await?;
            }
            WireType::I16 => {
                let mut buf = [0u8; 2];
                self.read_exact(&mut buf).await?;
            }
            WireType::I32 => {
                let mut buf = [0u8; 4];
                self.read_exact(&mut buf).await?;
            }
            WireType::I64 | WireType::Double => {
                let mut buf = [0u8; 8];
                self.read_exact(&mut buf).await?;
            }
            WireType::String => {
                let len = self.read_length("string").await?;
                self.skip_bytes(len).await?;
            }
            WireType::Struct => {
                self.enter_struct()?;
                self.skip_struct_body().await?;
                self.leave_struct();
            }
            WireType::List => {
                let (element, len) = self.read_list_begin().await?;
                for _ in 0..len {
                    self.skip_nested_value(element)?.await?;
                }
                self.leave_container();
            }
            WireType::Set => {
                let (element, len) = self.read_set_begin().await?;
                for _ in 0..len {
                    self.skip_nested_value(element)?.await?;
                }
                self.leave_container();
            }
            WireType::Map => {
                let (key, value, len) = self.read_map_begin().await?;
                for _ in 0..len {
                    self.skip_nested_value(key)?.await?;
                    self.skip_nested_value(value)?.await?;
                }
                self.leave_container();
            }
        }
        Ok(())
    }

    async fn skip_bytes(&mut self, len: usize) -> Result<(), WireError> {
        let mut remaining = len;
        let mut buf = [0u8; SKIP_CHUNK];
        while remaining > 0 {
            let chunk = remaining.min(SKIP_CHUNK);
            self.read_exact(&mut buf[..chunk]).await?;
            remaining -= chunk;
        }
        Ok(())
    }

    fn remaining_message_bytes(&self) -> usize {
        self.config
            .max_message_bytes
            .saturating_sub(self.bytes_read)
    }

    fn account_read(&mut self, len: usize) -> Result<(), WireError> {
        let total =
            self.bytes_read
                .checked_add(len)
                .ok_or(WireError::MessageBytesLimitExceeded {
                    limit: self.config.max_message_bytes,
                })?;
        if total > self.config.max_message_bytes {
            return Err(WireError::MessageBytesLimitExceeded {
                limit: self.config.max_message_bytes,
            });
        }
        self.bytes_read = total;
        Ok(())
    }

    async fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), WireError> {
        if buf.is_empty() {
            return Ok(());
        }
        if buf.len() > self.remaining_field_bytes() {
            return Err(WireError::FieldBytesLimitExceeded {
                limit: self.config.max_field_bytes,
            });
        }
        if let Some(recorder) = &self.recorder {
            if buf.len() > recorder.remaining() {
                return Err(recorder.limit_error());
            }
        }
        if self.recorder.is_some() {
            // Captured unknown values are retained byte-for-byte. Charge the
            // buffer before it is allocated, not after the field is complete.
            self.reserve_allocation(buf.len())?;
        }
        self.account_read(buf.len())?;
        self.reader.read_exact(buf).await?;
        if let Some(recorder) = &mut self.recorder {
            recorder.push(buf)?;
        }
        Ok(())
    }

    /// Retain one unknown field and return its boxed decode future.
    ///
    /// This is intentionally not an `async fn`. An async wrapper's future was
    /// stored once per field match arm, and its debug-build frame made a normal
    /// Tokio worker overflow the default stack during a full Table read. The
    /// retained value bytes and recursive skipping still run in the boxed
    /// future, but each decoder arm now holds only one pointer. The explicit
    /// `Send` future preserves auto traits for spawned tasks and client futures.
    pub(crate) fn read_unknown_boxed<'b>(
        &'b mut self,
        field: FieldHeader,
        unknown: &'b mut UnknownFields,
    ) -> Result<BoxedSkipFuture<'b>, WireError> {
        let budget = self.budget_handle();
        let future = self.read_unknown_field(field, unknown);
        let size = std::mem::size_of_val(&future);
        budget.reserve(size)?;
        Ok(Box::pin(future))
    }
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn assert<T: Send + Sync>() {}
    assert::<UnknownFields>();
}
