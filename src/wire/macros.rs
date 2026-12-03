#![allow(unused_macros)]

//! Declarative wire codecs.
//!
//! The macros generate plain Rust structs and enums plus their Thrift binary
//! codecs. Field ids are always written explicitly. Keep struct fields in
//! ascending id order, matching the IDL; the encoder checks this and refuses to
//! emit an ambiguous ordering.

/// Generate a Rust enum and its Thrift codec from a Thrift `enum`.
///
/// Unknown numeric values are kept in the `Unknown(i32)` variant, so a value
/// written by a newer server survives a read/modify/write cycle.
macro_rules! thrift_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident = $value:literal
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        #[allow(non_camel_case_types)]
        #[allow(clippy::upper_case_acronyms)]
        $vis enum $name {
            $(
                $(#[$variant_meta])*
                #[doc = concat!(
                    "Thrift variant `",
                    stringify!($variant),
                    "` with wire value ",
                    stringify!($value),
                    "."
                )]
                $variant,
            )*
            /// A numeric value this model does not know.
            Unknown(i32),
        }

        impl $name {
            pub(crate) const fn from_i32(value: i32) -> Self {
                match value {
                    $($value => Self::$variant,)*
                    other => Self::Unknown(other),
                }
            }

            pub(crate) const fn as_i32(&self) -> i32 {
                match self {
                    $(Self::$variant => $value,)*
                    Self::Unknown(value) => *value,
                }
            }
        }

        impl $crate::wire::ThriftValue for $name {
            const WIRE_TYPE: $crate::wire::WireType = $crate::wire::WireType::I32;

            fn encode(
                &self,
                encoder: &mut $crate::wire::TBinaryEncoder,
            ) -> Result<(), $crate::wire::WireError> {
                encoder.write_i32(self.as_i32())
            }

            #[allow(clippy::collapsible_match)]
            async fn decode<R: $crate::wire::AsyncBufRead + Send + Unpin>(
                reader: &mut $crate::wire::WireReader<'_, R>,
            ) -> Result<Self, $crate::wire::WireError> {
                Ok(Self::from_i32(reader.read_i32().await?))
            }
        }
    };
}

