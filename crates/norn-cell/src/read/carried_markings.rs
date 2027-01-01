use std::collections::{BTreeMap, BTreeSet};

use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::read::HostReader;
use crate::system::{LINK_MARKINGS, MARKING_CURRENT, MARKING_CURRENT_NONEMPTY, MARKING_OCCURRENCE};

#[doc = "`pub type CarriedMarkings`"]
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
        if crate::history_selection::storage_root(object_type, model.chain(object_type)?).is_none()
        {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        }
        let mut carried: CarriedMarkings = model
            .effective_property_markings(object_type)?
            .into_iter()
            .map(|(property, ids)| (property, ids.into_iter().collect()))
            .collect();
        let whole = carried.entry(MARKING_OCCURRENCE.to_owned()).or_default();
        whole.extend(model.object_markings(object_type)?);
        let joined: BTreeSet<&str> = model
            .schema()
            .link_tables
            .iter()
            .filter(|table| {
                [table.source.as_str(), table.target.as_str()]
                    .into_iter()
                    .any(|end| model.is_a(object_type, end) || !model.has_type(end))
            })
            .map(|table| table.table.as_str())
            .collect();
        for row in self.conn.query(
            &format!(
                r#"SELECT DISTINCT '',"property","markings" FROM "{MARKING_CURRENT}" INDEXED BY "{MARKING_CURRENT_NONEMPTY}" WHERE "world"=?1 AND "object_type"=?2 AND "markings" != '[]'
                UNION ALL SELECT DISTINCT "link_table",'',"markings" FROM "{LINK_MARKINGS}" WHERE "world"=?1"#
            ),
            params![world, object_type],
        )? {
            let row = SqlRow(row);
            let (link, property) = (row.get::<String>(0)?, row.get::<String>(1)?);
            if link.is_empty() || joined.contains(link.as_str()) {
                carried
                    .entry(property)
                    .or_default()
                    .extend(listed(&row.get::<String>(2)?)?);
            }
        }
        model.close_computed_markings(object_type, &mut carried)?;
        Ok(carried)
    }
}
