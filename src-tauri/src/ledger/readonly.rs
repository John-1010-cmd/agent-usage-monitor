use std::{fs, io::ErrorKind, path::Path};

use rusqlite::{Connection, OpenFlags};

use crate::dashboard::ReadError;

use super::{APPLICATION_ID, Ledger, SCHEMA_VERSION};

impl Ledger {
    /// Read an existing application ledger without initialization or migration.
    pub fn open_dashboard_readonly(path: &Path) -> Result<Option<Self>, ReadError> {
        // An absolute path never has SQLite's special URI or :memory: meaning.
        let path = std::path::absolute(path).map_err(|_| ReadError::LedgerUnavailable)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            _ => return Err(ReadError::LedgerUnavailable),
        }
        let unavailable = |_| ReadError::LedgerUnavailable;
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(unavailable)?;
        let inspection = db.transaction().map_err(unavailable)?;
        let application_id: i32 = inspection
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map_err(unavailable)?;
        let version: i32 = inspection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(unavailable)?;
        if (application_id, version) != (APPLICATION_ID, SCHEMA_VERSION) {
            return Err(ReadError::IncompatibleSchema);
        }
        inspection.commit().map_err(unavailable)?;
        Ok(Some(Self { db }))
    }
}
