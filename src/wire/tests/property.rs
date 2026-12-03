use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::OnceLock;

use quickcheck::{Arbitrary, Gen};
use tokio::runtime::{Builder, Runtime};

use super::models::*;
use super::support::{decode, encode};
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
struct GeneratedOuter(Outer);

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

        Self(Outer {
            id: string(g, 24),
            inner,
            inners,
            tags,
            by_name,
            kind: bool::arbitrary(g).then(|| {
                match g.choose(&[0u8, 1, 2]).expect("choose a kind") {
                    0 => Kind::ALPHA,
                    1 => Kind::BETA,
                    _ => Kind::Unknown(i32::arbitrary(g)),
                }
            }),
            numbers,
            payload: bool::arbitrary(g).then(|| bytes(g, 32)),
            ratio: bool::arbitrary(g).then(|| f64::from(i32::arbitrary(g)) / 1000.0),
            big: bool::arbitrary(g).then(|| i64::arbitrary(g)),
            ints: bool::arbitrary(g).then(|| {
                let count = *g.choose(&[0usize, 1, 2, 4]).expect("choose an int count");
                (0..count).map(|_| i32::arbitrary(g)).collect()
            }),
            choice,
            unknown_fields: unknown_fields(g),
        })
    }
}

fn unknown_snapshot(fields: &UnknownFields) -> Vec<(i16, WireType, Vec<u8>)> {
    (0..256)
        .filter_map(|id| {
            fields
                .get(id as i16)
                .map(|field| (id as i16, field.ty(), field.bytes().to_vec()))
        })
        .collect()
}

#[test]
fn generated_outer_roundtrips_and_reencodes_identically() {
    fn property(value: GeneratedOuter) -> bool {
        let bytes = encode(&value.0);
        let decoded: Outer = run(decode(&bytes));
        decoded == value.0 && encode(&decoded) == bytes
    }

    quickcheck::quickcheck(property as fn(GeneratedOuter) -> bool);
}

#[test]
fn unknown_fields_survive_known_field_mutation() {
    fn property(value: GeneratedOuter) -> bool {
        let bytes = encode(&value.0);
        let mut decoded: Outer = run(decode(&bytes));
        let expected = unknown_snapshot(&decoded.unknown_fields);

        decoded.id.push_str("-mutated");
        let roundtrip: Outer = run(decode(&encode(&decoded)));
        roundtrip.id == decoded.id && unknown_snapshot(&roundtrip.unknown_fields) == expected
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
        Self {
            entries: (0..entry_count)
                .map(|_| (string(g, 12), i32::arbitrary(g)))
                .collect(),
            members: (0..member_count).map(|_| string(g, 12)).collect(),
        }
    }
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
        let map: BTreeMap<String, i32> = run(decode(&map_body.into_bytes()));
        let expected_map: BTreeMap<String, i32> = value.entries.into_iter().collect();
        if map != expected_map {
            return false;
        }
        let encoded = encode(&map);
        let decoded: BTreeMap<String, i32> = run(decode(&encoded));
        if decoded != map || encode(&decoded) != encoded {
            return false;
        }

        let mut set_body = TBinaryEncoder::new(WireConfig::default());
        set_body
            .set_begin(WireType::String, value.members.len())
            .expect("start the set");
        for member in &value.members {
            set_body.write_string(member).expect("write the set member");
        }
        set_body.set_end();
        let set: BTreeSet<String> = run(decode(&set_body.into_bytes()));
        let expected_set: BTreeSet<String> = value.members.into_iter().collect();
        if set != expected_set {
            return false;
        }
        let encoded = encode(&set);
        let decoded: BTreeSet<String> = run(decode(&encoded));
        decoded == set && encode(&decoded) == encoded
    }

    quickcheck::quickcheck(property as fn(GeneratedMapSet) -> bool);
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
