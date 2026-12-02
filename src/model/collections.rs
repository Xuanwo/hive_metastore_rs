//! Public map and set containers for HMS models.
//!
//! Both containers keep a canonical sorted representation. The wire codec uses
//! the same representation, so model values can be compared and encoded
//! deterministically without depending on Thrift map/set iteration order.

use std::borrow::Borrow;
use std::ops::Deref;

use tokio::io::AsyncBufRead;

use crate::wire::{TBinaryEncoder, ThriftValue, WireError, WireMap, WireReader, WireSet, WireType};

/// A canonical, key-sorted map used by HMS models.
///
/// Iteration is deterministic and independent of wire order. Duplicate wire
/// keys keep the last value.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Map<K, V> {
    inner: WireMap<K, V>,
}

impl<K, V> Map<K, V> {
    /// Creates an empty map.
    pub fn new() -> Self {
        Self {
            inner: WireMap::new(),
        }
    }

    /// Returns the number of entries.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns `true` when the map has no entries.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Iterates over key-value pairs in canonical key order.
    pub fn iter(&self) -> std::slice::Iter<'_, (K, V)> {
        self.inner.iter()
    }

    /// Iterates over values in canonical key order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.inner.values()
    }
}

impl<K: Ord, V> Map<K, V> {
    /// Returns the value for `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.inner.get(key)
    }

    /// Returns `true` when `key` is present.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.inner.contains_key(key)
    }

    /// Inserts a key-value pair, replacing and returning an existing value.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.inner.insert(key, value)
    }

    /// Removes `key` and returns its value.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.inner.remove(key)
    }
}

impl<K, V> Deref for Map<K, V> {
    type Target = [(K, V)];

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for Map<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        Self {
            inner: WireMap::from_iter(iter),
        }
    }
}

impl<K: Ord, V, const N: usize> From<[(K, V); N]> for Map<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K: ThriftValue + Ord, V: ThriftValue> ThriftValue for Map<K, V> {
    const WIRE_TYPE: WireType = WireType::Map;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        self.inner.encode(encoder)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        Ok(Self {
            inner: WireMap::decode(reader).await?,
        })
    }
}

/// A canonical, value-sorted set used by HMS models.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Set<T> {
    inner: WireSet<T>,
}

impl<T> Set<T> {
    /// Creates an empty set.
    pub fn new() -> Self {
        Self {
            inner: WireSet::new(),
        }
    }

    /// Returns the number of members.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns `true` when the set has no members.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Iterates over members in canonical value order.
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.inner.iter()
    }
}

impl<T: Ord> Set<T> {
    /// Returns `true` when `value` is a member.
    pub fn contains(&self, value: &T) -> bool {
        self.inner.contains(value)
    }

    /// Inserts a member and returns whether it was newly added.
    pub fn insert(&mut self, value: T) -> bool {
        self.inner.insert(value)
    }

    /// Removes `value` and returns whether it was present.
    pub fn remove(&mut self, value: &T) -> bool {
        self.inner.remove(value)
    }
}

impl<T> Deref for Set<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T: Ord> FromIterator<T> for Set<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self {
            inner: WireSet::from_iter(iter),
        }
    }
}

impl<T: Ord, const N: usize> From<[T; N]> for Set<T> {
    fn from(values: [T; N]) -> Self {
        values.into_iter().collect()
    }
}

impl<T: ThriftValue + Ord> ThriftValue for Set<T> {
    const WIRE_TYPE: WireType = WireType::Set;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        self.inner.encode(encoder)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        Ok(Self {
            inner: WireSet::decode(reader).await?,
        })
    }
}
