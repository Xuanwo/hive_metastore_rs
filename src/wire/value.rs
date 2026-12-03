use std::borrow::Cow;
use std::future::Future;
use std::mem;
use std::ops::Deref;
use std::pin::Pin;

use tokio::io::AsyncBufRead;

use super::budget::AllocationBudget;
use super::error::WireError;
use super::reader::WireReader;
use super::types::WireType;
use super::writer::TBinaryEncoder;

/// A Rust value that maps to one Thrift wire type.
///
/// Wire values are plain data. A request future holds its arguments by
/// reference across awaits and returns the decoded value to the caller, so an
/// argument must be `Sync` and a reply must be `Send`. Both follow from the
/// bounds below instead of being repeated at every call site.
pub(crate) trait ThriftValue: Sized + Send + Sync {
    const WIRE_TYPE: WireType;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError>;

    /// Decodes one value, with a future that may be boxed and moved across
    /// tasks.
    ///
    /// The `Send` bound is part of the contract rather than an implementation
    /// detail: boxed decoders (`Box<T>`) and the request future itself are only
    /// `Send` when every decoder is. Every wire value this crate models is
    /// `Send`, so the bound costs nothing and removes the latent `!Send` gap.
    fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> impl Future<Output = Result<Self, WireError>> + Send;
}

/// Owning wrapper for `binary` fields.
///
/// A plain `Vec<u8>` is a Thrift list, so binary values need their own type to
/// select the string wire type without conflicting with `Vec<T>`.
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Binary(pub(crate) Vec<u8>);

impl Binary {
    /// Creates a binary value from its wire bytes.
    pub fn new(value: impl Into<Vec<u8>>) -> Self {
        Self(value.into())
    }

    /// Returns the wire bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    /// Consumes the value and returns the wire bytes.
    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl Deref for Binary {
    type Target = Vec<u8>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<[u8]> for Binary {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl From<Vec<u8>> for Binary {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl ThriftValue for bool {
    const WIRE_TYPE: WireType = WireType::Bool;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_bool(*self)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_bool().await
    }
}

impl ThriftValue for i8 {
    const WIRE_TYPE: WireType = WireType::Byte;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_i8(*self)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_i8().await
    }
}

impl ThriftValue for i16 {
    const WIRE_TYPE: WireType = WireType::I16;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_i16(*self)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_i16().await
    }
}

impl ThriftValue for i32 {
    const WIRE_TYPE: WireType = WireType::I32;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_i32(*self)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_i32().await
    }
}

impl ThriftValue for i64 {
    const WIRE_TYPE: WireType = WireType::I64;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_i64(*self)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_i64().await
    }
}

impl ThriftValue for f64 {
    const WIRE_TYPE: WireType = WireType::Double;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_f64(*self)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_f64().await
    }
}

impl ThriftValue for String {
    const WIRE_TYPE: WireType = WireType::String;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_string(self)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_string().await
    }
}

impl ThriftValue for Binary {
    const WIRE_TYPE: WireType = WireType::String;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.write_binary(&self.0)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_binary().await.map(Self)
    }
}

impl<T: ThriftValue> ThriftValue for Vec<T> {
    const WIRE_TYPE: WireType = WireType::List;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encode_list(self.iter(), self.len(), encoder)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        let (element, len) = reader.read_list_begin().await?;
        if element != T::WIRE_TYPE {
            return Err(WireError::FieldTypeMismatch {
                context: "list element",
                expected: T::WIRE_TYPE,
                actual: element,
            });
        }
        let allocation = len.saturating_mul(mem::size_of::<T>());
        reader.reserve_allocation(allocation)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed {
                what: "list",
                size: allocation,
            })?;
        for _ in 0..len {
            values.push(T::decode(reader).await?);
        }
        reader.leave_container();
        Ok(values)
    }
}

/// Writes a `list` header and its elements without collecting them.
fn encode_list<'v, T: ThriftValue + 'v>(
    values: impl Iterator<Item = &'v T>,
    len: usize,
    encoder: &mut TBinaryEncoder,
) -> Result<(), WireError> {
    encoder.list_begin(T::WIRE_TYPE, len)?;
    for value in values {
        value.encode(encoder)?;
    }
    Ok(())
}

/// Encodes an argument model from the caller's value unless a request had to
/// rewrite it. Decoding always produces the owned form.
///
/// Request arguments are the only place this appears: a write RPC borrows the
/// caller's model that already names its catalog and copies it only when the
/// request must add an omitted catalog field. Replies use the owned models.
impl<'a, T: ThriftValue + Clone> ThriftValue for Cow<'a, T> {
    const WIRE_TYPE: WireType = T::WIRE_TYPE;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        self.as_ref().encode(encoder)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        T::decode(reader).await.map(Cow::Owned)
    }
}

impl<'a, T: ThriftValue + Clone> ThriftValue for Cow<'a, [T]> {
    const WIRE_TYPE: WireType = WireType::List;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encode_list(self.iter(), self.len(), encoder)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        <Vec<T>>::decode(reader).await.map(Cow::Owned)
    }
}

type BoxedDecodeFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, WireError>> + Send + 'a>>;

impl<T: ThriftValue> ThriftValue for Box<T> {
    const WIRE_TYPE: WireType = T::WIRE_TYPE;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        self.as_ref().encode(encoder)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        let budget = reader.budget_handle();
        let future = boxed_decode::<T, R>(reader, budget)?;
        let value = future.await?;
        budget.reserve(mem::size_of::<T>())?;
        Ok(Box::new(value))
    }
}

/// Box a concrete decode future and charge its actual size before allocation.
///
/// This helper is synchronous so the concrete future type does not become part
/// of the recursive async state machine. The budget handle is separate from the
/// reader borrow, so charging it does not conflict with the future.
fn boxed_decode<'a, T, R>(
    reader: &'a mut WireReader<'_, R>,
    budget: &AllocationBudget,
) -> Result<BoxedDecodeFuture<'a, T>, WireError>
where
    T: ThriftValue + 'a,
    R: AsyncBufRead + Send + Unpin,
{
    let future = T::decode(reader);
    let size = std::mem::size_of_val(&future);
    budget.reserve(size)?;
    Ok(Box::pin(future))
}
