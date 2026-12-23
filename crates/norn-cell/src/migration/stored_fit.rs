use std::collections::BTreeSet;

use norn_checker::EffectiveProperty;
use norn_checker::v2_ext::law_flow::ty_covers;
use norn_ir::v2::ty::CoreType;
use norn_ir::{Link, Multiplicity, RuntimeValue};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_projections::LinkTable;
use norn_projections::sqlite_ddl::{SOURCE_COLUMN, TARGET_COLUMN, WORLD_COLUMN, quote_identifier};

use super::{
    InvariantScanCursor, MAX_LAW_CHECKED_OBJECTS, migration_default, query_invariant_object_page,
    refused,
};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::{CellError, StoredMisfit, TypeMisfits};
use crate::model::Model;
use crate::read::{HostReader, ObjectRecord};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FitScope {
    Current,
    Replay,
}

impl FitScope {
    pub(crate) fn of_install(retained: bool) -> Self {
        #[cfg(test)]
        if crate::test_door::installs_as_earlier_engine() {
            return Self::Replay;
        }
        if retained {
            Self::Replay
        } else {
            Self::Current
        }
    }
}

struct FieldFit<'m> {
    after: &'m EffectiveProperty,
    before: Option<&'m EffectiveProperty>,
    core: Option<&'m CoreType>,
    exact: bool,
}

impl FieldFit<'_> {
    fn admits(&self, stored: Option<&RuntimeValue>) -> bool {
        let (Some(before), Some(value)) = (self.before, stored) else {
            return false;
        };
        self.after.check_runtime_value_from(before, value).is_ok()
            && (!self.exact || self.after.canonical_runtime_value(value) == *value)
            && self
                .core
                .is_none_or(|ty| value.is_null() || V2Policy::admits_stored(ty, value))
    }
}

struct LinkFit<'m> {
    name: &'m str,
    table: Option<&'m str>,
    before_target: &'m str,
    target: Option<&'m str>,
    required: bool,
    one_target: bool,
    one_source: bool,
}

