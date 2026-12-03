use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::future::Future;
use std::sync::OnceLock;

use quickcheck::{Arbitrary, Gen};
use tokio::runtime::{Builder, Runtime};

use super::models::*;
use super::support::encode;
use super::*;
use crate::wire::{WireError, read_response_framed, read_response_payload};

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        Builder::new_current_thread()
            .build()
            .expect("build the property-test runtime")
    })
}

fn run<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

fn string(g: &mut Gen, max_chars: usize) -> String {
    let value = String::arbitrary(g);
    if value.chars().count() > max_chars {
        value.chars().take(max_chars).collect()
    } else {
        value
    }
}

fn bytes(g: &mut Gen, max_len: usize) -> Vec<u8> {
    let mut value = Vec::<u8>::arbitrary(g);
    value.truncate(max_len);
    value
}

fn unknown_fields(g: &mut Gen) -> UnknownFields {
    let mut fields = UnknownFields::default();
    let count = *g
        .choose(&[0usize, 1, 2, 3])
        .expect("choose an unknown count");
    for index in 0..count {
        let id = 200 + index as i16;
        match *g.choose(&[0u8, 1, 2, 3]).expect("choose an unknown type") {
            0 => fields
                .insert(id, WireType::String, encode(&string(g, 16)))
                .expect("insert an unknown string"),
            1 => fields
                .insert(id, WireType::I32, encode(&i32::arbitrary(g)))
                .expect("insert an unknown i32"),
            2 => fields
                .insert(
                    id,
                    WireType::List,
                    encode(&vec![string(g, 8), string(g, 8)]),
                )
                .expect("insert an unknown list"),
            _ => fields
                .insert(id, WireType::Struct, encode(&arbitrary_inner(g)))
                .expect("insert an unknown struct"),
        }
    }
    fields
}

fn arbitrary_inner(g: &mut Gen) -> Inner {
    Inner {
        name: string(g, 24),
        value: bool::arbitrary(g).then(|| i32::arbitrary(g)),
        flag: bool::arbitrary(g).then(|| bool::arbitrary(g)),
        unknown_fields: unknown_fields(g),
    }
}

#[derive(Clone, Debug)]
struct GeneratedOuter {
    outer: Outer,
    expected_unknown: UnknownFields,
}

impl Arbitrary for GeneratedOuter {
    fn arbitrary(g: &mut Gen) -> Self {
        let inner = bool::arbitrary(g).then(|| arbitrary_inner(g));
        let inners = bool::arbitrary(g).then(|| {
            let count = *g.choose(&[0usize, 1, 2, 3]).expect("choose an inner count");
            (0..count).map(|_| arbitrary_inner(g)).collect()
        });
        let tags = bool::arbitrary(g).then(|| {
            let count = *g.choose(&[0usize, 1, 2, 3]).expect("choose a tag count");
            (0..count)
                .map(|_| string(g, 16))
                .collect::<BTreeSet<String>>()
        });
        let by_name = bool::arbitrary(g).then(|| {
            let count = *g.choose(&[0usize, 1, 2, 3]).expect("choose a map count");
            (0..count)
                .map(|_| (string(g, 12), arbitrary_inner(g)))
                .collect::<BTreeMap<String, Inner>>()
        });
        let numbers = bool::arbitrary(g).then(|| {
            let count = *g.choose(&[0usize, 1, 2, 3]).expect("choose a number count");
            (0..count)
                .map(|_| (i32::arbitrary(g), vec![string(g, 8), string(g, 8)]))
                .collect::<BTreeMap<i32, Vec<String>>>()
        });
        let choice = match g.choose(&[0u8, 1, 2, 3]).expect("choose a union branch") {
            0 => None,
            1 => Some(Choice {
                text: Some(string(g, 16)),
                number: None,
                inner: None,
                unknown_fields: UnknownFields::default(),
            }),
            2 => Some(Choice {
                text: None,
                number: Some(i64::arbitrary(g)),
                inner: None,
                unknown_fields: UnknownFields::default(),
            }),
            _ => Some(Choice {
                text: None,
                number: None,
                inner: Some(arbitrary_inner(g)),
                unknown_fields: UnknownFields::default(),
            }),
        };

        let expected_unknown = unknown_fields(g);
        let outer = Outer {
            id: string(g, 24),
            inner,
            inners,
            tags,
            by_name,
            kind: bool::arbitrary(g).then(|| Kind::from_i32(i32::arbitrary(g))),
            numbers,
            payload: bool::arbitrary(g).then(|| bytes(g, 32)),
            ratio: bool::arbitrary(g).then(|| f64::from(i32::arbitrary(g)) / 1000.0),
            big: bool::arbitrary(g).then(|| i64::arbitrary(g)),
            ints: bool::arbitrary(g).then(|| {
                let count = *g.choose(&[0usize, 1, 2, 4]).expect("choose an int count");
                (0..count).map(|_| i32::arbitrary(g)).collect()
            }),
            choice,
            unknown_fields: expected_unknown.clone(),
        };
        Self {
            outer,
            expected_unknown,
        }
    }
}

