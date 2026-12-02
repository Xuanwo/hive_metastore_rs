use super::models::*;
use super::support::{decode, encode};
use super::*;

#[tokio::test]
async fn optional_bool_presence_survives_roundtrip() {
    let unset = Inner {
        name: "n".to_owned(),
        value: None,
        flag: None,
        unknown_fields: Default::default(),
    };
    let explicit_false = Inner {
        name: "n".to_owned(),
        value: None,
        flag: Some(false),
        unknown_fields: Default::default(),
    };

    let unset_bytes = encode(&unset);
    let explicit_bytes = encode(&explicit_false);
    assert_ne!(unset_bytes, explicit_bytes);
    assert!(!unset_bytes.windows(4).any(|window| window == [2, 0, 3, 0]));
    assert!(
        explicit_bytes
            .windows(4)
            .any(|window| window == [2, 0, 3, 0])
    );

    let decoded_unset: Inner = decode(&unset_bytes).await;
    let decoded_explicit: Inner = decode(&explicit_bytes).await;
    assert_eq!(decoded_unset.flag, None);
    assert_eq!(decoded_explicit.flag, Some(false));
}

#[tokio::test]
async fn known_field_wins_over_mismatched_duplicate() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("outer").unwrap();
    body.field_begin(WireType::Struct, 2).unwrap();
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("known").unwrap();
    body.field_stop().unwrap();
    // Same field id with a mismatched wire type after the valid value.
    body.field_begin(WireType::I32, 2).unwrap();
    body.write_i32(42).unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let outer: Outer = decode(&bytes).await;
    assert_eq!(outer.inner.as_ref().unwrap().name, "known");
    assert_eq!(outer.unknown_fields().len(), 1);
    assert_eq!(outer.unknown_fields().get(2).unwrap().ty(), WireType::I32);

    let encoded = encode(&outer);
    let decoded: Outer = decode(&encoded).await;
    assert_eq!(decoded.inner.as_ref().unwrap().name, "known");
    assert!(decoded.unknown_fields().is_empty());
    assert!(
        !encoded
            .windows(6)
            .any(|window| window == [8, 0, 2, 0, 0, 42])
    );
}
