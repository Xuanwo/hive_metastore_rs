use std::borrow::Borrow;
use std::mem;
use std::ops::Deref;

use tokio::io::AsyncBufRead;

use super::error::WireError;
use super::reader::WireReader;
use super::types::WireType;
use super::value::ThriftValue;
use super::writer::TBinaryEncoder;

struct MapEntry<K, V> {
    key: K,
    value: V,
    ordinal: usize,
}

struct SetEntry<T> {
    value: T,
    ordinal: usize,
}

/// Decode scratch bytes for one map entry.
#[cfg(test)]
pub(crate) fn map_entry_storage<K, V>() -> usize {
    mem::size_of::<MapEntry<K, V>>()
}

/// Canonicalize map entries in place: sort by key then wire ordinal, and keep
/// the first key position with the last duplicate value.
///
/// `sort_unstable_by` is in-place and does not allocate heap scratch. The wire
/// ordinal gives a total order among equal keys, so the result is deterministic
/// across Rust versions and types.
fn canonicalize_map<K: Ord, V>(entries: &mut Vec<MapEntry<K, V>>) {
    entries.sort_unstable_by(|left, right| {
        left.key
            .cmp(&right.key)
            .then_with(|| left.ordinal.cmp(&right.ordinal))
    });
    entries.dedup_by(|left, right| {
        if left.key == right.key {
            mem::swap(&mut left.value, &mut right.value);
            true
        } else {
            false
        }
    });
}

fn into_map_entries<K, V>(entries: Vec<MapEntry<K, V>>) -> Vec<(K, V)> {
    entries
        .into_iter()
        .map(|entry| (entry.key, entry.value))
        .collect()
}

fn try_into_map_entries<K, V>(entries: Vec<MapEntry<K, V>>) -> Result<Vec<(K, V)>, WireError> {
    let mut canonical = Vec::new();
    canonical
        .try_reserve_exact(entries.len())
        .map_err(|_| WireError::AllocationFailed {
            what: "canonical map",
            size: entries.len().saturating_mul(mem::size_of::<(K, V)>()),
        })?;
    for entry in entries {
        canonical.push((entry.key, entry.value));
    }
    Ok(canonical)
}

/// Canonicalize set entries in place: sort by value then wire ordinal, and keep
/// the first equivalent member.
fn canonicalize_set<T: Ord>(entries: &mut Vec<SetEntry<T>>) {
    entries.sort_unstable_by(|left, right| {
        left.value
            .cmp(&right.value)
            .then_with(|| left.ordinal.cmp(&right.ordinal))
    });
    entries.dedup_by(|left, right| left.value == right.value);
}

fn into_set_values<T>(entries: Vec<SetEntry<T>>) -> Vec<T> {
    entries.into_iter().map(|entry| entry.value).collect()
}

fn try_into_set_values<T>(entries: Vec<SetEntry<T>>) -> Result<Vec<T>, WireError> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(entries.len())
        .map_err(|_| WireError::AllocationFailed {
            what: "canonical set",
            size: entries.len().saturating_mul(mem::size_of::<T>()),
        })?;
    for entry in entries {
        values.push(entry.value);
    }
    Ok(values)
}

/// Wire map with a canonical, key-sorted representation.
///
/// The wire layer deliberately uses a prepaid `Vec<(K, V)>` instead of a
/// standard B-tree. Heap usage is the vector capacity times
/// `size_of::<(K, V)>()`, with no hidden node layout. Decode pushes every wire
/// entry into an ordinal-tagged scratch vector, then uses one in-place
/// `sort_unstable_by` and one in-place deduplication pass. No stable-sort heap
/// scratch is assumed. The wire ordinal tie-break keeps the first key position
/// and makes the last duplicate value win deterministically. Conversion to the
/// canonical `Vec<(K, V)>` is charged separately.
///
/// The sorted invariant makes `PartialEq` order-independent and encoding
/// deterministic.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WireMap<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> WireMap<K, V> {
    /// Creates an empty map.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Returns the number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the map has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterates over key-value pairs in canonical key order.
    pub fn iter(&self) -> std::slice::Iter<'_, (K, V)> {
        self.entries.iter()
    }

    /// Iterates over values in canonical key order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }
}

