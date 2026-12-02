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

fn small_outer(id: &str) -> Outer {
    Outer {
        id: id.to_owned(),
        inner: None,
        inners: None,
        tags: None,
        by_name: None,
        kind: None,
        numbers: None,
        payload: None,
        ratio: None,
        big: None,
        ints: None,
        choice: None,
        unknown_fields: Default::default(),
    }
}

#[tokio::test]
async fn result_without_outcome_preserves_reserved_unknown_fields() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::I32, 1).unwrap();
    body.write_i32(42).unwrap();
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("future").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let result: GetOuterResult = decode(&bytes).await;
    assert!(result.success.is_none());
    assert!(result.exception.is_none());
    assert_eq!(result.unknown_fields().len(), 2);

    let encoded = encode(&result);
    assert_eq!(encoded, bytes);
}

#[tokio::test]
async fn result_success_suppresses_reserved_unknown_fields() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::Struct, 0).unwrap();
    small_outer("outer").encode(&mut body).unwrap();
    // A mismatched exception id is retained as unknown but must not be
    // re-emitted next to a real success.
    body.field_begin(WireType::I32, 1).unwrap();
    body.write_i32(42).unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let result: GetOuterResult = decode(&bytes).await;
    assert!(result.success.is_some());
    assert!(result.exception.is_none());
    assert_eq!(result.unknown_fields().len(), 1);

    let encoded = encode(&result);
    let decoded: GetOuterResult = decode(&encoded).await;
    assert_eq!(decoded.success.as_ref().unwrap().id, "outer");
    assert!(decoded.exception.is_none());
    assert!(decoded.unknown_fields().is_empty());
}

#[tokio::test]
async fn result_later_matching_exception_wins() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::Struct, 0).unwrap();
    small_outer("outer").encode(&mut body).unwrap();
    body.field_begin(WireType::Struct, 1).unwrap();
    FixtureError {
        message: "missing".to_owned(),
        unknown_fields: Default::default(),
    }
    .encode(&mut body)
    .unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let result: GetOuterResult = decode(&bytes).await;
    assert!(result.success.is_none());
    let GetOuterError::NoSuchObject(error) = result.exception.as_ref().unwrap() else {
        panic!("expected NoSuchObject");
    };
    assert_eq!(error.message, "missing");

    let encoded = encode(&result);
    let decoded: GetOuterResult = decode(&encoded).await;
    assert!(decoded.success.is_none());
    assert!(matches!(
        decoded.exception,
        Some(GetOuterError::NoSuchObject(error)) if error.message == "missing"
    ));
}

#[tokio::test]
async fn union_mismatched_known_id_becomes_unknown_branch() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::I32, 1).unwrap();
    body.write_i32(7).unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let choice: Choice = decode(&bytes).await;
    assert!(choice.text.is_none());
    assert_eq!(choice.unknown_fields().len(), 1);
    assert_eq!(choice.unknown_fields().get(1).unwrap().ty(), WireType::I32);
    assert_eq!(encode(&choice), bytes);

    let mut changed = choice;
    changed.text = Some("known".to_owned());
    let encoded = encode(&changed);
    let decoded: Choice = decode(&encoded).await;
    assert_eq!(decoded.text.as_deref(), Some("known"));
    assert!(decoded.unknown_fields().is_empty());
}

#[tokio::test]
async fn union_last_field_wins_regardless_of_known_or_unknown() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("future").unwrap();
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("known").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let choice: Choice = decode(&bytes).await;
    assert_eq!(choice.text.as_deref(), Some("known"));
    assert!(choice.unknown_fields().is_empty());
    let encoded = encode(&choice);
    let decoded: Choice = decode(&encoded).await;
    assert_eq!(decoded.text.as_deref(), Some("known"));
    assert!(decoded.unknown_fields().is_empty());

    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("known").unwrap();
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("future").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let choice: Choice = decode(&bytes).await;
    assert!(choice.text.is_none());
    assert_eq!(choice.unknown_fields().len(), 1);

    // The later unknown branch wins; the earlier known field is not re-emitted.
    let mut expected = TBinaryEncoder::new(WireConfig::default());
    expected.field_begin(WireType::String, 99).unwrap();
    expected.write_string("future").unwrap();
    expected.field_stop().unwrap();
    let encoded = encode(&choice);
    assert_eq!(encoded, expected.into_bytes());

    let decoded: Choice = decode(&encoded).await;
    assert!(decoded.text.is_none());
    assert_eq!(decoded.unknown_fields().len(), 1);
}

#[tokio::test]
async fn result_duplicate_success_is_last_wins() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    body.field_begin(WireType::Struct, 0).unwrap();
    small_outer("first").encode(&mut body).unwrap();
    body.field_begin(WireType::Struct, 0).unwrap();
    small_outer("second").encode(&mut body).unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let result: GetOuterResult = decode(&bytes).await;
    assert_eq!(result.success.as_ref().unwrap().id, "second");
    assert!(result.exception.is_none());
    assert!(result.unknown_fields().is_empty());

    let encoded = encode(&result);
    let decoded: GetOuterResult = decode(&encoded).await;
    assert_eq!(decoded.success.as_ref().unwrap().id, "second");
}

#[tokio::test]
async fn result_duplicate_exception_is_last_wins() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    for message in ["first", "second"] {
        body.field_begin(WireType::Struct, 1).unwrap();
        FixtureError {
            message: message.to_owned(),
            unknown_fields: Default::default(),
        }
        .encode(&mut body)
        .unwrap();
    }
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let result: GetOuterResult = decode(&bytes).await;
    let GetOuterError::NoSuchObject(error) = result.exception.as_ref().unwrap() else {
        panic!("expected NoSuchObject");
    };
    assert_eq!(error.message, "second");
    assert!(result.success.is_none());

    let encoded = encode(&result);
    let decoded: GetOuterResult = decode(&encoded).await;
    assert!(matches!(
        decoded.exception,
        Some(GetOuterError::NoSuchObject(error)) if error.message == "second"
    ));
}

#[tokio::test]
async fn union_duplicate_known_branch_is_last_wins() {
    let mut body = TBinaryEncoder::new(WireConfig::default());
    for text in ["first", "second"] {
        body.field_begin(WireType::String, 1).unwrap();
        body.write_string(text).unwrap();
    }
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let choice: Choice = decode(&bytes).await;
    assert_eq!(choice.text.as_deref(), Some("second"));
    assert!(choice.unknown_fields().is_empty());

    let encoded = encode(&choice);
    let decoded: Choice = decode(&encoded).await;
    assert_eq!(decoded.text.as_deref(), Some("second"));
}
