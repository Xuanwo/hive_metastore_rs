//! Wire models shared by the client tests and the fake HMS server.

use crate::wire::{thrift_result, thrift_struct};

thrift_struct! {
    /// A deliberately small request shape. Individual test methods use the
    /// fields they need; unknown fields are retained by the codec.
    pub(crate) struct TestArgs {
        1: required text: String,
        2: optional groups: Vec<String>,
    }
}

thrift_struct! {
    pub(crate) struct TestMetaException {
        1: required message: String,
    }
}

thrift_result! {
    pub(crate) struct EchoResult {
        success: String,
        throws EchoError {
            1: Meta(TestMetaException),
        }
    }
}

thrift_result! {
    pub(crate) struct VoidResult {
        void,
        throws VoidError {
            1: Meta(TestMetaException),
        }
    }
}

thrift_result! {
    pub(crate) struct UgiResult {
        success: Vec<String>,
        throws UgiError {
            1: Meta(TestMetaException),
        }
    }
}

pub(crate) fn args(text: impl Into<String>) -> TestArgs {
    TestArgs {
        text: text.into(),
        groups: None,
        unknown_fields: Default::default(),
    }
}
