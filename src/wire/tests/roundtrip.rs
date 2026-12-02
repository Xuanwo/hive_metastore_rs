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
        tags: Some(["a".to_owned(), "b".to_owned()].into_iter().collect()),
        by_name: None,
        kind: Some(Kind::BETA),
        numbers: None,
        payload: Some(Binary(vec![1, 2, 3])),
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
