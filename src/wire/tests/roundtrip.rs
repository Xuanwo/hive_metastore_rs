use super::models::*;
use super::support::{decode, encode};
use super::*;

#[tokio::test]
async fn struct_roundtrip() {
    let inner = Inner {
        name: "inner".to_owned(),
        value: Some(7),
        flag: Some(false),
        unknown_fields: UnknownFields::default(),
    };
    let outer = Outer {
        id: "outer".to_owned(),
        inner: Some(inner),
        inners: None,
        tags: Some(BTreeSet::from(["a".to_owned(), "b".to_owned()])),
        by_name: None,
        kind: Some(Kind::BETA),
        numbers: None,
        payload: Some(vec![1, 2, 3]),
        ratio: None,
        big: None,
        ints: None,
        choice: None,
        unknown_fields: UnknownFields::default(),
    };
    let bytes = encode(&outer);
    let decoded: Outer = decode(&bytes).await;
    assert_eq!(decoded, outer);
    assert_eq!(encode(&decoded), bytes);
}

#[tokio::test]
async fn binary_fields_use_string_wire_type_and_byte_lists_stay_lists() {
    let value = BinaryFields {
        binary_data: Some(vec![0x00, 0x01, 0xfe, 0xff]),
        byte_list: Some(vec![-1, 0, 1]),
        required_binary_data: vec![0x7f, 0x80],
        unknown_fields: UnknownFields::default(),
    };
    let bytes = encode(&value);

    assert!(
        bytes
            .windows(3)
            .any(|window| window == [WireType::String.as_u8(), 0, 1]),
        "binary field 1 must use the string wire type"
    );
    assert!(
        bytes
            .windows(3)
            .any(|window| window == [WireType::List.as_u8(), 0, 2]),
        "list<byte> field 2 must use the list wire type"
    );
    assert!(
        bytes
            .windows(3)
            .any(|window| window == [WireType::String.as_u8(), 0, 3]),
        "required binary field 3 must use the string wire type"
    );

    let decoded: BinaryFields = decode(&bytes).await;
    assert_eq!(decoded, value);

    let absent = BinaryFields {
        binary_data: None,
        byte_list: None,
        required_binary_data: Vec::new(),
        unknown_fields: UnknownFields::default(),
    };
    let explicit_empty = BinaryFields {
        binary_data: Some(Vec::new()),
        byte_list: None,
        required_binary_data: Vec::new(),
        unknown_fields: UnknownFields::default(),
    };
    assert_ne!(encode(&absent), encode(&explicit_empty));
    let decoded_absent: BinaryFields = decode(&encode(&absent)).await;
    let decoded_empty: BinaryFields = decode(&encode(&explicit_empty)).await;
    assert_eq!(decoded_absent.binary_data, None);
    assert_eq!(decoded_empty.binary_data, Some(Vec::new()));
}
