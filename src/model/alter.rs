//! Request models used by `alter_table_req`.

use std::collections::BTreeMap;

use crate::error::ConfigError;
use crate::model::Table;
use crate::wire::thrift_struct;

thrift_struct! {
    serde
    /// `struct EnvironmentContext` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct EnvironmentContext {
        1: default properties: BTreeMap<String, String>,
    }
}

thrift_struct! {
    serde
    /// `struct AlterTableRequest` from the Hive 4.0.0 IDL.
    ///
    /// `expected_parameter_key` and `expected_parameter_value` implement the
    /// Hive 4 conditional update. They are sent through `alter_table_req`;
    /// this client never removes them or falls back to the legacy
    /// `alter_table` call.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct AlterTableRequest {
        1: optional cat_name: String,
        2: required db_name: String,
        3: required table_name: String,
        4: required table: Table,
        5: optional environment_context: EnvironmentContext,
        6: optional write_id: i64,
        7: optional valid_write_id_list: String,
        8: optional processor_capabilities: Vec<String>,
        9: optional processor_identifier: String,
        10: optional expected_parameter_key: String,
        11: optional expected_parameter_value: String,
    }
}

impl AlterTableRequest {
    /// Creates a request builder for an unconditional alter.
    pub fn builder(
        db_name: impl Into<String>,
        table_name: impl Into<String>,
        table: Table,
    ) -> AlterTableRequestBuilder {
        let value = Self {
            db_name: db_name.into(),
            table_name: table_name.into(),
            table,
            ..Self::default()
        };
        AlterTableRequestBuilder { value }
    }

    /// Returns `true` when either conditional-update field is set.
    ///
    /// Use [`Self::validate`] before sending: Hive only enforces the
    /// condition when both fields are present.
    pub fn has_expected_parameter(&self) -> bool {
        self.expected_parameter_key.is_some() || self.expected_parameter_value.is_some()
    }

    /// Validates a conditional update before it reaches the wire.
    ///
    /// The expected parameter key and value must be supplied together. Hive
    /// ignores a key without a value (and vice versa), which would silently
    /// turn a conditional alter into an unconditional one.
    pub fn validate(&self) -> Result<(), ConfigError> {
        match (&self.expected_parameter_key, &self.expected_parameter_value) {
            (Some(_), Some(_)) | (None, None) => Ok(()),
            _ => Err(ConfigError::InvalidAlterTableCondition {
                reason: "expected_parameter_key and expected_parameter_value must be set together"
                    .to_owned(),
            }),
        }
    }
}

/// Builder for [`AlterTableRequest`].
#[derive(Clone, Debug)]
pub struct AlterTableRequestBuilder {
    value: AlterTableRequest,
}

impl AlterTableRequestBuilder {
    /// Returns the request.
    pub fn build(self) -> AlterTableRequest {
        self.value
    }

    /// Sets the catalog name.
    pub fn cat_name(mut self, value: impl Into<String>) -> Self {
        self.value.cat_name = Some(value.into());
        self
    }

    /// Clears the optional catalog name field.
    pub fn clear_cat_name(mut self) -> Self {
        self.value.cat_name = None;
        self
    }

    /// Sets the environment context.
    pub fn environment_context(mut self, value: EnvironmentContext) -> Self {
        self.value.environment_context = Some(value);
        self
    }

    /// Clears the optional environment context field.
    pub fn clear_environment_context(mut self) -> Self {
        self.value.environment_context = None;
        self
    }

    /// Sets the transactional write id.
    pub fn write_id(mut self, value: i64) -> Self {
        self.value.write_id = Some(value);
        self
    }

    /// Clears the optional transactional write id field.
    pub fn clear_write_id(mut self) -> Self {
        self.value.write_id = None;
        self
    }

    /// Sets the valid write id list.
    pub fn valid_write_id_list(mut self, value: impl Into<String>) -> Self {
        self.value.valid_write_id_list = Some(value.into());
        self
    }

    /// Clears the optional valid write id list field.
    pub fn clear_valid_write_id_list(mut self) -> Self {
        self.value.valid_write_id_list = None;
        self
    }

    /// Sets the processor capabilities.
    ///
    /// An empty iterator sets an empty list on the wire. Use
    /// [`Self::clear_processor_capabilities`] to omit the field instead.
    pub fn processor_capabilities(
        mut self,
        value: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.value.processor_capabilities = Some(value.into_iter().map(Into::into).collect());
        self
    }

    /// Clears the optional processor capabilities field.
    pub fn clear_processor_capabilities(mut self) -> Self {
        self.value.processor_capabilities = None;
        self
    }

    /// Sets the processor identifier.
    pub fn processor_identifier(mut self, value: impl Into<String>) -> Self {
        self.value.processor_identifier = Some(value.into());
        self
    }

    /// Clears the optional processor identifier field.
    pub fn clear_processor_identifier(mut self) -> Self {
        self.value.processor_identifier = None;
        self
    }

    /// Sets the expected parameter key.
    pub fn expected_parameter_key(mut self, value: impl Into<String>) -> Self {
        self.value.expected_parameter_key = Some(value.into());
        self
    }

    /// Clears the optional expected parameter key field.
    pub fn clear_expected_parameter_key(mut self) -> Self {
        self.value.expected_parameter_key = None;
        self
    }

    /// Sets the expected parameter value.
    pub fn expected_parameter_value(mut self, value: impl Into<String>) -> Self {
        self.value.expected_parameter_value = Some(value.into());
        self
    }

    /// Clears the optional expected parameter value field.
    pub fn clear_expected_parameter_value(mut self) -> Self {
        self.value.expected_parameter_value = None;
        self
    }

    /// Sets a `key == value` conditional update.
    pub fn expected_parameter(self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.expected_parameter_key(key)
            .expected_parameter_value(value)
    }
}

thrift_struct! {
    /// `struct AlterTableResponse` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct AlterTableResponse {}
}
