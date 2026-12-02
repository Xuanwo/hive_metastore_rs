use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use tokio::io::AsyncBufRead;

use super::error::WireError;
use super::reader::WireReader;
use super::types::WireType;
use super::writer::TBinaryEncoder;

/// A Rust value that maps to one Thrift wire type.
#[allow(async_fn_in_trait)]
pub(crate) trait ThriftValue: Sized {
    const WIRE_TYPE: WireType;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError>;

    async fn decode<R: AsyncBufRead + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError>;
}

/// Owning wrapper for `binary` fields.
///
/// A plain `Vec<u8>` is a Thrift list, so binary values need their own type to
/// select the string wire type without conflicting with `Vec<T>`.
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct Binary(pub(crate) Vec<u8>);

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

    async fn decode<R: AsyncBufRead + Unpin>(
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

    async fn decode<R: AsyncBufRead + Unpin>(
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

    async fn decode<R: AsyncBufRead + Unpin>(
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

    async fn decode<R: AsyncBufRead + Unpin>(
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

    async fn decode<R: AsyncBufRead + Unpin>(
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

    async fn decode<R: AsyncBufRead + Unpin>(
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

    async fn decode<R: AsyncBufRead + Unpin>(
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

    async fn decode<R: AsyncBufRead + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        reader.read_binary().await.map(Self)
    }
}

impl<T: ThriftValue> ThriftValue for Vec<T> {
    const WIRE_TYPE: WireType = WireType::List;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.list_begin(T::WIRE_TYPE, self.len())?;
        for value in self {
            value.encode(encoder)?;
        }
        Ok(())
    }

    async fn decode<R: AsyncBufRead + Unpin>(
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
        reader.reserve_allocation(len.saturating_mul(std::mem::size_of::<T>()))?;
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push(T::decode(reader).await?);
        }
        reader.leave_container();
        Ok(values)
    }
}

impl<T: ThriftValue + Ord> ThriftValue for BTreeSet<T> {
    const WIRE_TYPE: WireType = WireType::Set;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.set_begin(T::WIRE_TYPE, self.len())?;
        for value in self {
            value.encode(encoder)?;
        }
        Ok(())
    }

    async fn decode<R: AsyncBufRead + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        let (element, len) = reader.read_set_begin().await?;
        if element != T::WIRE_TYPE {
            return Err(WireError::FieldTypeMismatch {
                context: "set element",
                expected: T::WIRE_TYPE,
                actual: element,
            });
        }
        reader
            .reserve_allocation(len.saturating_mul(std::mem::size_of::<T>().saturating_add(32)))?;
        let mut values = BTreeSet::new();
        for _ in 0..len {
            values.insert(T::decode(reader).await?);
        }
        reader.leave_container();
        Ok(values)
    }
}

impl<K: ThriftValue + Ord, V: ThriftValue> ThriftValue for BTreeMap<K, V> {
    const WIRE_TYPE: WireType = WireType::Map;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.map_begin(K::WIRE_TYPE, V::WIRE_TYPE, self.len())?;
        for (key, value) in self {
            key.encode(encoder)?;
            value.encode(encoder)?;
        }
        Ok(())
    }

    async fn decode<R: AsyncBufRead + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        let (key_type, value_type, len) = reader.read_map_begin().await?;
        if key_type != K::WIRE_TYPE {
            return Err(WireError::FieldTypeMismatch {
                context: "map key",
                expected: K::WIRE_TYPE,
                actual: key_type,
            });
        }
        if value_type != V::WIRE_TYPE {
            return Err(WireError::FieldTypeMismatch {
                context: "map value",
                expected: V::WIRE_TYPE,
                actual: value_type,
            });
        }
        reader.reserve_allocation(
            len.saturating_mul(
                std::mem::size_of::<K>()
                    .saturating_add(std::mem::size_of::<V>())
                    .saturating_add(32),
            ),
        )?;
        let mut values = BTreeMap::new();
        for _ in 0..len {
            let key = K::decode(reader).await?;
            let value = V::decode(reader).await?;
            values.insert(key, value);
        }
        reader.leave_container();
        Ok(values)
    }
}

impl<T: ThriftValue> ThriftValue for Box<T> {
    const WIRE_TYPE: WireType = T::WIRE_TYPE;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        self.as_ref().encode(encoder)
    }

    async fn decode<R: AsyncBufRead + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        Ok(Box::new(Box::pin(T::decode(reader)).await?))
    }
}
