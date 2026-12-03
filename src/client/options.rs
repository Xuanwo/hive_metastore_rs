//! Options for client RPCs whose arguments cannot be expressed by a named
//! model.

/// Options for dropping a database with
/// [`Client::drop_database`](crate::Client::drop_database) or
/// [`CatalogClient::drop_database`](crate::CatalogClient::drop_database).
///
/// Both destructive flags default to `false`. For a native database, an
/// unconfigured call drops only an empty database and requests no file
/// cleanup, and the flags are independent: `delete_data` requests data-file
/// cleanup under HMS rules, while `cascade` controls whether HMS drops the
/// objects that remain along with the database.
///
/// Without `cascade`, a native database must already be empty: HMS rejects the
/// drop when tables, functions, or (in Hive 4) procedures or packages
/// remain. `delete_data(true)` requests cleanup but does not make a non-empty
/// native drop valid. `cascade(true)` drops the database itself along with the
/// remaining objects; it does not promise deletion of their physical files.
///
/// In Hive 4, a `REMOTE` database takes a separate path: the drop removes its
/// local registration and bypasses the native contents checks and connector
/// table enumeration and deletion, so `cascade` does not control that path.
/// `delete_data` still selects whether HMS attempts its post-commit database
/// directory cleanup: `false` skips that attempt, while `true` can trigger it
/// after the metadata commit.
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

    /// Sets whether to request cleanup of the dropped database's data files
    /// under HMS data-deletion rules.
    ///
    /// This does not make a non-empty native drop valid; a native database must
    /// already be empty unless [`Self::cascade`] is enabled. It does not remove
    /// tables. For a Hive 4 `REMOTE` database, `false` skips HMS's post-commit
    /// directory cleanup attempt, while `true` can trigger it after the
    /// metadata commit.
    pub fn delete_data(mut self, delete_data: bool) -> Self {
        self.delete_data = delete_data;
        self
    }

    /// Sets whether HMS drops the objects that remain in the database along
    /// with the database.
    ///
    /// Without this, a native database must already be empty. This does not
    /// promise deletion of physical files; use [`Self::delete_data`] to request
    /// cleanup. For a Hive 4 `REMOTE` database this flag does not control the
    /// drop, which bypasses the native contents checks and connector table
    /// enumeration and deletion.
    pub fn cascade(mut self, cascade: bool) -> Self {
        self.cascade = cascade;
        self
    }

    /// Returns the requested `delete_data` flag.
    pub fn is_delete_data(&self) -> bool {
        self.delete_data
    }

    /// Returns the requested `cascade` flag.
    pub fn is_cascade(&self) -> bool {
        self.cascade
    }
}
