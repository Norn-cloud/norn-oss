use std::path::Path;

use crate::engine::NativeEngine;
use crate::error::CellError;

impl NativeEngine {
    /// Copy this committed database to a standalone SQLite file at `dest`.
    ///
    /// # Errors
    /// Refuses while a transaction is open, or on SQLite open/backup failure.
    pub fn backup_to_file(&self, dest: &Path) -> Result<(), CellError> {
        if !self.conn.is_autocommit() {
            return Err(CellError::Engine(
                "backup copies committed state; a transaction is open".to_owned(),
            ));
        }
        let mut file = rusqlite::Connection::open_with_flags(
            dest,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
                | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let backup = rusqlite::backup::Backup::new(&self.conn, &mut file)?;
        if backup.step(-1)? != rusqlite::backup::StepResult::Done {
            return Err(CellError::Engine(
                "backup copy did not complete in one step".to_owned(),
            ));
        }
        Ok(())
    }

    /// Load a standalone SQLite snapshot file into a fresh isolated in-memory database.
    ///
    /// # Errors
    /// SQLite open, backup, or configuration errors.
    pub fn open_in_memory_from_file(src: &Path) -> Result<Self, CellError> {
        let source = rusqlite::Connection::open_with_flags(
            src,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let mut conn = rusqlite::Connection::open_in_memory()?;
        {
            let backup = rusqlite::backup::Backup::new(&source, &mut conn)?;
            if backup.step(-1)? != rusqlite::backup::StepResult::Done {
                return Err(CellError::Engine(
                    "snapshot restore did not complete in one step".to_owned(),
                ));
            }
        }
        conn.execute_batch("PRAGMA foreign_keys = ON")?;
        Self::configured(conn)
    }
}