/// Generate a Rust struct and its Thrift codec from a Thrift `struct`.
///
/// Optional fields become `Option<T>`: `None` means the field was absent,
/// while `Some(false)` is an explicitly encoded default value. Fields marked
/// `default` use the Thrift default-requiredness form: an absent value decodes
/// with `Default::default()` and is emitted on the next encode. Unknown fields
/// are retained privately as exact value bytes.
///
/// Thrift `binary` fields use `required_binary`, `default_binary`, or
/// `optional_binary` and declare `Vec<u8>`. Those markers select the Thrift
/// `string` wire type and expose `Vec<u8>` or `Option<Vec<u8>>` in the model.
/// An unmarked `Vec<T>` remains a Thrift `list<T>`; in particular, a
/// `list<byte>` uses `Vec<i8>` and is not confused with `binary`.
///
/// Models opt into `serde` with a `serde` marker before the visibility, for
/// example `pub serde struct Database { ... }`. The macro then derives
/// `Serialize` and `Deserialize`, makes absent fields fall back to the model
/// defaults, and skips the generated `unknown_fields` field, so the serde
/// representation covers only the modelled fields.
///
/// Duplicate and mismatched field ids are deterministic:
///
/// - A known field is decoded only when both its id and wire type match.
/// - Matching duplicate fields are last-wins.
/// - A field with a known id but a mismatched wire type is retained as an
///   unknown field instead of being decoded.
/// - On encode, a set known field wins. If an optional known field is unset,
///   the retained raw value at that id is re-emitted. Duplicate unknown ids
///   keep only the last value.
macro_rules! thrift_struct {
    // Serde-enabled form. The `serde` marker must be the first token.
    (
        serde
        $(#[$meta:meta])*
        $vis:vis struct $name:ident $(< $($lifetime:lifetime),+ $(,)? >)? {
            $(
                $(#[$field_meta:meta])*
                $id:literal : $presence:ident $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        thrift_struct! {
            @emit
            [cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize), serde(default))]
            [cfg_attr(feature = "serde", serde(skip))]
            $(#[$meta])*
            $vis struct $name $(< $($lifetime),+ >)? {
                $(
                    $(#[$field_meta])*
                    $id: $presence $field: $ty
                ),*
            }
        }
    };
    // Plain form, without serde support and without the serde field attribute.
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident $(< $($lifetime:lifetime),+ $(,)? >)? {
            $(
                $(#[$field_meta:meta])*
                $id:literal : $presence:ident $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        thrift_struct! {
            @emit
            []
            []
            $(#[$meta])*
            $vis struct $name $(< $($lifetime),+ >)? {
                $(
                    $(#[$field_meta])*
                    $id: $presence $field: $ty
                ),*
            }
        }
    };
    // Shared implementation. The bracketed groups hold the container and
    // unknown-field attributes, or are empty for a plain model.
    (
        @emit
        [$($container_attr:meta)?]
        [$($skip_attr:meta)?]
        $(#[$meta:meta])*
        $vis:vis struct $name:ident $(< $($lifetime:lifetime),+ $(,)? >)? {
            $(
                $(#[$field_meta:meta])*
                $id:literal : $presence:ident $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        $(#[$container_attr])?
        #[allow(non_snake_case)]
        $vis struct $name $(< $($lifetime),+ >)? {
            $(
                $(#[$field_meta])*
                #[doc = concat!(
                    "Thrift field ",
                    stringify!($id),
                    " (`",
                    stringify!($field),
                    "`)."
                )]
                $vis $field: $crate::wire::__thrift_field_type!($presence $ty),
            )*
            /// Exact wire bytes for fields this model does not know.
            ///
            /// Retained for the Thrift read/modify/write path only. It is not
            /// part of the application-facing `serde` representation.
            $(#[$skip_attr])?
            pub(crate) unknown_fields: $crate::wire::UnknownFields,
        }

        impl $(< $($lifetime),+ >)? $name $(< $($lifetime),+ >)? {
            #[allow(dead_code)]
            pub(crate) fn unknown_fields(&self) -> &$crate::wire::UnknownFields {
                &self.unknown_fields
            }
        }

        impl $(< $($lifetime),+ >)? $crate::wire::ThriftValue for $name $(< $($lifetime),+ >)? {
            const WIRE_TYPE: $crate::wire::WireType = $crate::wire::WireType::Struct;

            fn encode(
                &self,
                encoder: &mut $crate::wire::TBinaryEncoder,
            ) -> Result<(), $crate::wire::WireError> {
                encoder.enter_struct()?;
                #[allow(unused_mut)]
                let mut last_id: Option<i16> = None;
                $(
                    let field_id: i16 = $id;
                    if let Some(previous) = last_id {
                        if field_id <= previous {
                            return Err($crate::wire::WireError::InvalidFieldOrder {
                                struct_name: stringify!($name),
                                field_id,
                            });
                        }
                    }
                    self.unknown_fields.encode_range(last_id, field_id, encoder)?;
                    $crate::wire::__thrift_encode_field!(
                        $presence $field, $ty, field_id, self, encoder
                    );
                    last_id = Some(field_id);
                )*
                match last_id {
                    Some(field_id) => self.unknown_fields.encode_after(field_id, encoder)?,
                    None => self.unknown_fields.encode_all(encoder)?,
                }
                encoder.field_stop()?;
                encoder.leave_struct();
                Ok(())
            }

            #[allow(clippy::collapsible_match)]
            async fn decode<R: $crate::wire::AsyncBufRead + Send + Unpin>(
                reader: &mut $crate::wire::WireReader<'_, R>,
            ) -> Result<Self, $crate::wire::WireError> {
                $(
                    let mut $field: Option<
                        $crate::wire::__thrift_struct_value_type!($presence $ty)
                    > = None;
                )*
                let mut unknown_fields = $crate::wire::UnknownFields::default();
                reader.enter_struct()?;
                loop {
                    let Some(field) = reader.read_field_begin().await? else {
                        break;
                    };
                    match field.id {
                        $(
                            $id => {
                                if field.ty == $crate::wire::__thrift_struct_wire_type!(
                                    $presence $ty
                                ) {
                                    let start = reader.begin_field()?;
                                    let value = $crate::wire::__thrift_struct_decode_field!(
                                        $presence $ty, reader
                                    )
                                    .await?;
                                    reader.end_field(start)?;
                                    $field = Some(value);
                                } else {
                                    reader.read_unknown_boxed(field, &mut unknown_fields)?.await?;
                                }
                            }
                        )*
                        _ => {
                            reader.read_unknown_boxed(field, &mut unknown_fields)?.await?;
                        }
                    }
                }
                reader.leave_struct();
                $(
                    $crate::wire::__thrift_finish_field!($presence $field, $name);
                )*
                Ok(Self {
                    $($field,)*
                    unknown_fields,
                })
            }
        }
    };
}

/// Generate a Rust struct and its Thrift codec from a Thrift `union`.
///
/// Exactly one branch may be set when encoding. Unknown branches are retained
/// as raw value bytes and re-emitted when no known branch is set.
///
/// The `private` marker after the struct visibility emits the branch fields
/// without visibility, so the containing module can enforce the union
/// invariant through constructors and accessors. Other forms keep the branch
/// fields at the struct's visibility.
///
/// Every field occurrence competes for the single branch:
///
/// - A matching known field sets that branch and clears all earlier branches.
/// - A mismatched known id, or an unknown id, becomes the retained unknown
///   branch and clears all earlier known branches.
/// - The last occurrence wins.
/// - On encode, exactly one set known branch is emitted and unknown retention
///   is suppressed. If no known branch is set, exactly one retained unknown
///   branch is emitted. No branch, or more than one known branch, is an error.
/// - Replacing or clearing a retained unknown branch does not reclaim its
///   message-scoped unknown-retention charge; accounting stays conservative.
macro_rules! thrift_union {
    // Serde-enabled form. The `serde` marker must be the first token.
    (
        serde
        $(#[$meta:meta])*
        $vis:vis union $name:ident {
            $(
                $(#[$field_meta:meta])*
                $id:literal : optional $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        thrift_union! {
            @emit
            [cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize), serde(default))]
            [cfg_attr(feature = "serde", serde(skip))]
            $(#[$meta])*
            $vis union $name $vis fields {
                $(
                    $(#[$field_meta])*
                    $id: optional $field: $ty
                ),*
            }
        }
    };
    // Private-fields form, without serde support. The `private` marker after
    // the struct visibility keeps the branch fields module-private, so the
    // model can enforce the single-branch invariant through constructors,
    // read accessors, and branch-replacing write accessors instead of public
    // fields.
    (
        $(#[$meta:meta])*
        $vis:vis private union $name:ident {
            $(
                $(#[$field_meta:meta])*
                $id:literal : optional $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        thrift_union! {
            @emit
            []
            []
            $(#[$meta])*
            $vis union $name pub(self) fields {
                $(
                    $(#[$field_meta])*
                    $id: optional $field: $ty
                ),*
            }
        }
    };
    // Plain form, without serde support and without the serde field attribute.
    (
        $(#[$meta:meta])*
        $vis:vis union $name:ident {
            $(
                $(#[$field_meta:meta])*
                $id:literal : optional $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        thrift_union! {
            @emit
            []
            []
            $(#[$meta])*
            $vis union $name $vis fields {
                $(
                    $(#[$field_meta])*
                    $id: optional $field: $ty
                ),*
            }
        }
    };
    // Shared implementation.
    (
        @emit
        [$($container_attr:meta)?]
        [$($skip_attr:meta)?]
        $(#[$meta:meta])*
        $struct_vis:vis union $name:ident $field_vis:vis fields {
            $(
                $(#[$field_meta:meta])*
                $id:literal : optional $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        $(#[$container_attr])?
        #[allow(non_snake_case)]
        $struct_vis struct $name {
            $(
                $(#[$field_meta])*
                #[doc = concat!(
                    "Thrift union branch ",
                    stringify!($id),
                    " (`",
                    stringify!($field),
                    "`)."
                )]
                $field_vis $field: Option<$ty>,
            )*
            /// Exact wire bytes for the unknown union branch.
            ///
            /// Retained for the Thrift read/modify/write path only. It is not
            /// part of the application-facing `serde` representation.
            $(#[$skip_attr])?
            pub(crate) unknown_fields: $crate::wire::UnknownFields,
        }

        impl $name {
            #[allow(dead_code)]
            pub(crate) fn unknown_fields(&self) -> &$crate::wire::UnknownFields {
                &self.unknown_fields
            }

            /// Returns whether `(id, ty)` would decode as a known branch.
            #[allow(dead_code)]
            pub(crate) fn is_known_branch(id: i16, ty: $crate::wire::WireType) -> bool {
                false $(
                    || (id == $id && ty == <$ty as $crate::wire::ThriftValue>::WIRE_TYPE)
                )*
            }

            fn clear_known(&mut self) {
                $(
                    self.$field = None;
                )*
            }

            fn known_count(&self) -> usize {
                let mut count = 0usize;
                $(
                    if self.$field.is_some() {
                        count += 1;
                    }
                )*
                count
            }
        }

        impl $crate::wire::ThriftValue for $name {
            const WIRE_TYPE: $crate::wire::WireType = $crate::wire::WireType::Struct;

            fn encode(
                &self,
                encoder: &mut $crate::wire::TBinaryEncoder,
            ) -> Result<(), $crate::wire::WireError> {
                encoder.enter_struct()?;
                let known = self.known_count();
                if known == 0 {
                    if self.unknown_fields.len() != 1 {
                        return Err(if self.unknown_fields.is_empty() {
                            $crate::wire::WireError::EmptyUnion {
                                name: stringify!($name),
                            }
                        } else {
                            $crate::wire::WireError::AmbiguousUnion {
                                name: stringify!($name),
                                fields: self.unknown_fields.len(),
                            }
                        });
                    }
                    self.unknown_fields.encode_all(encoder)?;
                    encoder.field_stop()?;
                    encoder.leave_struct();
                    return Ok(());
                }
                if known != 1 {
                    return Err($crate::wire::WireError::AmbiguousUnion {
                        name: stringify!($name),
                        fields: known,
                    });
                }
                $(
                    if let Some(value) = &self.$field {
                        encoder.field_begin(
                            <$ty as $crate::wire::ThriftValue>::WIRE_TYPE,
                            $id,
                        )?;
                        let field_start = encoder.field_value_begin();
                        value.encode(encoder)?;
                        encoder.field_value_end(field_start)?;
                    }
                )*
                encoder.field_stop()?;
                encoder.leave_struct();
                Ok(())
            }

            #[allow(clippy::collapsible_match)]
            async fn decode<R: $crate::wire::AsyncBufRead + Send + Unpin>(
                reader: &mut $crate::wire::WireReader<'_, R>,
            ) -> Result<Self, $crate::wire::WireError> {
                let mut result = Self {
                    $($field: None,)*
                    unknown_fields: $crate::wire::UnknownFields::default(),
                };
                reader.enter_struct()?;
                loop {
                    let Some(field) = reader.read_field_begin().await? else {
                        break;
                    };
                    match field.id {
                        $(
                            $id => {
                                if field.ty == <$ty as $crate::wire::ThriftValue>::WIRE_TYPE {
                                    let start = reader.begin_field()?;
                                    let value =
                                        $crate::wire::__thrift_decode_field!($ty, reader).await?;
                                    reader.end_field(start)?;
                                    result.clear_known();
                                    result.unknown_fields.clear();
                                    result.$field = Some(value);
                                } else {
                                    let mut captured =
                                        $crate::wire::UnknownFields::default();
                                    reader.read_unknown_boxed(field, &mut captured)?.await?;
                                    result.clear_known();
                                    result.unknown_fields = captured;
                                }
                            }
                        )*
                        _ => {
                            let mut captured = $crate::wire::UnknownFields::default();
                            reader.read_unknown_boxed(field, &mut captured)?.await?;
                            result.clear_known();
                            result.unknown_fields = captured;
                        }
                    }
                }
                reader.leave_struct();
                if result.known_count() == 0 && result.unknown_fields.is_empty() {
                    return Err($crate::wire::WireError::EmptyUnion {
                        name: stringify!($name),
                    });
                }
                Ok(result)
            }
        }
    };
}

/// Generate a Thrift service result struct and its declared-exception enum.
///
/// The field id `0` is reserved for the success value. Every `throws` entry is
/// encoded under its declared id. A reply with none of them is reported as
/// `MISSING_RESULT` by the response reader, except that an empty `void` result
/// is success. A `void` result that retained only unknown fields is
/// `UnrecognizedResult`, because its outcome is unknown rather than proven
/// empty.
///
/// Result fields follow the same deterministic fidelity rules as structs:
///
/// - A matching success or declared-exception field is decoded and clears the
///   other outcome. Matching duplicates are last-wins.
/// - A reserved id with a mismatched wire type is retained as an unknown field
///   and does not change an outcome that was already decoded.
/// - On encode, a set success or exception wins and reserved ids (`0` and all
///   declared exception ids) are suppressed from unknown retention.
/// - If no outcome is set, all retained unknown fields are re-emitted,
///   including reserved ids, so a malformed or missing raw result round-trips
///   until a semantic outcome is set.
macro_rules! thrift_result {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            success: $success:ty,
            throws $exception_enum:ident {
                $(
                    $id:literal : $variant:ident ( $exception:ty )
                ),* $(,)?
            }
        }
    ) => {
        $crate::wire::thrift_result! {
            @impl
            $(#[$meta])*
            $vis struct $name {
                success: $success,
                throws $exception_enum {
                    $($id : $variant ( $exception )),*
                }
            }
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            void,
            throws $exception_enum:ident {
                $(
                    $id:literal : $variant:ident ( $exception:ty )
                ),* $(,)?
            }
        }
    ) => {
        $crate::wire::thrift_result! {
            @impl
            $(#[$meta])*
            $vis struct $name {
                throws $exception_enum {
                    $($id : $variant ( $exception )),*
                }
            }
        }
    };
    (
        @impl
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $(success: $success:ty,)?
            throws $exception_enum:ident {
                $(
                    $id:literal : $variant:ident ( $exception:ty )
                ),* $(,)?
            }
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        #[allow(non_snake_case)]
        $vis struct $name {
            $vis success: Option<$crate::wire::__thrift_success_type!($($success)?)>,
            $vis exception: Option<$exception_enum>,
            pub(crate) unknown_fields: $crate::wire::UnknownFields,
        }

        #[derive(Clone, Debug, PartialEq)]
        $vis enum $exception_enum {
            $(
                $variant($exception),
            )*
        }

        impl $name {
            #[allow(dead_code)]
            pub(crate) fn unknown_fields(&self) -> &$crate::wire::UnknownFields {
                &self.unknown_fields
            }

            #[allow(dead_code)]
            pub(crate) fn empty() -> Self {
                Self {
                    success: None,
                    exception: None,
                    unknown_fields: $crate::wire::UnknownFields::default(),
                }
            }

            $(
                #[allow(dead_code)]
                pub(crate) fn success(value: $success) -> Self {
                    Self {
                        success: Some(value),
                        exception: None,
                        unknown_fields: $crate::wire::UnknownFields::default(),
                    }
                }
            )?

            #[allow(dead_code)]
            pub(crate) fn declared(exception: $exception_enum) -> Self {
                Self {
                    success: None,
                    exception: Some(exception),
                    unknown_fields: $crate::wire::UnknownFields::default(),
                }
            }
        }

        impl $crate::wire::ThriftValue for $name {
            const WIRE_TYPE: $crate::wire::WireType = $crate::wire::WireType::Struct;

            fn encode(
                &self,
                encoder: &mut $crate::wire::TBinaryEncoder,
            ) -> Result<(), $crate::wire::WireError> {
                encoder.enter_struct()?;
                $(
                    if let Some(value) = &self.success {
                        encoder.field_begin(
                            <$success as $crate::wire::ThriftValue>::WIRE_TYPE,
                            0,
                        )?;
                        let field_start = encoder.field_value_begin();
                        value.encode(encoder)?;
                        encoder.field_value_end(field_start)?;
                    }
                )?
                if let Some(exception) = &self.exception {
                    #[allow(unreachable_patterns)]
                    match exception {
                        $(
                            $exception_enum::$variant(value) => {
                                encoder.field_begin(
                                    <$exception as $crate::wire::ThriftValue>::WIRE_TYPE,
                                    $id,
                                )?;
                                let field_start = encoder.field_value_begin();
                                value.encode(encoder)?;
                                encoder.field_value_end(field_start)?;
                            }
                        )*
                        #[allow(unreachable_patterns)]
                        _ => unreachable!("an empty declared-exception enum has no value"),
                    }
                }
                if self.success.is_some() || self.exception.is_some() {
                    let excluded: &[i16] = &[0, $($id),*];
                    self.unknown_fields.encode_filtered(encoder, excluded)?;
                } else {
                    self.unknown_fields.encode_all(encoder)?;
                }
                encoder.field_stop()?;
                encoder.leave_struct();
                Ok(())
            }

            #[allow(clippy::collapsible_match)]
            async fn decode<R: $crate::wire::AsyncBufRead + Send + Unpin>(
                reader: &mut $crate::wire::WireReader<'_, R>,
            ) -> Result<Self, $crate::wire::WireError> {
                #[allow(unused_mut)]
                let mut success: Option<$crate::wire::__thrift_success_type!($($success)?)> = None;
                #[allow(unused_mut)]
                let mut exception: Option<$exception_enum> = None;
                let mut unknown_fields = $crate::wire::UnknownFields::default();
                reader.enter_struct()?;
                loop {
                    let Some(field) = reader.read_field_begin().await? else {
                        break;
                    };
                    match field.id {
                        $(
                            0 => {
                                if field.ty
                                    == <$success as $crate::wire::ThriftValue>::WIRE_TYPE
                                {
                                    let start = reader.begin_field()?;
                                    let value =
                                        $crate::wire::__thrift_decode_field!($success, reader)
                                            .await?;
                                    reader.end_field(start)?;
                                    success = Some(value);
                                    exception = None;
                                } else {
                                    reader.read_unknown_boxed(field, &mut unknown_fields)?.await?;
                                }
                            }
                        )?
                        $(
                            $id => {
                                if field.ty
                                    == <$exception as $crate::wire::ThriftValue>::WIRE_TYPE
                                {
                                    let start = reader.begin_field()?;
                                    let value =
                                        $crate::wire::__thrift_decode_field!($exception, reader)
                                            .await?;
                                    reader.end_field(start)?;
                                    exception = Some($exception_enum::$variant(value));
                                    success = None;
                                } else {
                                    reader.read_unknown_boxed(field, &mut unknown_fields)?.await?;
                                }
                            }
                        )*
                        _ => {
                            reader.read_unknown_boxed(field, &mut unknown_fields)?.await?;
                        }
                    }
                }
                reader.leave_struct();
                Ok(Self {
                    success,
                    exception,
                    unknown_fields,
                })
            }
        }

        impl $crate::wire::ThriftResult for $name {
            type Success = $crate::wire::__thrift_success_type!($($success)?);
            type Declared = $exception_enum;

            fn into_outcome(
                self,
            ) -> Option<Result<Self::Success, Self::Declared>> {
                if let Some(value) = self.success {
                    return Some(Ok(value));
                }
                if let Some(exception) = self.exception {
                    return Some(Err(exception));
                }
                $crate::wire::__thrift_void_outcome!(
                    self.unknown_fields.is_empty() $(, $success)?
                )
            }

            fn has_unknown_fields(&self) -> bool {
                !self.unknown_fields.is_empty()
            }
        }
    };
}

/// Value type stored for one struct field, with binary markers normalized to
/// `Vec<u8>`.
macro_rules! __thrift_struct_value_type {
    (required_binary $ty:ty) => { Vec<u8> };
    (default_binary $ty:ty) => { Vec<u8> };
    (optional_binary $ty:ty) => { Vec<u8> };
    ($presence:ident $ty:ty) => { $ty };
}

/// Wire type selected by one struct field.
macro_rules! __thrift_struct_wire_type {
    (required_binary $ty:ty) => {
        $crate::wire::WireType::String
    };
    (default_binary $ty:ty) => {
        $crate::wire::WireType::String
    };
    (optional_binary $ty:ty) => {
        $crate::wire::WireType::String
    };
    ($presence:ident $ty:ty) => {
        <$ty as $crate::wire::ThriftValue>::WIRE_TYPE
    };
}

/// Decode one struct field, using the binary reader for binary markers.
macro_rules! __thrift_struct_decode_field {
    (required_binary $ty:ty, $reader:expr) => {
        $reader.read_binary()
    };
    (default_binary $ty:ty, $reader:expr) => {
        $reader.read_binary()
    };
    (optional_binary $ty:ty, $reader:expr) => {
        $reader.read_binary()
    };
    ($presence:ident $ty:ty, $reader:expr) => {
        $crate::wire::__thrift_decode_field!($ty, $reader)
    };
}

/// Decode a field directly or through a boxed future.
///
/// Scalars decode inline. Composite fields (structs, lists, maps, sets) and
/// enums go through a boxed concrete future. The box keeps debug-build struct
/// decoders from reserving one large inline future per field arm while leaving
/// the hot scalar path allocation-free.
macro_rules! __thrift_decode_field {
    (bool, $reader:expr) => {
        <bool as $crate::wire::ThriftValue>::decode($reader)
    };
    (i8, $reader:expr) => {
        <i8 as $crate::wire::ThriftValue>::decode($reader)
    };
    (i16, $reader:expr) => {
        <i16 as $crate::wire::ThriftValue>::decode($reader)
    };
    (i32, $reader:expr) => {
        <i32 as $crate::wire::ThriftValue>::decode($reader)
    };
    (i64, $reader:expr) => {
        <i64 as $crate::wire::ThriftValue>::decode($reader)
    };
    (f64, $reader:expr) => {
        <f64 as $crate::wire::ThriftValue>::decode($reader)
    };
    (String, $reader:expr) => {
        <String as $crate::wire::ThriftValue>::decode($reader)
    };
    ($ty:ty, $reader:expr) => {{
        let budget = $reader.budget_handle();
        let future = <$ty as $crate::wire::ThriftValue>::decode($reader);
        let size = ::std::mem::size_of_val(&future);
        budget.reserve(size)?;
        ::std::boxed::Box::pin(future)
    }};
}

macro_rules! __thrift_field_type {
    (required_binary $ty:ty) => { Vec<u8> };
    (default_binary $ty:ty) => { Vec<u8> };
    (optional_binary $ty:ty) => { Option<Vec<u8>> };
    (required $ty:ty) => { $ty };
    (default $ty:ty) => { $ty };
    (optional $ty:ty) => { Option<$ty> };
}

macro_rules! __thrift_encode_field {
    (optional_binary $field:ident, $ty:ty, $id:ident, $self:ident, $encoder:ident) => {
        if let Some(value) = &$self.$field {
            $encoder.field_begin($crate::wire::WireType::String, $id)?;
            let field_start = $encoder.field_value_begin();
            $encoder.write_binary(value)?;
            $encoder.field_value_end(field_start)?;
        } else {
            $self.unknown_fields.encode_at($id, $encoder)?;
        }
    };
    (required_binary $field:ident, $ty:ty, $id:ident, $self:ident, $encoder:ident) => {
        $encoder.field_begin($crate::wire::WireType::String, $id)?;
        let field_start = $encoder.field_value_begin();
        $encoder.write_binary(&$self.$field)?;
        $encoder.field_value_end(field_start)?;
    };
    (default_binary $field:ident, $ty:ty, $id:ident, $self:ident, $encoder:ident) => {
        $encoder.field_begin($crate::wire::WireType::String, $id)?;
        let field_start = $encoder.field_value_begin();
        $encoder.write_binary(&$self.$field)?;
        $encoder.field_value_end(field_start)?;
    };
    (optional $field:ident, $ty:ty, $id:ident, $self:ident, $encoder:ident) => {
        if let Some(value) = &$self.$field {
            $encoder.field_begin(<$ty as $crate::wire::ThriftValue>::WIRE_TYPE, $id)?;
            let field_start = $encoder.field_value_begin();
            value.encode($encoder)?;
            $encoder.field_value_end(field_start)?;
        } else {
            $self.unknown_fields.encode_at($id, $encoder)?;
        }
    };
    (required $field:ident, $ty:ty, $id:ident, $self:ident, $encoder:ident) => {
        $encoder.field_begin(<$ty as $crate::wire::ThriftValue>::WIRE_TYPE, $id)?;
        let field_start = $encoder.field_value_begin();
        $self.$field.encode($encoder)?;
        $encoder.field_value_end(field_start)?;
    };
    (default $field:ident, $ty:ty, $id:ident, $self:ident, $encoder:ident) => {
        $encoder.field_begin(<$ty as $crate::wire::ThriftValue>::WIRE_TYPE, $id)?;
        let field_start = $encoder.field_value_begin();
        $self.$field.encode($encoder)?;
        $encoder.field_value_end(field_start)?;
    };
}

macro_rules! __thrift_finish_field {
    (required_binary $field:ident, $name:ident) => {
        let $field = $field.ok_or($crate::wire::WireError::MissingRequiredField {
            struct_name: stringify!($name),
            field: stringify!($field),
        })?;
    };
    (default_binary $field:ident, $name:ident) => {
        let $field = $field.unwrap_or_default();
    };
    (optional_binary $field:ident, $name:ident) => {};
    (required $field:ident, $name:ident) => {
        let $field = $field.ok_or($crate::wire::WireError::MissingRequiredField {
            struct_name: stringify!($name),
            field: stringify!($field),
        })?;
    };
    (default $field:ident, $name:ident) => {
        let $field = $field.unwrap_or_default();
    };
    (optional $field:ident, $name:ident) => {};
}

macro_rules! __thrift_success_type {
    () => {
        ()
    };
    ($ty:ty) => {
        $ty
    };
}

macro_rules! __thrift_void_outcome {
    ($unknown_fields_empty:expr) => {
        // An empty void result is success. A void result that retained only
        // unknown fields has an unknown outcome; let the response reader turn
        // it into UnrecognizedResult instead of silently accepting it.
        if $unknown_fields_empty {
            Some(Ok(()))
        } else {
            None
        }
    };
    ($unknown_fields_empty:expr, $ty:ty) => {
        None
    };
}

pub(crate) use {
    __thrift_decode_field, __thrift_encode_field, __thrift_field_type, __thrift_finish_field,
    __thrift_struct_decode_field, __thrift_struct_value_type, __thrift_struct_wire_type,
    __thrift_success_type, __thrift_void_outcome, thrift_enum, thrift_result, thrift_struct,
    thrift_union,
};
