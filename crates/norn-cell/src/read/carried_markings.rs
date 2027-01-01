use std::collections::{BTreeMap, BTreeSet};

use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::read::HostReader;
use crate::system::{
    LINK_MARKINGS, MARKING_CURRENT, MARKING_CURRENT_NONEMPTY, MARKING_OCCURRENCE,
};

#[doc = "`pub type CarriedMarkings = BTreeMap<String, BTreeSet<String>>`"]
pub type CarriedMarkings = BTreeMap<String, BTreeSet<String>>;

fn listed(text: &str) -> Result<Vec<String>, CellError> {
    serde_json::from_str(text).map_err(CellError::Json)
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = "`pub fn carried_markings(&self, world: &str, object_type: &str) -> Result<CarriedMarkings, CellError>`\n\n# Errors\n\n`Result<CarriedMarkings, CellError>`"]
    pub fn carried_markings(
        &self,
        world: &str,
        object_type: &str,
    ) -> Result<CarriedMarkings, CellError> {
        self.check_live()?;
        let model = self.model();
        let mut carried: CarriedMarkings = model
            .effective_property_markings(object_type)?
            .into_iter()
            .map(|(property, ids)| (property, ids.into_iter().collect()))
            .collect();
        let whole = carried.entry(MARKING_OCCURRENCE.to_owned()).or_default();
        whole.extend(model.object_markings(object_type)?);
        let stored = self.conn.query(
            &format!(
                r#"SELECT DISTINCT "property","markings" FROM "{MARKING_CURRENT}" INDEXED BY "{MARKING_CURRENT_NONEMPTY}" WHERE "world"=?1 AND "object_type"=?2 AND "markings" != '[]'"#
            ),
            params![world, object_type],
        )?;
        for row in stored {
            let row = SqlRow(row);
            carried
                .entry(row.get(0)?)
                .or_default()
                .extend(listed(&row.get::<String>(1)?)?);
        }
        for table in &model.schema().link_tables {
            let joins = |end: &str| model.is_a(object_type, end) || !model.has_type(end);
            if !joins(table.source.as_str()) && !joins(table.target.as_str()) {
                continue;
            }
            let stored = self.conn.query(
                &format!(
                    r#"SELECT DISTINCT "markings" FROM "{LINK_MARKINGS}" WHERE "world"=?1 AND "link_table"=?2"#
                ),
                params![world, table.table],
            )?;
            for row in stored {
                carried
                    .entry(MARKING_OCCURRENCE.to_owned())
                    .or_default()
                    .extend(listed(&SqlRow(row).get::<String>(0)?)?);
            }
        }
        model.close_computed_markings(object_type, &mut carried)?;
        Ok(carried)
    }
}
