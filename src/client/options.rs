//! Options for client RPCs whose arguments cannot be expressed by a named
//! model.

/// Options for dropping a database with
/// [`Client::drop_database`](crate::Client::drop_database) or
/// [`CatalogClient::drop_database`](crate::CatalogClient::drop_database).
///
/// Both destructive flags default to `false`, so an unconfigured call drops
/// only an empty database and keeps its data files. The flags are independent:
/// `delete_data` controls whether HMS deletes the database data files, while
/// `cascade` controls whether HMS drops the objects that remain in the
/// database.
///
/// `delete_data(true)` alone still requires an empty database: without
/// `cascade`, HMS rejects the drop when tables, functions, or (in Hive 4)
/// procedures or packages remain. `cascade(true)` allows HMS to remove those
/// remaining objects; `delete_data` independently controls deletion of the
/// database data files.
///
/// ```
/// use hive_metastore::DropDatabaseOptions;
///
/// let options = DropDatabaseOptions::new();
/// assert!(!options.is_delete_data());
/// assert!(!options.is_cascade());
///
/// let delete_empty = DropDatabaseOptions::new().delete_data(true);
/// assert!(delete_empty.is_delete_data());
/// assert!(!delete_empty.is_cascade());
///
/// let cascade = DropDatabaseOptions::new().cascade(true);
/// assert!(!cascade.is_delete_data());
/// assert!(cascade.is_cascade());
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct DropDatabaseOptions {
    delete_data: bool,
    cascade: bool,
}

impl DropDatabaseOptions {
    /// Creates options with both destructive flags disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets whether HMS deletes the dropped database's data files.
    ///
    /// This does not make a non-empty drop valid; the database must already be
    /// empty unless [`Self::cascade`] is enabled. This has no effect on which
    /// objects are dropped.
    pub fn delete_data(mut self, delete_data: bool) -> Self {
        self.delete_data = delete_data;
        self
    }

    /// Sets whether HMS drops the objects that remain in the database.
    ///
    /// Without this, the database must already be empty. This has no effect on
    /// the database data files; use [`Self::delete_data`] for that.
    pub fn cascade(mut self, cascade: bool) -> Self {
        self.cascade = cascade;
        self
    }

    /// Returns whether HMS will delete the dropped database's data files.
    pub fn is_delete_data(&self) -> bool {
        self.delete_data
    }

    /// Returns whether HMS will drop the objects that remain in the database.
    pub fn is_cascade(&self) -> bool {
        self.cascade
    }
}
