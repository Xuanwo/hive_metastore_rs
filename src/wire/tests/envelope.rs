use crate::wire::{
    ApplicationExceptionKind, MessageType, Reply, WireError, WireType, read_request, read_response,
    write_application_exception, write_request, write_response,
};

use super::models::*;
use super::support::{config, encode};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../tests/fixtures/wire/", $name))
    };
}

#[tokio::test]
async fn call_envelope() {
    let bytes = fixture!("call.bin");
    let mut input = &bytes[..];
    let (header, args): (_, GetOuterArgs) = read_request(&mut input, config()).await.unwrap();
    assert_eq!(header.method, "get_outer");
    assert_eq!(header.message_type, MessageType::Call);
    assert_eq!(header.seqid, 7);
    assert_eq!(args.id, "outer-1");
}

#[tokio::test]
async fn legacy_call_requires_lenient_or_strict_policy() {
    let bytes = fixture!("call_legacy.bin");

    let mut input = &bytes[..];
    let (header, args): (_, GetOuterArgs) = read_request(&mut input, config()).await.unwrap();
    assert_eq!(header.method, "get_outer");
    assert_eq!(args.id, "outer-1");

    let mut input = &bytes[..];
    let mut strict = config();
    strict.strict_read = true;
    let error = read_request::<_, GetOuterArgs>(&mut input, strict)
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::LegacyMessageDisallowed));
}

#[tokio::test]
async fn unsupported_message_version_is_rejected() {
    let bytes = fixture!("call_bad_version.bin");
    let mut input = &bytes[..];
    let error = read_request::<_, GetOuterArgs>(&mut input, config())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::InvalidMessageVersion { version } if version == 0x8002_0001
    ));
}

#[tokio::test]
async fn reply_with_success_value() {
    let bytes = fixture!("reply.bin");
    let mut input = &bytes[..];
    let reply: Reply<Outer, GetOuterError> =
        read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 7)
            .await
            .unwrap();
    let Reply::Success(outer) = reply else {
        panic!("expected success reply");
    };
    assert_eq!(outer.id, "outer-1");
    assert_eq!(outer.kind, Some(Kind::Unknown(99)));
}

#[tokio::test]
async fn reply_with_declared_exception() {
    let bytes = fixture!("reply_declared.bin");
    let mut input = &bytes[..];
    let reply: Reply<Outer, GetOuterError> =
        read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 7)
            .await
            .unwrap();
    let Reply::Declared(GetOuterError::NoSuchObject(error)) = reply else {
        panic!("expected declared exception");
    };
    assert_eq!(error.message, "missing");
}

#[tokio::test]
async fn non_void_reply_without_result_is_missing_result() {
    let bytes = fixture!("reply_missing.bin");
    let mut input = &bytes[..];
    let error = read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 7)
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::MissingResult { method } if method == "get_outer"));
}

#[tokio::test]
async fn reply_with_only_unknown_fields_is_not_a_missing_result() {
    let mut result = GetOuterResult::empty();
    result
        .unknown_fields
        .insert(99, WireType::String, encode(&"future".to_owned()))
        .expect("retain unknown result field");

    let mut output = Vec::new();
    write_response(&mut output, config(), "get_outer", 7, &result)
        .await
        .unwrap();
    let mut input = output.as_slice();
    let error = read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 7)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::UnrecognizedResult { method } if method == "get_outer"
    ));
}

#[tokio::test]
async fn void_reply_without_result_is_success() {
    let bytes = fixture!("reply_void.bin");
    let mut input = &bytes[..];
    let reply: Reply<(), DropOuterError> =
        read_response::<_, DropOuterResult>(&mut input, config(), "drop_outer", 8)
            .await
            .unwrap();
    assert!(matches!(reply, Reply::Success(())));
}

#[tokio::test]
async fn void_reply_with_only_unknown_fields_is_unrecognized() {
    let mut result = DropOuterResult::empty();
    result
        .unknown_fields
        .insert(99, WireType::String, encode(&"future".to_owned()))
        .expect("retain unknown result field");

    let mut output = Vec::new();
    write_response(&mut output, config(), "drop_outer", 8, &result)
        .await
        .unwrap();
    let mut input = output.as_slice();
    let error = read_response::<_, DropOuterResult>(&mut input, config(), "drop_outer", 8)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::UnrecognizedResult { method } if method == "drop_outer"
    ));
}

#[tokio::test]
async fn application_exception_is_distinct_from_declared_exception() {
    let bytes = fixture!("exception_unknown_method.bin");
    let mut input = &bytes[..];
    let error = read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 7)
        .await
        .unwrap_err();
    let WireError::ApplicationException { kind, message } = error else {
        panic!("expected application exception");
    };
    assert_eq!(kind, ApplicationExceptionKind::UnknownMethod);
    assert_eq!(message, "Unknown function get_outer");
}

#[tokio::test]
async fn envelope_identity_is_validated() {
    let bytes = fixture!("reply.bin");

    let mut input = &bytes[..];
    let error = read_response::<_, GetOuterResult>(&mut input, config(), "get_database", 7)
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::MethodMismatch { .. }));

    let mut input = &bytes[..];
    let error = read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 8)
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::SeqIdMismatch { .. }));
}

#[tokio::test]
async fn wrong_message_type_is_rejected() {
    let bytes = fixture!("call_wrong_type.bin");
    let mut input = &bytes[..];
    let error = read_request::<_, GetOuterArgs>(&mut input, config())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::UnexpectedMessageType {
            expected: "CALL or ONEWAY",
            actual: MessageType::Reply,
        }
    ));
}

#[tokio::test]
async fn writes_are_versioned_and_roundtrip() {
    let args = GetOuterArgs {
        id: "outer-1".to_owned(),
        unknown_fields: Default::default(),
    };
    let mut output = Vec::new();
    write_request(&mut output, config(), "get_outer", 7, false, &args)
        .await
        .unwrap();
    assert_eq!(&output[..4], &0x8001_0001u32.to_be_bytes());

    let mut input = output.as_slice();
    let (header, decoded): (_, GetOuterArgs) = read_request(&mut input, config()).await.unwrap();
    assert_eq!(header.method, "get_outer");
    assert_eq!(header.message_type, MessageType::Call);
    assert_eq!(decoded, args);

    let result = GetOuterResult::declared(GetOuterError::Meta(FixtureError {
        message: "meta".to_owned(),
        unknown_fields: Default::default(),
    }));
    let mut output = Vec::new();
    write_response(&mut output, config(), "get_outer", 9, &result)
        .await
        .unwrap();
    assert_eq!(&output[..4], &0x8001_0002u32.to_be_bytes());
    let mut input = output.as_slice();
    let reply: Reply<Outer, GetOuterError> =
        read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 9)
            .await
            .unwrap();
    assert!(
        matches!(reply, Reply::Declared(GetOuterError::Meta(error)) if error.message == "meta")
    );
}

#[tokio::test]
async fn application_exception_writer_roundtrips() {
    let mut output = Vec::new();
    write_application_exception(
        &mut output,
        config(),
        "get_outer",
        11,
        ApplicationExceptionKind::UnknownMethod,
        "no such method",
    )
    .await
    .unwrap();
    let mut input = output.as_slice();
    let error = read_response::<_, GetOuterResult>(&mut input, config(), "get_outer", 11)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::ApplicationException {
            kind: ApplicationExceptionKind::UnknownMethod,
            message,
        } if message == "no such method"
    ));
}
