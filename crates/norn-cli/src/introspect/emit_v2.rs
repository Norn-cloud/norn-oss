use super::exact::MAX_INT_DIGITS;
use super::laws::{LawCandidate, QuarantineCandidate};
use super::markings::MarkingProposal;
use super::profiler::{ColumnProfile, Kind, TableProfile};
use super::relations::LinkDraft;
use super::steward::{StewardEntry, StewardLedger};
use std::collections::{BTreeMap, BTreeSet};

const INT_TYPE: &str = "T.int({ lo: -9007199254740991, hi: 9007199254740991 })";
const LIMIT: &str = "limit: { default: 50, max: 500 }";

pub(super) struct Draft<'a> {
    pub namespace: &'a str,
    pub tables: &'a [TableProfile],
    pub links: &'a [LinkDraft],
    pub laws: &'a [LawCandidate],
    pub markings: &'a [MarkingProposal],
    pub quarantine: &'a [QuarantineCandidate],
    pub steward: Option<&'a StewardLedger>,
}

fn literal(value: &impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

fn sanitize_comment(text: &str) -> String {
    text.chars()
        .map(|ch| if matches!(ch, '\n' | '\r') { ' ' } else { ch })
        .collect()
}

fn camel(id: &str) -> String {
    let mut out = String::new();
    for (index, word) in id.split('_').filter(|w| !w.is_empty()).enumerate() {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.push(if index == 0 {
                first
            } else {
                first.to_ascii_uppercase()
            });
            out.extend(chars);
        }
    }
    out
}

fn decimal(scale: u32) -> String {
    let digits = usize::try_from(MAX_INT_DIGITS).unwrap_or(15);
    let mut bound = "9".repeat(digits);
    if scale > 0 {
        bound.push('.');
        bound.push_str(&"9".repeat(usize::try_from(scale).unwrap_or(0)));
    }
    format!("T.decimal({{ scale: {scale}, lo: \"-{bound}\", hi: \"{bound}\" }})")
}

fn type_expr(column: &ColumnProfile, marking: Option<&str>) -> Result<String, String> {
    let base = match column.kind {
        Kind::Bool => "T.bool()".to_owned(),
        Kind::Int => INT_TYPE.to_owned(),
        Kind::Decimal => decimal(column.scale.unwrap_or(0)),
        Kind::Date => "T.date()".to_owned(),
        Kind::Instant => "T.instant()".to_owned(),
        Kind::Currency => "T.currency()".to_owned(),
        Kind::Text if !column.literals.is_empty() => {
            format!("T.enum({})", literal(&column.literals)?)
        }
        Kind::Text => format!("T.text({{ maxBytes: {} }})", column.max_bytes),
    };
    let ty = if column.nullable() {
        format!("T.option({base})")
    } else {
        base
    };
    Ok(match marking {
        Some(id) => format!("T.protected({}, {ty})", literal(&id)?),
        None => ty,
    })
}