fn encode_with<T: ThriftValue>(value: &T, config: WireConfig) -> Result<Vec<u8>, WireError> {
    let mut encoder = TBinaryEncoder::new(config);
    value.encode(&mut encoder)?;
    Ok(encoder.into_bytes())
}

async fn decode_with<T: ThriftValue>(bytes: &[u8], config: WireConfig) -> Result<T, WireError> {
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    Box::pin(T::decode(&mut reader)).await
}

fn is_decode_budget_refusal(error: &WireError) -> bool {
    matches!(
        error,
        WireError::AllocationLimitExceeded { .. } | WireError::MessageBytesLimitExceeded { .. }
    )
}

fn is_encode_budget_refusal(error: &WireError) -> bool {
    matches!(
        error,
        WireError::EncodeMessageLimitExceeded { .. }
            | WireError::FieldBytesLimitExceeded { .. }
            | WireError::ContainerLengthLimitExceeded { .. }
    )
}

/// Encodes and decodes a value, returning it with the bytes that produced it.
///
/// A normalized value may need more than its original decode allocation
/// budget when it is encoded again, so that refusal is not a test failure.
fn round_trip<T>(value: &T) -> Option<(T, Vec<u8>)>
where
    T: ThriftValue + PartialEq + Debug,
{
    let config = WireConfig::default();
    let bytes = match encode_with(value, config) {
        Ok(bytes) => bytes,
        Err(error) if is_encode_budget_refusal(&error) => return None,
        Err(error) => panic!("unexpected encode error: {error:?}"),
    };
    match run(decode_with::<T>(&bytes, config)) {
        Ok(decoded) => {
            assert_eq!(decoded, *value, "a value must decode to itself");
            Some((decoded, bytes))
        }
        Err(error) if is_decode_budget_refusal(&error) => None,
        Err(error) => panic!("unexpected decode error: {error:?}"),
    }
}

#[test]
fn generated_outer_roundtrips_and_reencodes_identically() {
    fn property(value: GeneratedOuter) -> bool {
        let Some((decoded, bytes)) = round_trip(&value.outer) else {
            return true;
        };
        if decoded.unknown_fields != value.expected_unknown {
            return false;
        }
        match encode_with(&decoded, WireConfig::default()) {
            Ok(reencoded) => reencoded == bytes,
            Err(error) => is_encode_budget_refusal(&error),
        }
    }

    quickcheck::quickcheck(property as fn(GeneratedOuter) -> bool);
}

#[test]
fn unknown_fields_survive_known_field_mutation() {
    fn property(value: GeneratedOuter) -> bool {
        let Some((mut decoded, _bytes)) = round_trip(&value.outer) else {
            return true;
        };
        if decoded.unknown_fields != value.expected_unknown {
            return false;
        }

        decoded.id.push_str("-mutated");
        let Some((roundtrip, _bytes)) = round_trip(&decoded) else {
            return true;
        };
        roundtrip.id == decoded.id && roundtrip.unknown_fields == value.expected_unknown
    }

    quickcheck::quickcheck(property as fn(GeneratedOuter) -> bool);
}

#[derive(Clone, Debug)]
struct GeneratedMapSet {
    entries: Vec<(String, i32)>,
    members: Vec<String>,
}

impl Arbitrary for GeneratedMapSet {
    fn arbitrary(g: &mut Gen) -> Self {
        let entry_count = *g.choose(&[0usize, 1, 2, 4, 8]).expect("choose a map size");
        let member_count = *g.choose(&[0usize, 1, 2, 4, 8]).expect("choose a set size");
        let mut entries: Vec<(String, i32)> = (0..entry_count)
            .map(|_| (string(g, 12), i32::arbitrary(g)))
            .collect();
        let mut members: Vec<String> = (0..member_count).map(|_| string(g, 12)).collect();

        // Keep at least one duplicate so the last-wins map and first-wins set
        // contracts are exercised on every non-empty case.
        if let Some((key, _)) = entries.first().cloned() {
            entries.push((key, i32::arbitrary(g)));
        }
        if let Some(member) = members.first().cloned() {
            members.push(member);
        }

        Self { entries, members }
    }
}

