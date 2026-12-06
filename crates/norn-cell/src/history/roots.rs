//! Resolve retained root identities across ontology revisions.

use super::{
    CellError, FACT_VALUES, SqlEngine, SqlRow, StoreReader, params, to_i64, unproven_snapshot,
};

impl<E: SqlEngine> StoreReader<'_, E> {
    pub(crate) fn root_type_or_self<'a>(
        &'a self,
        object_type: &'a str,
    ) -> Result<&'a str, CellError> {
        self.check_live()?;
        match self.root_type(object_type) {
            Ok(root) => Ok(root),
            Err(CellError::UnknownObjectType(_)) => Ok(object_type),
            Err(error) => Err(error),
        }
    }

    pub(super) fn historical_roots(&self, object_type: &str) -> Result<String, CellError> {
        self.check_live()?;
        Ok(match self.model().chain(object_type) {
            Ok(chain) => serde_json::to_string(chain)?,
            Err(CellError::UnknownObjectType(_)) => serde_json::to_string(&[object_type])?,
            Err(error) => return Err(error),
        })
    }

    pub(super) fn exact_root(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<String, CellError> {
        let roots = self.historical_roots(object_type)?;
        let rows = self.conn.query(
            &format!("SELECT root_type FROM \"{FACT_VALUES}\" WHERE world=?1 AND (root_type IN (SELECT value FROM json_each(?2)) OR object_type=?5) AND id=?3 AND version=?4 LIMIT 2"),
            params![world, roots, key, to_i64(version, "fact version")?, object_type],
        )?;
        let mut rows = rows.into_iter();
        let row = rows.next().ok_or_else(unproven_snapshot)?;
        if rows.next().is_some() {
            return Err(unproven_snapshot());
        }
        Ok(SqlRow(row).get(0)?)
    }
}
