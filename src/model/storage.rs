//! Storage descriptor models.

use std::collections::BTreeMap;

use crate::model::{FieldSchema, Order, SerDeInfo, SkewedInfo};
use crate::wire::thrift_struct;

thrift_struct! {
    serde
    /// `struct StorageDescriptor` from the Hive 4.0.0 IDL.
    ///
    /// All twelve fields are modelled. `location`, `skewed_info`, and
    /// `stored_as_subdirectories` are optional; `None` and `Some(default)` are
    /// distinct on the wire and survive a read/modify/write cycle.
    ///
    /// `location` uses Thrift default requiredness in the IDL, which defaults it
    /// to a path under the Hive warehouse and database locations. Hive clients
    /// omit field 2 for managed tables, partitions, and views so the server
    /// chooses that default, and a read-back object can lack the field too.
    /// `None` omits the field; `Some("")` remains an explicit empty value.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct StorageDescriptor {
        1: default columns: Vec<FieldSchema>,
        2: optional location: String,
        3: default input_format: String,
        4: default output_format: String,
        5: default compressed: bool,
        6: default num_buckets: i32,
        7: default serde_info: SerDeInfo,
        8: default bucket_columns: Vec<String>,
        9: default sort_columns: Vec<Order>,
        10: default parameters: BTreeMap<String, String>,
        11: optional skewed_info: SkewedInfo,
        12: optional stored_as_subdirectories: bool,
    }
}

impl StorageDescriptor {
    /// Creates an empty storage descriptor builder.
    ///
    /// ```
    /// use hive_metastore::model::StorageDescriptor;
    ///
    /// let storage = StorageDescriptor::builder()
    ///     .location("file:/tmp/analytics/events")
    ///     .input_format("org.apache.hadoop.mapred.TextInputFormat")
    ///     .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
    ///     .compressed(false)
    ///     .build();
    /// assert_eq!(
    ///     storage.location.as_deref(),
    ///     Some("file:/tmp/analytics/events")
    /// );
    /// assert!(!storage.compressed);
    /// ```
    pub fn builder() -> StorageDescriptorBuilder {
        StorageDescriptorBuilder {
            value: Self::default(),
        }
    }
}

/// Builder for [`StorageDescriptor`].
#[derive(Clone, Debug)]
pub struct StorageDescriptorBuilder {
    value: StorageDescriptor,
}

impl StorageDescriptorBuilder {
    /// Returns the storage descriptor.
    pub fn build(self) -> StorageDescriptor {
        self.value
    }

    /// Sets the column list.
    pub fn columns(mut self, value: impl Into<Vec<FieldSchema>>) -> Self {
        self.value.columns = value.into();
        self
    }

    /// Sets an explicit table location.
    ///
    /// An empty string is sent as an explicit value. Use
    /// [`StorageDescriptorBuilder::clear_location`] to omit the field and let
    /// HMS choose the location.
    pub fn location(mut self, value: impl Into<String>) -> Self {
        self.value.location = Some(value.into());
        self
    }

    /// Clears the location, omitting the field on the wire.
    ///
    /// The IDL default then applies where the server accepts an absent
    /// location; a managed table, partition, or view follows the database and
    /// table locations.
    pub fn clear_location(mut self) -> Self {
        self.value.location = None;
        self
    }

    /// Sets the input format class.
    pub fn input_format(mut self, value: impl Into<String>) -> Self {
        self.value.input_format = value.into();
        self
    }

    /// Sets the output format class.
    pub fn output_format(mut self, value: impl Into<String>) -> Self {
        self.value.output_format = value.into();
        self
    }

    /// Sets whether the data is compressed.
    pub fn compressed(mut self, value: impl Into<bool>) -> Self {
        self.value.compressed = value.into();
        self
    }

    /// Sets the bucket count.
    pub fn num_buckets(mut self, value: impl Into<i32>) -> Self {
        self.value.num_buckets = value.into();
        self
    }

    /// Sets the serializer metadata.
    pub fn serde_info(mut self, value: impl Into<SerDeInfo>) -> Self {
        self.value.serde_info = value.into();
        self
    }

    /// Sets the bucket column list.
    pub fn bucket_columns(mut self, value: impl Into<Vec<String>>) -> Self {
        self.value.bucket_columns = value.into();
        self
    }

    /// Sets the sort column list.
    pub fn sort_columns(mut self, value: impl Into<Vec<Order>>) -> Self {
        self.value.sort_columns = value.into();
        self
    }

    /// Replaces all storage parameters.
    pub fn parameters(mut self, value: impl Into<BTreeMap<String, String>>) -> Self {
        self.value.parameters = value.into();
        self
    }

    /// Inserts one storage parameter.
    pub fn parameter(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.value.parameters.insert(key.into(), value.into());
        self
    }

    /// Sets the skew information.
    pub fn skewed_info(mut self, value: impl Into<SkewedInfo>) -> Self {
        self.value.skewed_info = Some(value.into());
        self
    }

    /// Clears the optional skew information field.
    pub fn clear_skewed_info(mut self) -> Self {
        self.value.skewed_info = None;
        self
    }

    /// Sets whether the table data is stored as subdirectories.
    pub fn stored_as_subdirectories(mut self, value: impl Into<bool>) -> Self {
        self.value.stored_as_subdirectories = Some(value.into());
        self
    }

    /// Clears the optional stored-as-subdirectories field.
    pub fn clear_stored_as_subdirectories(mut self) -> Self {
        self.value.stored_as_subdirectories = None;
        self
    }
}
