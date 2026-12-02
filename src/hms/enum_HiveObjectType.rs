#[derive(PartialOrd, Hash, Eq, Ord, Debug, Default, Clone, PartialEq, Copy)]
#[repr(transparent)]
pub struct HiveObjectType(i32);

impl HiveObjectType {
    pub const GLOBAL: Self = Self(1);
    pub const DATABASE: Self = Self(2);
    pub const TABLE: Self = Self(3);
    pub const PARTITION: Self = Self(4);
    pub const COLUMN: Self = Self(5);

    pub fn inner(&self) -> i32 {
        self.0
    }

    pub fn to_string(&self) -> ::std::string::String {
        match self {
            Self(1) => ::std::string::String::from("GLOBAL"),
            Self(2) => ::std::string::String::from("DATABASE"),
            Self(3) => ::std::string::String::from("TABLE"),
            Self(4) => ::std::string::String::from("PARTITION"),
            Self(5) => ::std::string::String::from("COLUMN"),
            Self(val) => val.to_string(),
        }
    }

    pub fn try_from_i32(value: i32) -> ::std::option::Option<Self> {
        match value {
            1 => Some(Self::GLOBAL),
            2 => Some(Self::DATABASE),
            3 => Some(Self::TABLE),
            4 => Some(Self::PARTITION),
            5 => Some(Self::COLUMN),
            _ => None,
        }
    }
}

impl ::std::convert::From<i32> for HiveObjectType {
    fn from(value: i32) -> Self {
        Self(value)
    }
}

impl ::std::convert::From<HiveObjectType> for i32 {
    fn from(value: HiveObjectType) -> i32 {
        value.0
    }
}

impl ::pilota::thrift::Message for HiveObjectType {
    fn encode<T: ::pilota::thrift::TOutputProtocol>(
        &self,
        __protocol: &mut T,
    ) -> ::std::result::Result<(), ::pilota::thrift::ThriftException> {
        #[allow(unused_imports)]
        use ::pilota::thrift::TOutputProtocolExt;
        __protocol.write_i32(self.inner())?;
        ::std::result::Result::Ok(())
    }

    fn decode<T: ::pilota::thrift::TInputProtocol>(
        __protocol: &mut T,
    ) -> ::std::result::Result<Self, ::pilota::thrift::ThriftException> {
        #[allow(unused_imports)]
        use ::pilota::{Buf, thrift::TLengthProtocolExt};
        let value = __protocol.read_i32()?;
        ::std::result::Result::Ok(::std::convert::TryFrom::try_from(value).map_err(|err| {
            ::pilota::thrift::new_protocol_exception(
                ::pilota::thrift::ProtocolExceptionKind::InvalidData,
                format!("invalid enum value for HiveObjectType, value: {}", value),
            )
        })?)
    }

    fn decode_async<'a, T: ::pilota::thrift::TAsyncInputProtocol>(
        __protocol: &'a mut T,
    ) -> ::std::pin::Pin<
        ::std::boxed::Box<
            dyn ::std::future::Future<
                    Output = ::std::result::Result<Self, ::pilota::thrift::ThriftException>,
                > + Send
                + 'a,
        >,
    > {
        ::std::boxed::Box::pin(async move {
            let value = __protocol.read_i32().await?;
            ::std::result::Result::Ok(::std::convert::TryFrom::try_from(value).map_err(|err| {
                ::pilota::thrift::new_protocol_exception(
                    ::pilota::thrift::ProtocolExceptionKind::InvalidData,
                    format!("invalid enum value for HiveObjectType, value: {}", value),
                )
            })?)
        })
    }

    fn size<T: ::pilota::thrift::TLengthProtocol>(&self, __protocol: &mut T) -> usize {
        #[allow(unused_imports)]
        use ::pilota::thrift::TLengthProtocolExt;
        __protocol.i32_len(self.inner())
    }
}