fn format_steward_note(entry: Option<&StewardEntry>) -> String {
    let Some(entry) = entry else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(reviewer) = &entry.reviewer {
        parts.push(format!("reviewer={}", sanitize_comment(reviewer)));
    }
    if let Some(desc) = entry.effective_description() {
        parts.push(format!("description={}", sanitize_comment(desc)));
    }
    if let Some(reason) = &entry.incompatibility_reason {
        parts.push(format!("drift={}", sanitize_comment(reason)));
    } else if let Some(rationale) = &entry.rationale {
        parts.push(format!("rationale={}", sanitize_comment(rationale)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("; {}", parts.join("; "))
    }
}

struct Emitter<'a> {
    draft: &'a Draft<'a>,
    out: Vec<String>,
    bindings: BTreeSet<String>,
    ids: BTreeSet<String>,
}

impl Emitter<'_> {
    fn binding(&mut self, id: &str) -> String {
        super::unique(&camel(id), "", &mut self.bindings)
    }

    fn link_is_active(&self, link: &LinkDraft) -> bool {
        self.draft.steward.map_or_else(
            || link.confidence == "high",
            |ledger| ledger.link_is_active(link),
        )
    }

    fn links_of(&self, table: usize) -> impl Iterator<Item = &LinkDraft> {
        self.draft
            .links
            .iter()
            .filter(move |link| link.source.0 == table && self.link_is_active(link))
    }

    fn single_linked_columns(&self, table: usize) -> BTreeSet<usize> {
        self.links_of(table)
            .filter(|link| !link.is_composite())
            .map(|link| link.source.1)
            .collect()
    }

    fn column_description_comments(&self, table: &TableProfile) -> Vec<String> {
        let Some(ledger) = self.draft.steward else {
            return Vec::new();
        };
        table
            .columns
            .iter()
            .filter_map(|col| {
                let desc = ledger
                    .column_entry(&table.dataset, &col.name)
                    .and_then(StewardEntry::effective_description)?;
                Some(format!(
                    "// steward description ({}.{}): {}",
                    table.entity,
                    col.property,
                    sanitize_comment(desc)
                ))
            })
            .collect()
    }

    fn object(&mut self, index: usize, table: &TableProfile) -> Result<(), String> {
        let ns = self.draft.namespace;
        let linked = self.single_linked_columns(index);
        let lifecycle = table.lifecycle.as_ref();
        let marked: BTreeMap<usize, &str> = self
            .draft
            .markings
            .iter()
            .filter(|m| m.source.0 == index)
            .map(|m| (m.source.1, m.marking.as_str()))
            .collect();
        let mut lines = self.column_description_comments(table);
        lines.extend([
            format!("export const {} = Norn.object(domain, {{", table.entity),
            format!("  name: \"{}\",", table.entity),
            "  implements: [\"source.Synced\"],".to_owned(),
            "  properties: {".to_owned(),
        ]);
        let mut has_id = false;
        for (column_index, column) in table.columns.iter().enumerate() {
            if BTreeSet::contains(&linked, &column_index)
                || lifecycle.is_some_and(|l| l.column == column.name)
            {
                continue;
            }
            let marking = marked.get(&column_index).copied();
            let ty = if column.property == "id" {
                has_id = true;
                if column.kind == Kind::Text && !column.nullable() && column.literals.is_empty() {
                    type_expr(column, marking)?
                } else {
                    let text = format!("T.text({{ maxBytes: {} }})", column.max_bytes.max(256));
                    match marking {
                        Some(id) => format!("T.protected({}, {text})", literal(&id)?),
                        None => text,
                    }
                }
            } else {
                type_expr(column, marking)?
            };
            lines.push(format!("    {}: {ty},", column.property));
        }
        if !has_id {
            lines.push("    id: T.text({ maxBytes: 256 }),".to_owned());
        }
        lines.push("  },".to_owned());
        let entries: Vec<String> = self
            .links_of(index)
            .filter_map(|link| {
                let target = self.draft.tables.get(link.target_index)?;
                let card = link.link_cardinality;
                Some(format!(
                    "{}: T.link(\"{ns}.{}\", \"{card}\")",
                    link.member, target.entity
                ))
            })
            .collect();
        if !entries.is_empty() {
            lines.push(format!("  links: {{ {} }},", entries.join(", ")));
        }
        if let Some(lifecycle) = lifecycle {
            lines.push(format!(
                "  lifecycle: {{ states: {}, initial: {} }},",
                literal(&lifecycle.states)?,
                literal(&lifecycle.initial)?
            ));
        }
        if let Some(key) = table
            .key_index
            .filter(|key| !BTreeSet::contains(&linked, key))
            && let Some(column) = table.columns.get(key)
            && lifecycle.is_none_or(|l| l.column != column.name)
            && !column.nullable()
        {
            lines.push(format!("  unique: [[\"{}\"]],", column.property));
        }
        lines.push("})".to_owned());
        self.out.push(lines.join("\n"));
        Ok(())
    }

    fn quarantine(&mut self) -> Result<(), String> {
        if self.draft.quarantine.is_empty() {
            return Ok(());
        }
        let reasons: BTreeSet<&str> = self.draft.quarantine.iter().map(|q| q.reason).collect();
        self.out.push(format!(
            "export const QuarantineRow = Norn.object(domain, {{\n  name: \"QuarantineRow\",\n  implements: [\"source.Synced\"],\n  properties: {{\n    id: T.text({{ maxBytes: 256 }}),\n    dataset: T.text({{ maxBytes: 256 }}),\n    row_id: T.text({{ maxBytes: 256 }}),\n    reason: T.enum({}),\n    rule: T.text({{ maxBytes: 1024 }}),\n  }},\n}})",
            literal(&reasons)?
        ));
        let binding = self.binding("quarantine_row_summary");
        self.out.push(format!(
            "export const {binding} = Norn.view(domain, {{ id: \"quarantine_row_summary\", from: QuarantineRow, groupBy: [\"reason\"], select: {{ reason: (row) => row.reason, rows: Agg.count() }}, orderBy: [{{ column: \"reason\" }}], {LIMIT} }})"
        ));
        Ok(())
    }

    fn link_reviews(&mut self) {
        let tables = self.draft.tables;
        if let Some(ledger) = self.draft.steward {
            for link in self.draft.links {
                let entry = ledger.link_entry(link);
                let status = entry.map_or("pending", |e| e.status.as_str());
                let note = format_steward_note(entry);
                let total = link.matched_rows.saturating_add(link.orphan_rows);
                self.out.push(format!(
                    "// steward [{status}] link {}.{} -> {}.{} ({}, method={}, maxFanout={}): {} of {total} values match; orphan rows: {}{note}",
                    link.dataset,
                    link.column,
                    link.target,
                    link.target_column,
                    link.confidence,
                    link.evidence.method,
                    link.evidence.max_fanout,
                    link.matched_rows,
                    link.orphan_rows
                ));
            }
            return;
        }
        let name = |(table, column): (usize, usize)| {
            let table = tables.get(table)?;
            Some(format!(
                "{}.{}",
                table.entity,
                table.columns.get(column)?.property
            ))
        };
        for link in self
            .draft
            .links
            .iter()
            .filter(|link| link.confidence != "high")
        {
            let target = tables.get(link.target_index).and_then(|target| {
                let key = target.column(&link.target_column)?;
                name((link.target_index, key))
            });
            let (Some(from), Some(to)) = (name(link.source), target) else {
                continue;
            };
            let total = link.matched_rows.saturating_add(link.orphan_rows);
            self.out.push(format!(
                "// review link {from} -> {to} ({}): {} of {total} values match; orphan rows: {}",
                link.confidence, link.matched_rows, link.orphan_rows
            ));
        }
    }

    fn laws(&mut self) {
        for law in self.draft.laws {
            let Some(table) = self.draft.tables.get(law.table) else {
                continue;
            };
            if let Some(ledger) = self.draft.steward {
                let entry = ledger.law_entry(law);
                let status = entry.map_or("pending", |e| e.status.as_str());
                let note = format_steward_note(entry);
                if ledger.law_is_active(law) {
                    let binding = self.binding(&law.id);
                    let invariant = ledger.law_invariant(law);
                    self.out.push(format!(
                        "// steward [{status}] law {}{note}\nexport const {binding} = Norn.law(domain, {{ id: \"{}\", on: {}, invariant: (row) => {invariant} }})",
                        law.id, law.id, table.entity
                    ));
                } else {
                    let complete = law.satisfied_rows.saturating_add(law.violated_rows);
                    self.out.push(format!(
                        "// steward [{status}] law {}: {} holds on {} of {complete} sampled rows{note}",
                        law.id, law.expression, law.satisfied_rows
                    ));
                }
            } else if law.enforced {
                let binding = self.binding(&law.id);
                self.out.push(format!(
                    "export const {binding} = Norn.law(domain, {{ id: \"{}\", on: {}, invariant: (row) => {} }})",
                    law.id, table.entity, law.invariant
                ));
            } else {
                let complete = law.satisfied_rows.saturating_add(law.violated_rows);
                let why = if law.violated_rows > 0 {
                    format!("quarantined rows: {}", law.violated_rows)
                } else {
                    "an operand is nullable".to_owned()
                };
                self.out.push(format!(
                    "// review {}: {} holds on {} of {complete} sampled rows; {why}",
                    law.id, law.expression, law.satisfied_rows
                ));
            }
        }
    }

    fn actions_and_view(&mut self, index: usize, table: &TableProfile) {
        let entity = table.snake_entity();
        let mut select = Vec::new();
        let mut grouping = String::new();
        if let Some(lifecycle) = &table.lifecycle {
            for state in lifecycle.states.iter().filter(|s| **s != lifecycle.initial) {
                let id = super::unique(&format!("{entity}_set_{state}"), "_", &mut self.ids);
                let binding = self.binding(&id);
                self.out.push(format!(
                    "export const {binding} = Norn.action(domain, {{ id: \"{id}\", pins: {{ row: {} }}, decide: (_ctx) => ({{ refuse: [], write: {{ row: {{ status: \"{state}\" }} }} }}) }})",
                    table.entity
                ));
            }
            select.push("status: (row) => row.status".to_owned());
            "groupBy: [\"status\"], ".clone_into(&mut grouping);
        }
        select.push("rows: Agg.count()".to_owned());
        let linked = self.single_linked_columns(index);
        if let Some(column) = table.columns.iter().enumerate().find_map(|(i, c)| {
            (c.kind.numeric()
                && !c.nullable()
                && Some(i) != table.key_index
                && !linked.contains(&i)
                && !self.draft.markings.iter().any(|m| m.source == (index, i)))
            .then_some(c)
        }) {
            select.push(format!("sum_{0}: Agg.sum(\"{0}\")", column.property));
        }
        let order = if grouping.is_empty() {
            String::new()
        } else {
            "orderBy: [{ column: \"status\" }], ".to_owned()
        };
        let id = super::unique(&format!("{entity}_summary"), "_", &mut self.ids);
        let binding = self.binding(&id);
        self.out.push(format!(
            "export const {binding} = Norn.view(domain, {{ id: \"{id}\", from: {}, {grouping}select: {{ {} }}, {order}{LIMIT} }})",
            table.entity,
            select.join(", ")
        ));
    }

    fn access(&mut self) -> Result<(), String> {
        let markings: BTreeSet<&str> = self
            .draft
            .markings
            .iter()
            .map(|m| m.marking.as_str())
            .collect();
        let binding = self.binding("operator_access");
        self.out.push(if markings.is_empty() {
            format!("export const {binding} = Norn.access(domain, {{ id: \"operator\", roles: [\"operator\"] }})")
        } else {
            format!(
                "export const {binding} = Norn.access(domain, {{ id: \"operator\", roles: [\"operator\", \"auditor\"], reveal: {{ auditor: {} }} }})",
                literal(&markings)?
            )
        });
        Ok(())
    }
}