fn expected_map_wire(map: &BTreeMap<String, i32>) -> Vec<u8> {
    let mut encoder = TBinaryEncoder::new(WireConfig::default());
    encoder
        .map_begin(WireType::String, WireType::I32, map.len())
        .expect("start the expected map");
    for (key, value) in map {
        encoder.write_string(key).expect("write the expected key");
        encoder.write_i32(*value).expect("write the expected value");
    }
    encoder.map_end();
    encoder.into_bytes()
}

fn expected_set_wire(set: &BTreeSet<String>) -> Vec<u8> {
    let mut encoder = TBinaryEncoder::new(WireConfig::default());
    encoder
        .set_begin(WireType::String, set.len())
        .expect("start the expected set");
    for member in set {
        encoder
            .write_string(member)
            .expect("write the expected member");
    }
    encoder.set_end();
    encoder.into_bytes()
}

#[test]
fn map_and_set_decode_to_canonical_order() {
    fn property(value: GeneratedMapSet) -> bool {
        let mut map_body = TBinaryEncoder::new(WireConfig::default());
        map_body
            .map_begin(WireType::String, WireType::I32, value.entries.len())
            .expect("start the map");
        for (key, item) in &value.entries {
            map_body.write_string(key).expect("write the map key");
            map_body.write_i32(*item).expect("write the map value");
        }
        map_body.map_end();
        let map: BTreeMap<String, i32> =
            run(decode_with(&map_body.into_bytes(), WireConfig::default())).expect("decode map");
        let expected_map: BTreeMap<String, i32> = value.entries.into_iter().collect();
        if map != expected_map {
            return false;
        }
        if encode_with(&map, WireConfig::default()).expect("encode map") != expected_map_wire(&map)
        {
            return false;
        }
        let decoded: BTreeMap<String, i32> = run(decode_with(
            &expected_map_wire(&expected_map),
            WireConfig::default(),
        ))
        .expect("decode expected map");
        decoded == expected_map
    }

    fn set_property(value: GeneratedMapSet) -> bool {
        let mut set_body = TBinaryEncoder::new(WireConfig::default());
        set_body
            .set_begin(WireType::String, value.members.len())
            .expect("start the set");
        for member in &value.members {
            set_body.write_string(member).expect("write the set member");
        }
        set_body.set_end();
        let set: BTreeSet<String> =
            run(decode_with(&set_body.into_bytes(), WireConfig::default())).expect("decode set");
        let expected_set: BTreeSet<String> = value.members.into_iter().collect();
        if set != expected_set {
            return false;
        }
        if encode_with(&set, WireConfig::default()).expect("encode set") != expected_set_wire(&set)
        {
            return false;
        }
        let decoded: BTreeSet<String> = run(decode_with(
            &expected_set_wire(&expected_set),
            WireConfig::default(),
        ))
        .expect("decode expected set");
        decoded == expected_set
    }

    quickcheck::quickcheck(property as fn(GeneratedMapSet) -> bool);
    quickcheck::quickcheck(set_property as fn(GeneratedMapSet) -> bool);
}

fn bounded_config() -> WireConfig {
    WireConfig {
        max_message_bytes: 4096,
        max_field_bytes: 1024,
        max_container_len: 64,
        max_depth: 8,
        max_allocated_bytes: 8192,
        max_unknown_bytes: 1024,
        ..WireConfig::default()
    }
}

async fn try_decode_with<T: ThriftValue>(bytes: &[u8], config: WireConfig) -> Result<T, WireError> {
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    Box::pin(T::decode(&mut reader)).await
}

#[test]
fn bounded_arbitrary_bytes_hit_the_decoders_without_panicking() {
    fn property(mut data: Vec<u8>) -> bool {
        data.truncate(4096);
        let config = bounded_config();
        run(async {
            let _: Result<Outer, _> = try_decode_with(&data, config).await;
            let _: Result<Database, _> = try_decode_with(&data, config).await;
            let _ = read_response_payload::<GetOuterResult>(&data, config, "get_outer", 7).await;

            let mut input = data.as_slice();
            let _ = read_response_framed::<_, GetOuterResult>(
                &mut input,
                config,
                "get_outer",
                7,
                data.len(),
            )
            .await;
            let mut input = data.as_slice();
            let _ = read_response_framed::<_, GetOuterResult>(
                &mut input,
                config,
                "get_outer",
                7,
                data.len() / 2,
            )
            .await;
        });
        true
    }

    quickcheck::quickcheck(property as fn(Vec<u8>) -> bool);
}