impl LinkFit<'_> {
    fn admits<E: SqlEngine>(
        &self,
        reader: &HostReader<'_, E>,
        candidate: &Model,
        (world, source): (&str, &str),
    ) -> Result<bool, CellError> {
        let Some(table) = self.table else {
            return Ok(!self.required);
        };
        let (table, world_at, source_at, target_at) = (
            quote_identifier(table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(SOURCE_COLUMN),
            quote_identifier(TARGET_COLUMN),
        );
        let targets = reader
            .conn
            .query(
                &format!(
                    "SELECT {target_at} FROM {table} WHERE {world_at}=?1 AND {source_at}=?2 ORDER BY {target_at}"
                ),
                params![world, source],
            )?
            .into_iter()
            .map(|row| SqlRow(row).get::<String>(0))
            .collect::<Result<Vec<_>, _>>()?;
        if (self.required && targets.is_empty()) || (self.one_target && targets.len() > 1) {
            return Ok(false);
        }
        for target in &targets {
            if self.one_source
                && reader
                    .conn
                    .query_optional(
                        &format!(
                            "SELECT 1 FROM {table} WHERE {world_at}=?1 AND {target_at}=?2 AND {source_at}<>?3 LIMIT 1"
                        ),
                        params![world, target.as_str(), source],
                        |row| row.get::<i64>(0),
                    )?
                    .is_some()
            {
                return Ok(false);
            }
            if let Some(expected) = self.target
                && !reader
                    .object(world, self.before_target, target)?
                    .is_some_and(|row| candidate.is_a(&row.object_type, expected))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn held_link<'m>(
    previous: &'m Model,
    object_type: &str,
    name: &str,
) -> Result<Option<(&'m Link, &'m LinkTable)>, CellError> {
    let Ok((_, table)) = previous.link(object_type, name) else {
        return Ok(None);
    };
    for owner in previous.chain(object_type)?.iter().rev() {
        if let Some(link) = previous
            .def(owner)?
            .links
            .iter()
            .find(|link| link.id.as_str() == name)
        {
            return Ok(Some((link, table)));
        }
    }
    Ok(None)
}

pub(crate) struct TypeFit<'m> {
    object_type: &'m str,
    fields: Vec<FieldFit<'m>>,
    links: Vec<LinkFit<'m>>,
}

impl<'m> TypeFit<'m> {
    pub(crate) fn between(
        (previous, before): (&'m Model, &V2Policy),
        (candidate, after): (&'m Model, &'m V2Policy),
        object_type: &'m str,
        scope: FitScope,
    ) -> Result<Option<Self>, CellError> {
        let (old_chain, chain) = (previous.chain(object_type)?, candidate.chain(object_type)?);
        let mut fields = Vec::new();
        for effective in &candidate.query_contract(object_type)?.properties {
            if effective.is_computed() {
                continue;
            }
            let name = effective.id.as_str();
            let column = candidate.column(object_type, name)?;
            let owner = column.table.object_type.as_str();
            let stored = candidate
                .query_contract(owner)?
                .property(name)
                .unwrap_or(effective);
            let (property, holder) = match scope {
                FitScope::Current => (effective, object_type),
                FitScope::Replay => (stored, owner),
            };
            let held = previous
                .query_contract(object_type)?
                .property(name)
                .and_then(|_| previous.query_contract(holder).ok()?.property(name))
                .filter(|held| !held.is_computed());
            let Some(held) = held else {
                let filled = match column.column.column {
                    Some(_) => migration_default(stored)?,
                    None => None,
                };
                let fits = match (&filled, scope) {
                    (None, _) => property.nullable,
                    (Some(_), FitScope::Replay) => true,
                    (Some(value), FitScope::Current) => property.check_runtime_value(value).is_ok(),
                };
                if !fits {
                    fields.push(FieldFit {
                        after: property,
                        before: None,
                        core: None,
                        exact: false,
                    });
                }
                continue;
            };
            let core = after
                .field_type(chain, name)
                .filter(|_| scope == FitScope::Current)
                .filter(|ty| {
                    before
                        .field_type(old_chain, name)
                        .is_none_or(|held| !ty_covers(ty, held))
                });
            let stricter = match scope {
                FitScope::Current => {
                    core.is_some() || !property.narrowing_reasons_from(held).is_empty()
                }
                FitScope::Replay => held.nullable && !property.nullable,
            };
            if stricter {
                fields.push(FieldFit {
                    after: property,
                    before: Some(held),
                    core,
                    exact: scope == FitScope::Current,
                });
            }
        }
        let links = match scope {
            FitScope::Current => Self::links(previous, candidate, object_type, chain)?,
            FitScope::Replay => Vec::new(),
        };
        Ok((!fields.is_empty() || !links.is_empty()).then_some(Self {
            object_type,
            fields,
            links,
        }))
    }

    fn links(
        previous: &'m Model,
        candidate: &'m Model,
        object_type: &str,
        chain: &[String],
    ) -> Result<Vec<LinkFit<'m>>, CellError> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        for owner in chain.iter().rev() {
            for link in &candidate.def(owner)?.links {
                let name = link.id.as_str();
                if !seen.insert(name) {
                    continue;
                }
                let Some((held, table)) = held_link(previous, object_type, name)? else {
                    if link.cardinality.required {
                        found.push(LinkFit {
                            name,
                            table: None,
                            before_target: link.target.as_str(),
                            target: None,
                            required: true,
                            one_target: false,
                            one_source: false,
                        });
                    }
                    continue;
                };
                let becomes_one = |now: Multiplicity, was: Multiplicity| {
                    now == Multiplicity::One && was != Multiplicity::One
                };
                let fit = LinkFit {
                    name,
                    table: Some(&table.table),
                    before_target: held.target.as_str(),
                    target: (link.target != held.target).then(|| link.target.as_str()),
                    required: link.cardinality.required && !held.cardinality.required,
                    one_target: becomes_one(link.cardinality.to, held.cardinality.to),
                    one_source: becomes_one(link.cardinality.from, held.cardinality.from),
                };
                if fit.required || fit.one_target || fit.one_source || fit.target.is_some() {
                    found.push(fit);
                }
            }
        }
        Ok(found)
    }

    pub(crate) fn misfit<E: SqlEngine>(
        &self,
        reader: &HostReader<'_, E>,
        candidate: &Model,
        world: &str,
        record: ObjectRecord,
    ) -> Result<Option<StoredMisfit>, CellError> {
        let named = |fit: &FieldFit<'_>| fit.after.id.as_str().to_owned();
        let (mut fields, mut added) = (Vec::new(), Vec::new());
        for fit in &self.fields {
            if fit.before.is_none() {
                added.push(named(fit));
            } else if !fit.admits(record.values.get(fit.after.id.as_str())) {
                fields.push(named(fit));
            }
        }
        let mut links = Vec::new();
        for fit in &self.links {
            if !fit.admits(reader, candidate, (world, &record.id))? {
                links.push(fit.name.to_owned());
            }
        }
        Ok(
            (!fields.is_empty() || !added.is_empty() || !links.is_empty()).then(|| StoredMisfit {
                world: world.to_owned(),
                id: record.id,
                version: record.version,
                fields,
                added,
                links,
            }),
        )
    }

    fn members(&self) -> Vec<String> {
        self.fields
            .iter()
            .map(|fit| fit.after.id.as_str())
            .chain(self.links.iter().map(|fit| fit.name))
            .map(str::to_owned)
            .collect()
    }
}

