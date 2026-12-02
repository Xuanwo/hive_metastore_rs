use std::mem;
use std::ops::Deref;

use tokio::io::AsyncBufRead;

use super::error::WireError;
use super::reader::WireReader;
use super::types::WireType;
use super::value::ThriftValue;
use super::writer::TBinaryEncoder;

/// Wire map retained in first-occurrence order.
///
/// The wire layer deliberately uses a `Vec<(K, V)>` instead of a standard
/// B-tree. That makes heap usage exactly `capacity * size_of::<(K, V)>()` and
/// preserves the order of the encoded entries, which is important for
/// byte-exact unknown-field round trips. A duplicate key replaces the value at
/// its first position; the last value wins and only one entry is re-encoded.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WireMap<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> WireMap<K, V> {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn iter(&self) -> std::slice::Iter<'_, (K, V)> {
        self.entries.iter()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }
}

impl<K: PartialEq, V> WireMap<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.entries
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value)
    }

    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.entries.iter().any(|(candidate, _)| candidate == key)
    }

    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        if let Some((_, current)) = self
            .entries
            .iter_mut()
            .find(|(candidate, _)| *candidate == key)
        {
            return Some(mem::replace(current, value));
        }
        self.entries.push((key, value));
        None
    }
}

impl<K, V> Deref for WireMap<K, V> {
    type Target = [(K, V)];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl<K: PartialEq, V> FromIterator<(K, V)> for WireMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = Self::new();
        for (key, value) in iter {
            map.insert(key, value);
        }
        map
    }
}

impl<K: PartialEq, V, const N: usize> From<[(K, V); N]> for WireMap<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K: ThriftValue + PartialEq, V: ThriftValue> ThriftValue for WireMap<K, V> {
    const WIRE_TYPE: WireType = WireType::Map;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.map_begin(K::WIRE_TYPE, V::WIRE_TYPE, self.entries.len())?;
        for (key, value) in &self.entries {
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
        let allocation = len.saturating_mul(mem::size_of::<(K, V)>());
        reader.reserve_allocation(allocation)?;
        let mut map = Self::new();
        map.entries
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed {
                what: "map",
                size: allocation,
            })?;
        for _ in 0..len {
            let key = K::decode(reader).await?;
            let value = V::decode(reader).await?;
            map.insert(key, value);
        }
        reader.leave_container();
        Ok(map)
    }
}

/// Wire set retained in first-occurrence order.
///
/// The wire layer uses a `Vec<T>` so heap usage is exactly
/// `capacity * size_of::<T>()` and the encoded order is preserved. Duplicate
/// values keep their first position and are encoded once.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WireSet<T> {
    values: Vec<T>,
}

impl<T> WireSet<T> {
    pub(crate) fn new() -> Self {
        Self { values: Vec::new() }
    }

    pub(crate) fn len(&self) -> usize {
        self.values.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub(crate) fn iter(&self) -> std::slice::Iter<'_, T> {
        self.values.iter()
    }
}

impl<T: PartialEq> WireSet<T> {
    pub(crate) fn contains(&self, value: &T) -> bool {
        self.values.iter().any(|candidate| candidate == value)
    }

    pub(crate) fn insert(&mut self, value: T) -> bool {
        if self.contains(&value) {
            return false;
        }
        self.values.push(value);
        true
    }
}

impl<T> Deref for WireSet<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl<T: PartialEq> FromIterator<T> for WireSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut set = Self::new();
        for value in iter {
            set.insert(value);
        }
        set
    }
}

impl<T: PartialEq, const N: usize> From<[T; N]> for WireSet<T> {
    fn from(values: [T; N]) -> Self {
        values.into_iter().collect()
    }
}

impl<T: ThriftValue + PartialEq> ThriftValue for WireSet<T> {
    const WIRE_TYPE: WireType = WireType::Set;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.set_begin(T::WIRE_TYPE, self.values.len())?;
        for value in &self.values {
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
        let allocation = len.saturating_mul(mem::size_of::<T>());
        reader.reserve_allocation(allocation)?;
        let mut set = Self::new();
        set.values
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed {
                what: "set",
                size: allocation,
            })?;
        for _ in 0..len {
            set.insert(T::decode(reader).await?);
        }
        reader.leave_container();
        Ok(set)
    }
}