pub(super) fn emit(draft: &Draft<'_>) -> Result<String, String> {
    let ns = draft.namespace;
    let mut bindings: BTreeSet<String> = draft.tables.iter().map(|t| t.entity.clone()).collect();
    bindings.extend(["domain", "QuarantineRow", "Norn", "T", "E", "Agg"].map(str::to_owned));
    let mut header =
        vec!["// Drafted by norn introspect from sampled rows. Review every proposal.".to_owned()];
    if let Some(ledger) = draft.steward {
        let counts = ledger.counts();
        header.push(format!(
            "// Steward certification posture: {} current, {} overridden, {} pending, {} rejected, {} incompatible.",
            counts.current, counts.overridden, counts.pending, counts.rejected, counts.incompatible
        ));
    }
    header.push("import { Agg, E, Norn, T } from \"@norn/authoring/v2\"".to_owned());
    header.push(format!(
        "export const domain = Norn.domain({{ namespace: {}, version: \"1.0.0\", scope: [\"org\", \"environment\"], access: {} }})",
        literal(&ns)?,
        literal(&format!("{ns}.operator"))?
    ));
    let mut emitter = Emitter {
        draft,
        out: header,
        bindings,
        ids: BTreeSet::from(["quarantine_row_summary".to_owned()]),
    };
    for (index, table) in draft.tables.iter().enumerate() {
        emitter.object(index, table)?;
    }
    emitter.quarantine()?;
    emitter.link_reviews();
    emitter.laws();
    for (index, table) in draft.tables.iter().enumerate() {
        emitter.actions_and_view(index, table);
    }
    emitter.access()?;
    let mut text = emitter.out.join("\n\n");
    text.push('\n');
    Ok(text)
}