impl<K: Ord, V> WireMap<K, V> {
    /// Returns the value for `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.entries
            .binary_search_by(|(candidate, _)| candidate.borrow().cmp(key))
            .ok()
            .map(|index| &self.entries[index].1)
    }

    /// Returns `true` when `key` is present.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.entries
            .binary_search_by(|(candidate, _)| candidate.borrow().cmp(key))
            .is_ok()
    }

    /// Inserts a key-value pair, replacing and returning an existing value.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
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

    /// Removes `key` and returns its value.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.entries
            .binary_search_by(|(candidate, _)| candidate.borrow().cmp(key))
            .ok()
            .map(|index| self.entries.remove(index).1)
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
        let mut entries: Vec<MapEntry<K, V>> = iter
            .into_iter()
            .enumerate()
            .map(|(ordinal, (key, value))| MapEntry {
                key,
                value,
                ordinal,
            })
            .collect();
        canonicalize_map(&mut entries);
        Self {
            entries: into_map_entries(entries),
        }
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

        let entry_size = mem::size_of::<MapEntry<K, V>>();
        let entry_allocation = len.saturating_mul(entry_size);
        reader.reserve_allocation(entry_allocation)?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed {
                what: "map entries",
                size: entry_allocation,
            })?;
        for ordinal in 0..len {
            let key = K::decode(reader).await?;
            let value = V::decode(reader).await?;
            entries.push(MapEntry {
                key,
                value,
                ordinal,
            });
        }
        reader.leave_container();

        canonicalize_map(&mut entries);

        let canonical_allocation = entries.len().saturating_mul(mem::size_of::<(K, V)>());
        reader.reserve_allocation(canonical_allocation)?;
        let entries = try_into_map_entries(entries)?;
        Ok(Self { entries })
    }
}

/// Wire set with a canonical, value-sorted representation.
///
/// Decode uses an ordinal-tagged prepaid scratch vector and one in-place
/// `sort_unstable_by` plus one in-place deduplication pass. The first equivalent
/// wire member is kept. The canonical `Vec<T>` conversion is charged
/// separately. The sorted invariant gives order-independent `PartialEq` and
/// deterministic encoding.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WireSet<T> {
    values: Vec<T>,
}

impl<T> WireSet<T> {
    /// Creates an empty set.
    pub fn new() -> Self {
        Self { values: Vec::new() }
    }

    /// Returns the number of members.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns `true` when the set has no members.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Iterates over members in canonical value order.
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.values.iter()
    }
}

impl<T: Ord> WireSet<T> {
    /// Returns `true` when `value` is a member.
    pub fn contains(&self, value: &T) -> bool {
        self.values.binary_search(value).is_ok()
    }

    /// Inserts a member and returns whether it was newly added.
    pub fn insert(&mut self, value: T) -> bool {
        match self.values.binary_search(&value) {
            Ok(_) => false,
            Err(index) => {
                self.values.insert(index, value);
                true
            }
        }
    }

    /// Removes `value` and returns whether it was present.
    pub fn remove(&mut self, value: &T) -> bool {
        self.values
            .binary_search(value)
            .ok()
            .map(|index| self.values.remove(index))
            .is_some()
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
        let mut entries: Vec<SetEntry<T>> = iter
            .into_iter()
            .enumerate()
            .map(|(ordinal, value)| SetEntry { value, ordinal })
            .collect();
        canonicalize_set(&mut entries);
        Self {
            values: into_set_values(entries),
        }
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

        let entry_size = mem::size_of::<SetEntry<T>>();
        let entry_allocation = len.saturating_mul(entry_size);
        reader.reserve_allocation(entry_allocation)?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(len)
            .map_err(|_| WireError::AllocationFailed {
                what: "set entries",
                size: entry_allocation,
            })?;
        for ordinal in 0..len {
            entries.push(SetEntry {
                value: T::decode(reader).await?,
                ordinal,
            });
        }
        reader.leave_container();

        canonicalize_set(&mut entries);

        let canonical_allocation = entries.len().saturating_mul(mem::size_of::<T>());
        reader.reserve_allocation(canonical_allocation)?;
        let values = try_into_set_values(entries)?;
        Ok(Self { values })
    }
}