pub(crate) fn check_stored_records<E: SqlEngine>(
    engine: &E,
    previous: (&Model, &V2Policy),
    candidate: (&Model, &V2Policy),
    scope: FitScope,
) -> Result<(), CellError> {
    let reader = HostReader::new(engine, previous.0);
    let repeats = match scope {
        FitScope::Current => super::repeated_keys::find(engine, previous.0, candidate.0)?,
        FitScope::Replay => Vec::new(),
    };
    let (mut checked, mut types) = (0_u64, Vec::new());
    for name in candidate
        .0
        .object_types()
        .map(|def| def.name.as_str())
        .filter(|name| previous.0.has_type(name))
    {
        let Some(fit) = TypeFit::between(previous, candidate, name, scope)? else {
            continue;
        };
        let (records, complete) = scan(engine, &reader, candidate.0, &fit, scope, &mut checked)?;
        if !complete && records.is_empty() && types.is_empty() && repeats.is_empty() {
            return Err(CellError::DefinitionLawUnbounded {
                object_type: name.to_owned(),
                limit: MAX_LAW_CHECKED_OBJECTS,
            });
        }
        if !records.is_empty() {
            types.push(TypeMisfits {
                object_type: name.to_owned(),
                members: fit.members(),
                records,
                complete,
            });
        }
        if !complete {
            break;
        }
    }
    if types.is_empty() && repeats.is_empty() {
        Ok(())
    } else {
        Err(CellError::DefinitionStoredMisfit { types, repeats })
    }
}

fn scan<E: SqlEngine>(
    engine: &E,
    reader: &HostReader<'_, E>,
    candidate: &Model,
    fit: &TypeFit<'_>,
    scope: FitScope,
    checked: &mut u64,
) -> Result<(Vec<StoredMisfit>, bool), CellError> {
    let name = fit.object_type.to_owned();
    let root = reader
        .model()
        .tables(&name)?
        .first()
        .copied()
        .ok_or_else(|| refused(format!("the root table of `{name}` is unavailable")))?;
    let mut found = Vec::new();
    let mut cursor: Option<InvariantScanCursor> = None;
    loop {
        let rows = query_invariant_object_page(
            engine,
            &root.table,
            std::slice::from_ref(&name),
            cursor.as_ref(),
            500,
        )?;
        if rows.is_empty() {
            return Ok((found, true));
        }
        for values in rows {
            let row = SqlRow(values);
            let (world, id): (String, String) = (row.get(0)?, row.get(1)?);
            *checked = checked.saturating_add(1);
            if scope == FitScope::Current && *checked > MAX_LAW_CHECKED_OBJECTS {
                return Ok((found, false));
            }
            let record = reader
                .object(&world, &name, &id)?
                .ok_or_else(|| refused(format!("cannot resolve stored row of `{name}`")))?;
            found.extend(fit.misfit(reader, candidate, &world, record)?);
            if scope == FitScope::Replay && !found.is_empty() {
                return Ok((found, true));
            }
            cursor = Some(InvariantScanCursor { world, id });
        }
    }
}
