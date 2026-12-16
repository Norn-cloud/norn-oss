#![doc = " Point link reads and bounded neighborhood pagination."]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use norn_ir::RuntimeValue as Value;
use norn_projections::ValueEncoding;
use norn_projections::sqlite_ddl::{
    OVERFLOW_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, WORLD_COLUMN, quote_identifier,
};
use serde::{Deserialize, Serialize};

use super::{HostReader, decode_row, query_projected, to_i64, to_u64};
use crate::codec::{DecodeContext, ValueOwner};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::reactive::DecodeBudget;
use crate::system::LINK_VERSIONS;

const MAX_LINK_PAGE_CANDIDATES: usize = 1_000;
const MAX_LINK_PAGE_BYTES: u64 = 16 * 1024 * 1024;
const LINK_CANDIDATE_ROW_OVERHEAD: u64 = 64;

type LinkTargetVersion = (String, String, u64);

macro_rules! link_dto {
    ($( $(#[derive($($d:path),+)])? $(#[serde($($s:meta),+)])? pub struct $n:ident { $( $(#[$fm:meta])* pub $f:ident : $t:ty ),* $(,)? } )*) => {$(
        $(#[derive($($d),+)])?
        $(#[serde($($s),+)])?
        pub struct $n { $( $(#[$fm])* pub $f: $t ),* }
    )*};
}

link_dto! {
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct LinkRecord { pub source: String, pub target: String, pub values: BTreeMap<String, Value> }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct LinkRef { pub source_type: String, pub link: String, pub source: String, pub target_type: String, pub target: String }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct LinkPagePosition {
        pub link_table: String, pub source: String, pub target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub row_locator: Option<u64>,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct LinkEdgeRecord { pub edge: LinkRef, pub version: u64, pub position: LinkPagePosition }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct LinkReadPage { pub items: Vec<LinkEdgeRecord>, pub candidate_count: usize, pub candidate_bytes: u64, pub next_after: Option<LinkPagePosition>, pub has_more_candidates: bool }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkDirection {
    Out,
    In,
    Both,
}

fn decode_link_ref(row: &SqlRow) -> Result<(String, LinkRef), CellError> {
    Ok((
        row.get(0)?,
        LinkRef {
            source: row.get(1)?,
            target: row.get(2)?,
            link: row.get(3)?,
            source_type: row.get(4)?,
            target_type: row.get(5)?,
        },
    ))
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = " The links `link` from `source` (of `object_type`) in `world`, by target id."]
    pub fn links(
        &self,
        world: &str,
        object_type: &str,
        link: &str,
        source: &str,
    ) -> Result<Vec<LinkRecord>, CellError> {
        self.check_live()?;
        let (_, table) = self.model.link(object_type, link)?;
        let mut cols = vec![(TARGET_COLUMN, false)];
        cols.extend(table.columns.iter().filter_map(|c| {
            c.column
                .as_deref()
                .map(|n| (n, c.encoding == ValueEncoding::Integer))
        }));
        if table.has_overflow {
            cols.push((OVERFLOW_COLUMN, false));
        }
        let suffix = format!(
            "FROM {} WHERE {}=?1 AND {}=?2 ORDER BY {}",
            quote_identifier(&table.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(SOURCE_COLUMN),
            quote_identifier(TARGET_COLUMN),
        );
        let rows = query_projected(
            self.conn,
            &table.table,
            &cols,
            &suffix,
            params![world, source],
        )?;
        let source_type = self
            .root_row(world, object_type, source)?
            .map_or_else(|| object_type.to_owned(), |(c, _, _)| c);
        let owner = ValueOwner::Link {
            source_type: &source_type,
            link,
        };
        rows.into_iter()
            .map(|vals| {
                let row = SqlRow(vals);
                let target: String = row.get(0)?;
                let values = decode_row(
                    DecodeContext {
                        model: self.model,
                        owner,
                    },
                    &table.table,
                    &table.columns,
                    table.has_overflow,
                    &row,
                    1,
                )?;
                Ok(LinkRecord {
                    source: source.to_owned(),
                    target,
                    values,
                })
            })
            .collect()
    }

    #[doc = " Target ids of at most `limit` links `link` from `source`, within `max_bytes`."]
    pub fn link_targets(
        &self,
        world: &str,
        object_type: &str,
        link: &str,
        source: &str,
        limit: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<String>>, CellError> {
        self.check_live()?;
        let (_, table) = self.model.link(object_type, link)?;
        let from = format!(
            "FROM {} WHERE {}=?1 AND {}=?2 ORDER BY {} LIMIT ?3",
            quote_identifier(&table.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(SOURCE_COLUMN),
            quote_identifier(TARGET_COLUMN),
        );
        let fetch = i64::try_from(limit)
            .unwrap_or(MAX_SAFE_INTEGER)
            .min(MAX_SAFE_INTEGER);
        let bindings = [
            SqlValue::from(world),
            SqlValue::from(source),
            SqlValue::from(fetch),
        ];
        let target_bytes = self.conn.query_row(
            &format!(
                "SELECT COALESCE(SUM(b),0) FROM (SELECT octet_length({}) AS b {from})",
                quote_identifier(TARGET_COLUMN)
            ),
            &bindings,
            |r| r.get(0),
        )?;
        if to_u64(target_bytes, "link target key bytes")? > max_bytes {
            return Ok(None);
        }
        self.conn
            .query(
                &format!("SELECT {} {from}", quote_identifier(TARGET_COLUMN)),
                &bindings,
            )?
            .into_iter()
            .map(|v| SqlRow(v).get(0))
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    #[doc = " Bounded live targets of one outgoing link with each edge's CAS version."]
    pub fn link_targets_with_versions(
        &self,
        world: &str,
        object_type: &str,
        link: &str,
        source: &str,
        limit: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<LinkTargetVersion>>, CellError> {
        self.check_live()?;
        let (_, table) = self.model.link(object_type, link)?;
        let Some(targets) =
            self.link_targets(world, object_type, link, source, limit, max_bytes)?
        else {
            return Ok(None);
        };
        let mut reads = Vec::with_capacity(targets.len());
        for target in targets {
            let Some((version, target_type)) =
                self.link_version_row(world, &table.table, source, &target)?
            else {
                return Ok(None);
            };
            reads.push((target, target_type, version));
        }
        Ok(Some(reads))
    }

    pub(crate) fn link_version_row(
        &self,
        world: &str,
        link_table: &str,
        source: &str,
        target: &str,
    ) -> Result<Option<(u64, String)>, CellError> {
        let row: Option<(i64, String)> = self.conn.query_optional(
            &format!("SELECT \"version\",\"target_type\" FROM \"{LINK_VERSIONS}\" WHERE \"world\"=?1 AND \"link_table\"=?2 AND \"source\"=?3 AND \"target\"=?4"),
            params![world, link_table, source, target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        row.map(|(v, t)| Ok((to_u64(v, "link version")?, t)))
            .transpose()
    }

    pub(crate) fn canonical_type(&self, name: &str) -> String {
        self.model
            .chain(name)
            .ok()
            .and_then(<[String]>::first)
            .map_or_else(|| name.to_owned(), Clone::clone)
    }

    #[doc = " Compare-and-swap version of link `link` from `source` to `target`."]
    pub fn link_version(
        &self,
        world: &str,
        object_type: &str,
        link: &str,
        source: &str,
        target_type: &str,
        target: &str,
    ) -> Result<u64, CellError> {
        self.check_live()?;
        let (root, target_root, mut version) = (
            self.root_type(object_type)?,
            self.canonical_type(target_type),
            None,
        );
        for table in &self.model.schema().link_tables {
            if table.link.as_str() != link || self.root_type(table.source.as_str())? != root {
                continue;
            }
            let cur = match self.link_version_row(world, &table.table, source, target)? {
                Some((c, written)) if self.canonical_type(&written) == target_root => c,
                Some(_) | None => 0,
            };
            version = Some(version.map_or(cur, |k: u64| k.max(cur)));
        }
        version.ok_or_else(|| CellError::UnknownLink {
            object_type: object_type.to_owned(),
            link: link.to_owned(),
        })
    }

    #[doc = " Read one link from `source` to `target`, if present."]
    pub fn link(
        &self,
        world: &str,
        object_type: &str,
        link: &str,
        source: &str,
        target: &str,
    ) -> Result<Option<LinkRecord>, CellError> {
        self.check_live()?;
        crate::link_guard::point_link(self, world, object_type, link, source, None, target)
    }

    #[doc = " Read one bounded page of live links touching an existing object."]
    #[allow(
        clippy::too_many_arguments,
        reason = "public bounded link pagination API"
    )]
    pub fn links_touching_page(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        direction: LinkDirection,
        link_type: Option<&str>,
        after: Option<&LinkPagePosition>,
        limit: usize,
    ) -> Result<LinkReadPage, CellError> {
        self.links_touching_page_inner(
            world,
            object_type,
            id,
            direction,
            link_type,
            after,
            limit,
            None,
            MAX_LINK_PAGE_BYTES,
        )?
        .ok_or(CellError::OutOfRange("link read budget"))
    }

    #[doc = " Read a link page while charging its raw candidates before fetching."]
    #[allow(
        clippy::too_many_arguments,
        reason = "public budgeted link pagination API"
    )]
    pub fn links_touching_page_with_budget(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        direction: LinkDirection,
        link_type: Option<&str>,
        after: Option<&LinkPagePosition>,
        limit: usize,
        budget: &mut DecodeBudget,
        max_candidate_bytes: u64,
    ) -> Result<Option<LinkReadPage>, CellError> {
        self.check_live()?;
        budget.depend(crate::reactive::Dependency::Object {
            object_type: self.canonical_type(object_type),
            key: id.to_owned(),
        })?;
        budget.depend(crate::reactive::Dependency::Links {
            object_type: object_type.to_owned(),
            key: id.to_owned(),
            link: link_type.map(str::to_owned),
            outgoing: direction != LinkDirection::In,
            incoming: direction != LinkDirection::Out,
        })?;
        self.links_touching_page_inner(
            world,
            object_type,
            id,
            direction,
            link_type,
            after,
            limit,
            Some(budget),
            max_candidate_bytes,
        )
    }

    fn link_row_live(
        &self,
        world: &str,
        table: &str,
        source: &str,
        target: &str,
    ) -> Result<bool, CellError> {
        Ok(self
            .conn
            .query_optional(
                &format!(
                    "SELECT 1 FROM {} WHERE {}=?1 AND {}=?2 AND {}=?3",
                    quote_identifier(table),
                    quote_identifier(WORLD_COLUMN),
                    quote_identifier(SOURCE_COLUMN),
                    quote_identifier(TARGET_COLUMN)
                ),
                params![world, source, target],
                |_| Ok(()),
            )?
            .is_some())
    }

    fn object_type_names(&self, concrete: &str) -> Result<Vec<String>, CellError> {
        let mut names = self.model.chain(concrete)?.to_vec();
        names.extend(
            self.model
                .interface_aliases(concrete)
                .into_iter()
                .map(str::to_owned),
        );
        Ok(names)
    }

    fn edge_matches(
        &self,
        edge: &LinkRef,
        id: &str,
        concrete: &str,
        names: &[String],
        direction: LinkDirection,
    ) -> bool {
        let out = edge.source == id && self.model.is_a(concrete, &edge.source_type);
        let inc = edge.target == id && names.contains(&edge.target_type);
        match direction {
            LinkDirection::Out => out,
            LinkDirection::In => inc,
            LinkDirection::Both => out || inc,
        }
    }

    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "bounded keyset link scan with budget preflight and liveness filtering"
    )]
    fn links_touching_page_inner(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        direction: LinkDirection,
        link_type: Option<&str>,
        after: Option<&LinkPagePosition>,
        limit: usize,
        mut budget: Option<&mut DecodeBudget>,
        max_candidate_bytes: u64,
    ) -> Result<Option<LinkReadPage>, CellError> {
        if limit == 0 || limit > MAX_LINK_PAGE_CANDIDATES {
            return Err(CellError::OutOfRange("link page candidate limit"));
        }
        if self.model().tables(object_type)?.is_empty() {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        }
        let min_bytes = u64::try_from(limit)
            .unwrap_or(u64::MAX)
            .saturating_mul(LINK_CANDIDATE_ROW_OVERHEAD);
        if budget
            .as_deref()
            .is_some_and(|b| b.remaining_rows() < limit || b.remaining_bytes() < min_bytes)
        {
            return Ok(None);
        }
        let Some((concrete, _, _)) = self.root_row(world, object_type, id)? else {
            return Ok(Some(LinkReadPage {
                items: Vec::new(),
                candidate_count: 0,
                candidate_bytes: 0,
                next_after: None,
                has_more_candidates: false,
            }));
        };
        let names = self.object_type_names(&concrete)?;
        if let Some(budget) = budget.as_deref_mut() {
            for name in &names {
                let (outgoing, incoming) = (
                    direction != LinkDirection::In && self.model.is_a(&concrete, name),
                    direction != LinkDirection::Out,
                );
                if outgoing || incoming {
                    budget.depend(crate::reactive::Dependency::Links {
                        object_type: name.clone(),
                        key: id.to_owned(),
                        link: link_type.map(str::to_owned),
                        outgoing,
                        incoming,
                    })?;
                }
            }
        }
        let dir = match direction {
            LinkDirection::Out => "\"source\"=?2",
            LinkDirection::In => "\"target\"=?2",
            LinkDirection::Both => "(\"source\"=?2 OR \"target\"=?2)",
        };
        let (mut args, mut where_sql) = (
            vec![SqlValue::from(world), SqlValue::from(id)],
            format!("\"world\"=?1 AND {dir}"),
        );
        if let Some(lt) = link_type {
            args.push(SqlValue::from(lt));
            let _written = write!(where_sql, " AND \"link\"=?{}", args.len());
        }
        if let Some(pos) = after {
            if let Some(loc) = pos.row_locator {
                args.push(SqlValue::from(to_i64(loc, "link scan locator")?));
                let _written = write!(
                    where_sql,
                    " AND (\"link_table\",\"source\",\"target\")>(SELECT \"link_table\",\"source\",\"target\" FROM \"{LINK_VERSIONS}\" WHERE rowid=?{} AND \"world\"=?1)",
                    args.len()
                );
            } else {
                let p = args.len();
                args.extend([
                    SqlValue::from(pos.link_table.as_str()),
                    SqlValue::from(pos.source.as_str()),
                    SqlValue::from(pos.target.as_str()),
                ]);
                let _written = write!(
                    where_sql,
                    " AND (\"link_table\",\"source\",\"target\")>(?{},?{},?{})",
                    p.saturating_add(1),
                    p.saturating_add(2),
                    p.saturating_add(3)
                );
            }
        }
        args.push(SqlValue::from(
            i64::try_from(limit.saturating_add(1)).unwrap_or(MAX_SAFE_INTEGER),
        ));
        let (limit_idx, order) = (
            args.len(),
            "\"link_table\" COLLATE BINARY,\"source\" COLLATE BINARY,\"target\" COLLATE BINARY",
        );
        let meta = self.conn.query(
            &format!("SELECT rowid,COALESCE(octet_length(\"link_table\"),0)+COALESCE(octet_length(\"source\"),0)+COALESCE(octet_length(\"target\"),0)+COALESCE(octet_length(\"link\"),0)+COALESCE(octet_length(\"source_type\"),0)+COALESCE(octet_length(\"target_type\"),0) FROM \"{LINK_VERSIONS}\" WHERE {where_sql} ORDER BY {order} LIMIT ?{limit_idx}"),
            &args,
        )?;
        let has_more = meta.len() > limit;
        let mut candidate_bytes = 0_u64;
        for row in meta.iter().take(limit) {
            candidate_bytes = candidate_bytes
                .saturating_add(LINK_CANDIDATE_ROW_OVERHEAD)
                .saturating_add(to_u64(
                    SqlRow(row.clone()).get::<i64>(1)?,
                    "link candidate bytes",
                )?);
        }
        if candidate_bytes > MAX_LINK_PAGE_BYTES.min(max_candidate_bytes) {
            if limit > 1 {
                return self.links_touching_page_inner(
                    world,
                    object_type,
                    id,
                    direction,
                    link_type,
                    after,
                    limit / 2,
                    budget,
                    max_candidate_bytes,
                );
            }
            let loc = to_u64(
                SqlRow(
                    meta.first()
                        .ok_or(CellError::OutOfRange("link scan metadata"))?
                        .clone(),
                )
                .get(0)?,
                "link scan locator",
            )?;
            return Ok(Some(LinkReadPage {
                items: Vec::new(),
                candidate_count: 1,
                candidate_bytes: 0,
                next_after: has_more.then(|| LinkPagePosition {
                    link_table: String::new(),
                    source: String::new(),
                    target: String::new(),
                    row_locator: Some(loc),
                }),
                has_more_candidates: has_more,
            }));
        }
        let selected = meta.len().min(limit);
        if let Some(budget) = budget {
            if budget.rows < selected || !budget.charge(candidate_bytes) {
                return Ok(None);
            }
            budget.rows = budget.rows.saturating_sub(selected);
        }
        if let Some(last) = args.last_mut() {
            *last = SqlValue::from(i64::try_from(selected).unwrap_or(MAX_SAFE_INTEGER));
        }
        let rows = self.conn.query(
            &format!("SELECT \"link_table\",\"source\",\"target\",\"link\",\"source_type\",\"target_type\",\"version\" FROM \"{LINK_VERSIONS}\" WHERE {where_sql} ORDER BY {order} LIMIT ?{limit_idx}"),
            &args,
        )?;
        let (candidate_count, mut items, mut last_pos) = (rows.len(), Vec::new(), None);
        for values in rows {
            let row = SqlRow(values);
            let (table, edge) = decode_link_ref(&row)?;
            let version = to_u64(row.get(6)?, "link version")?;
            let position = LinkPagePosition {
                link_table: table.clone(),
                source: edge.source.clone(),
                target: edge.target.clone(),
                row_locator: None,
            };
            last_pos = Some(position.clone());
            if self
                .model
                .schema()
                .link_tables
                .iter()
                .any(|d| d.table == table)
                && self.edge_matches(&edge, id, &concrete, &names, direction)
                && self.link_row_live(world, &table, &edge.source, &edge.target)?
            {
                items.push(LinkEdgeRecord {
                    edge,
                    version,
                    position,
                });
            }
        }
        Ok(Some(LinkReadPage {
            items,
            candidate_count,
            candidate_bytes,
            next_after: has_more.then_some(last_pos).flatten(),
            has_more_candidates: has_more,
        }))
    }

    #[doc = " Every live link touching object `id` (addressed as `object_type`)."]
    pub fn links_touching(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Vec<LinkRef>, CellError> {
        let Some((concrete, _, _)) = self.root_row(world, object_type, id)? else {
            return Ok(Vec::new());
        };
        let names = self.object_type_names(&concrete)?;
        let rows = self.conn.query(
            &format!("SELECT \"link_table\",\"source\",\"target\",\"link\",\"source_type\",\"target_type\" FROM \"{LINK_VERSIONS}\" WHERE \"world\"=?1 AND (\"source\"=?2 OR \"target\"=?2) ORDER BY \"link_table\",\"source\",\"target\""),
            params![world, id],
        )?;
        let mut out = Vec::new();
        for values in rows {
            let (table, edge) = decode_link_ref(&SqlRow(values))?;
            if self.edge_matches(&edge, id, &concrete, &names, LinkDirection::Both)
                && self.link_row_live(world, &table, &edge.source, &edge.target)?
            {
                out.push(edge);
            }
        }
        Ok(out)
    }
}
