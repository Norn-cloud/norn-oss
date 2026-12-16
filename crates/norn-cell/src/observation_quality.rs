#![doc = " Minimal observation quality types retained for host API compatibility."]

use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::{HostReader, ObjectRecord};

#[derive(Debug, Clone, PartialEq)]
pub struct AuthoritativePage {
    pub records: Vec<ObjectRecord>,
    pub quarantine_count: usize,
    pub scanned_through: Option<String>,
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = " Returns `false` (v1 mapping quarantine has been removed)."]
    pub fn observation_is_quarantined(
        &self,
        _world: &str,
        _row: &ObjectRecord,
    ) -> Result<bool, CellError> {
        self.check_live()?;
        Ok(false)
    }

    #[doc = " Batch version of [`Self::observation_is_quarantined`]."]
    pub fn observations_quarantined_batch(
        &self,
        _world: &str,
        rows: &[&ObjectRecord],
    ) -> Result<Vec<bool>, CellError> {
        self.check_live()?;
        Ok(vec![false; rows.len()])
    }
}
