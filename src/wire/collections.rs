use std::mem;
use std::ops::Deref;

use tokio::io::AsyncBufRead;

use super::error::WireError;
use super::reader::WireReader;
use super::types::WireType;
use super::value::ThriftValue;
use super::writer::TBinaryEncoder;

/// Wire map with a canonical, key-sorted representation.
///
/// The wire layer deliberately uses a prepaid `Vec<(K, V)>` instead of a
/// standard B-tree. Heap usage is the vector capacity times
/// `size_of::<(K, V)>()`, with no hidden node layout. Decode inserts every wire
/// entry into that vector, then performs one stable O(n log n) sort by key and
/// one O(n) deduplication pass. The stable sort keeps wire order among duplicate
/// keys, and deduplication swaps in the later value, so the last value wins.
///
/// The stable sort may allocate scratch internally. The decoder charges
/// `len * size_of::<(K, V)>()` for that scratch before sorting, so it is not
/// unaccounted. Sorting also makes `PartialEq` order-independent.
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

impl<K: Ord, V> WireMap<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.entries
            .binary_search_by(|(candidate, _)| candidate.cmp(key))
            .ok()
            .map(|index| &self.entries[index].1)
    }

    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.entries
            .binary_search_by(|(candidate, _)| candidate.cmp(key))
            .is_ok()
    }

    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self
            .entries
            .binary_search_by(|(candidate, _)| candidate.cmp(&key))
        {
            Ok(index) => Some(mem::replace(&mut self.entries[index].1, value)),
            Err(index) => {
                self.entries.insert(index, (key, value));
                None
            }
        }
    }
}

impl<K, V> Deref for WireMap<K, V> {
    type Target = [(K, V)];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for WireMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = Self::new();
        for (key, value) in iter {
            map.insert(key, value);
        }
        map
    }
}

impl<K: Ord, V, const N: usize> From<[(K, V); N]> for WireMap<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K: ThriftValue + Ord, V: ThriftValue> ThriftValue for WireMap<K, V> {
    const WIRE_TYPE: WireType = WireType::Map;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.map_begin(K::WIRE_TYPE, V::WIRE_TYPE, self.entries.len())?;
        for (key, value) in &self.entries {
            key.encode(encoder)?;
            value.encode(encoder)?;
        }
        Ok(())
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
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

        let entry_size = mem::size_of::<(K, V)>();
        let allocation = len.saturating_mul(entry_size);
        reader.reserve_allocation(allocation)?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed {
                what: "map",
                size: allocation,
            })?;
        for _ in 0..len {
            let key = K::decode(reader).await?;
            let value = V::decode(reader).await?;
            entries.push((key, value));
        }
        reader.leave_container();

        // Stable sort preserves wire order among duplicate keys. Deduplication
        // keeps the first key position and swaps the later value in, so the
        // last value wins deterministically.
        reader.reserve_allocation(allocation)?;
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        entries.dedup_by(|left, right| {
            if left.0 == right.0 {
                mem::swap(&mut left.1, &mut right.1);
                true
            } else {
                false
            }
        });
        Ok(Self { entries })
    }
}

/// Wire set with a canonical, value-sorted representation.
///
/// Decode uses a prepaid `Vec<T>` and one stable O(n log n) sort followed by an
/// O(n) deduplication pass. The stable sort scratch is charged as
/// `len * size_of::<T>()` before sorting. The sorted invariant gives
/// order-independent `PartialEq` and deterministic encoding.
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

impl<T: Ord> WireSet<T> {
    pub(crate) fn contains(&self, value: &T) -> bool {
        self.values.binary_search(value).is_ok()
    }

    pub(crate) fn insert(&mut self, value: T) -> bool {
        match self.values.binary_search(&value) {
            Ok(_) => false,
            Err(index) => {
                self.values.insert(index, value);
                true
            }
        }
    }
}

impl<T> Deref for WireSet<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl<T: Ord> FromIterator<T> for WireSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut set = Self::new();
        for value in iter {
            set.insert(value);
        }
        set
    }
}

impl<T: Ord, const N: usize> From<[T; N]> for WireSet<T> {
    fn from(values: [T; N]) -> Self {
        values.into_iter().collect()
    }
}

impl<T: ThriftValue + Ord> ThriftValue for WireSet<T> {
    const WIRE_TYPE: WireType = WireType::Set;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.set_begin(T::WIRE_TYPE, self.values.len())?;
        for value in &self.values {
            value.encode(encoder)?;
        }
        Ok(())
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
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
        let mut values = Vec::new();
        values
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed {
                what: "set",
                size: allocation,
            })?;
        for _ in 0..len {
            values.push(T::decode(reader).await?);
        }
        reader.leave_container();

        reader.reserve_allocation(allocation)?;
        values.sort();
        values.dedup();
        Ok(Self { values })
    }
}
