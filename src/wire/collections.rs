use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use tokio::io::AsyncBufRead;

use super::error::WireError;
use super::reader::WireReader;
use super::types::WireType;
use super::value::ThriftValue;
use super::writer::TBinaryEncoder;

/// Extra per-entry charge for standard-library B-tree storage.
///
/// A B-tree node stores element slots together with child links and keeps nodes
/// at least half full after a split. The standard library does not expose its
/// node layout, so the decoder does not try to reproduce it. Instead it charges
/// three pointer words per occupied slot, on top of three copies of the logical
/// element size. That covers the child links and the half-full split slack for
/// ordinary fanout without reading private layout details.
const BTREE_ENTRY_OVERHEAD: usize = 3 * mem::size_of::<usize>();

/// Minimum number of slots charged for a non-empty B-tree.
///
/// The first insertion allocates a whole node even though only one element is
/// live. Reserve a fixed allowance for that node's unused capacity so a small
/// map cannot hide a disproportionately large node behind one entry. The value
/// is a conservative guard, not a copy of the standard library's private node
/// capacity. It is deliberately not part of the per-entry estimate: charging
/// it per element would multiply the bound for large maps and sets.
const BTREE_MIN_SLOT_CHARGE: usize = 16;

fn btree_allocation(element_size: usize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let per_entry = element_size
        .saturating_mul(3)
        .saturating_add(BTREE_ENTRY_OVERHEAD);
    len.max(BTREE_MIN_SLOT_CHARGE).saturating_mul(per_entry)
}

/// Allocation budget charged for decoding a map with at most `len` entries.
pub(crate) fn map_allocation<K, V>(len: usize) -> usize {
    btree_allocation(mem::size_of::<(K, V)>(), len)
}

/// Allocation budget charged for decoding a set with at most `len` members.
pub(crate) fn set_allocation<T>(len: usize) -> usize {
    btree_allocation(mem::size_of::<T>(), len)
}

impl<K, V> ThriftValue for BTreeMap<K, V>
where
    K: ThriftValue + Ord,
    V: ThriftValue,
{
    const WIRE_TYPE: WireType = WireType::Map;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.map_begin(K::WIRE_TYPE, V::WIRE_TYPE, self.len())?;
        for (key, value) in self {
            key.encode(encoder)?;
            value.encode(encoder)?;
        }
        encoder.map_end();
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

        // The wire length is an upper bound on the number of unique keys. The
        // budget is charged before the map allocates its first node; duplicate
        // keys may make the final tree smaller, but never larger than `len`.
        let allocation = map_allocation::<K, V>(len);
        reader.reserve_allocation(allocation)?;
        let mut map = BTreeMap::new();
        for _ in 0..len {
            let key = K::decode(reader).await?;
            let value = V::decode(reader).await?;
            // BTreeMap insertion keeps the last value for a duplicate key.
            map.insert(key, value);
        }
        reader.leave_container();
        Ok(map)
    }
}

impl<T> ThriftValue for BTreeSet<T>
where
    T: ThriftValue + Ord,
{
    const WIRE_TYPE: WireType = WireType::Set;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        encoder.set_begin(T::WIRE_TYPE, self.len())?;
        for value in self {
            value.encode(encoder)?;
        }
        encoder.set_end();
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

        // As with maps, the wire length bounds the final set size. Charge the
        // tree before the first insertion and keep the first equivalent member.
        let allocation = set_allocation::<T>(len);
        reader.reserve_allocation(allocation)?;
        let mut set = BTreeSet::new();
        for _ in 0..len {
            set.insert(T::decode(reader).await?);
        }
        reader.leave_container();
        Ok(set)
    }
}
