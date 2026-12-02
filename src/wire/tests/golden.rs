use super::models::*;
use super::support::{decode, encode};
use super::*;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../tests/fixtures/wire/", $name))
    };
}

fn string_from_unknown(bytes: &[u8]) -> String {
    let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    String::from_utf8(bytes[4..4 + len].to_vec()).unwrap()
}

#[tokio::test]
async fn outer_golden_roundtrip() {
    let bytes = fixture!("outer.bin");
    let outer: Outer = decode(bytes).await;

    assert_eq!(outer.id, "outer-1");
    let inner = outer.inner.as_ref().unwrap();
    assert_eq!(inner.name, "inner");
    assert_eq!(inner.value, Some(7));
    assert_eq!(inner.flag, Some(false));
    assert_eq!(inner.unknown_fields().len(), 1);
    assert_eq!(
        string_from_unknown(inner.unknown_fields().get(99).unwrap().bytes()),
        "inner-future"
    );

    let inners = outer.inners.as_ref().unwrap();
    assert_eq!(inners.len(), 2);
    assert_eq!(inners[0].name, "list-inner");
    assert_eq!(
        string_from_unknown(inners[0].unknown_fields().get(99).unwrap().bytes()),
        "list-future"
    );
    assert!(inners[1].unknown_fields().is_empty());

    assert_eq!(
        outer
            .tags
            .as_ref()
            .unwrap()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["tag-a".to_owned()]
    );

    let by_name = outer.by_name.as_ref().unwrap();
    assert_eq!(by_name.len(), 2);
    assert_eq!(by_name.get(&"a".to_owned()).unwrap().value, Some(10));
    assert_eq!(
        string_from_unknown(
            by_name
                .get(&"b".to_owned())
                .unwrap()
                .unknown_fields()
                .get(99)
                .unwrap()
                .bytes()
        ),
        "map-future"
    );

    // The fixture writes `FUTURE = 99`, which this model does not know.
    assert_eq!(outer.kind, Some(Kind::Unknown(99)));

    let numbers = outer.numbers.as_ref().unwrap();
    assert_eq!(numbers.get(&1).unwrap(), &vec!["one"]);
    assert_eq!(numbers.get(&2).unwrap(), &vec!["two", "second"]);

    assert_eq!(
        outer.payload.as_ref().unwrap().as_ref(),
        &[0x00, 0x01, 0xfe, 0xff]
    );
    assert_eq!(outer.ratio, Some(1.5));
    assert_eq!(outer.big, Some(1 << 40));
    assert_eq!(outer.ints, Some(vec![3, -1, 4]));

    let choice = outer.choice.as_ref().unwrap();
    assert!(choice.text.is_none());
    assert!(choice.number.is_none());
    assert!(choice.inner.is_none());
    assert_eq!(choice.unknown_fields().len(), 1);
    assert_eq!(
        choice.unknown_fields().get(99).unwrap().ty(),
        WireType::Struct
    );

    // Unknown fields 99..=103 survive at the outer level.
    let unknown = outer.unknown_fields();
    assert_eq!(unknown.len(), 5);
    assert_eq!(unknown.get(99).unwrap().ty(), WireType::String);
    assert_eq!(unknown.get(100).unwrap().ty(), WireType::Struct);
    assert_eq!(unknown.get(101).unwrap().ty(), WireType::Map);
    assert_eq!(unknown.get(102).unwrap().ty(), WireType::I32);
    assert_eq!(unknown.get(103).unwrap().ty(), WireType::List);

    assert_eq!(encode(&outer), bytes);
}

#[tokio::test]
async fn outer_known_union_branch_roundtrip() {
    let bytes = fixture!("outer_known_choice.bin");
    let outer: Outer = decode(bytes).await;
    let choice = outer.choice.as_ref().unwrap();
    let inner = choice.inner.as_ref().unwrap();
    assert_eq!(inner.name, "union-inner");
    assert_eq!(
        string_from_unknown(inner.unknown_fields().get(99).unwrap().bytes()),
        "union-future"
    );
    assert_eq!(encode(&outer), bytes);
}

#[tokio::test]
async fn unknown_union_branch_roundtrip() {
    let bytes = fixture!("choice_unknown.bin");
    let choice: Choice = decode(bytes).await;
    assert_eq!(choice.unknown_fields().len(), 1);
    assert_eq!(encode(&choice), bytes);
}

#[tokio::test]
async fn database_golden_roundtrip() {
    let bytes = fixture!("database.bin");
    let database: Database = decode(bytes).await;
    assert_eq!(database.name, "db");
    assert_eq!(database.description, "fixture database");
    assert_eq!(database.location_uri, "hdfs:///warehouse/db");
    assert_eq!(
        database.parameters,
        WireMap::from([("owner".to_owned(), "alice".to_owned())])
    );
    assert_eq!(database.owner_name.as_deref(), Some("alice"));
    assert_eq!(database.owner_type, Some(PrincipalType::ROLE));
    assert_eq!(database.catalog_name.as_deref(), Some("hive"));

    // Field 5 (`privileges`) is a nested map/list/struct shape unknown to this
    // model; it must survive byte-for-byte.
    let unknown = database.unknown_fields();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown.get(5).unwrap().ty(), WireType::Struct);
    assert!(unknown.get(5).unwrap().bytes().len() > 16);
    assert_eq!(encode(&database), bytes);
}

#[tokio::test]
async fn duplicate_known_field_id_is_last_wins() {
    let bytes = fixture!("duplicate_known.bin");
    let outer: Outer = decode(bytes).await;
    assert_eq!(outer.id, "second");
    assert!(outer.unknown_fields().is_empty());

    let encoded = encode(&outer);
    let decoded: Outer = decode(&encoded).await;
    assert_eq!(decoded.id, "second");
    assert_eq!(encoded.len(), 14); // field header + "second" + STOP
}

#[tokio::test]
async fn duplicate_unknown_field_id_is_last_wins() {
    let bytes = fixture!("duplicate_unknown.bin");
    let outer: Outer = decode(bytes).await;
    let unknown = outer.unknown_fields();
    assert_eq!(unknown.len(), 1);
    assert_eq!(
        string_from_unknown(unknown.get(99).unwrap().bytes()),
        "second"
    );

    let encoded = encode(&outer);
    let decoded: Outer = decode(&encoded).await;
    let unknown = decoded.unknown_fields();
    assert_eq!(unknown.len(), 1);
    assert_eq!(
        string_from_unknown(unknown.get(99).unwrap().bytes()),
        "second"
    );
}

#[tokio::test]
async fn type_mismatched_known_field_is_retained() {
    let bytes = fixture!("type_mismatch.bin");
    let outer: Outer = decode(bytes).await;
    assert_eq!(outer.id, "outer");
    assert!(outer.inner.is_none());
    let unknown = outer.unknown_fields();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown.get(2).unwrap().ty(), WireType::I32);

    // With the known field unset, the mismatched raw value is re-emitted.
    assert_eq!(encode(&outer), bytes);

    // Once the known field is set, it takes precedence over the raw value.
    let mut changed = outer;
    changed.inner = Some(Inner {
        name: "known".to_owned(),
        value: None,
        flag: None,
        unknown_fields: UnknownFields::default(),
    });
    let encoded = encode(&changed);
    let decoded: Outer = decode(&encoded).await;
    assert_eq!(decoded.inner.as_ref().unwrap().name, "known");
    assert!(decoded.unknown_fields().is_empty());
}
