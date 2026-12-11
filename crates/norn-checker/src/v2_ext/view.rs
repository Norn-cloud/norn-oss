//! Enforcement of the `Norn.view` declarations an entity's v2 extension
//! carries in `views`.
//!
//! A view's filter and every computed column are admitted once by
//! `norn-core`, like any v2 program. A view returns its rows to whoever may
//! read it, so every output is a sink labelled by what the view's access
//! policy lets some role reveal: each program's result and whether it can
//! trap, and the declared label of every field column, aggregate column and
//! group key. A marked property read only by the filter or an ordering still
//! decides which rows the caller sees, so it needs the same grant.

use std::collections::BTreeMap;

use norn_ir::MarkingId;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::label::{IntegrityLevel, LabelSet, grants_endorse};
use norn_ir::v2::proof::DiagnosticWitness as FlowWitness;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{ViewIrV2, ViewValue};
use serde_json::Value;

use super::{BUDGET, Grants, SLOT, Site, World, approved, codes, describe, granted};
use crate::ifc::v2::admission::ActionFlows;
use crate::ifc::v2::summary::{DeclassifyGuard, WriteTarget};

/// The alias a static view path is resolved through.
const ROW: &str = "row";

fn supported_column_ty(ty: &CoreType) -> bool {
    match ty {
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. } => true,
        CoreType::Option { inner } => supported_column_ty(inner),
        CoreType::Date
        | CoreType::Instant
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

struct ViewContext<'a> {
    pointer: &'a str,
    view: &'a ViewIrV2,
    raw: &'a Value,
    access: Option<&'a str>,
    grants: &'a Grants,
    revealed: &'a LabelSet,
    policy: &'a str,
}

fn validate_view_shape(site: &mut Site<'_>, pointer: &str, view: &ViewIrV2) {
    if view.default_limit == 0 || view.default_limit > view.max_limit {
        site.push(
            codes::CORE_ADMIT,
            pointer,
            format!(
                "{}: view limits must satisfy 1 <= defaultLimit ({}) <= maxLimit ({})",
                view.view_id, view.default_limit, view.max_limit
            ),
        );
    }
    for (col_index, column) in view.select.iter().enumerate() {
        if !supported_column_ty(&column.ty) {
            site.push(
                codes::CORE_ADMIT,
                &format!("{pointer}/select/{col_index}"),
                format!(
                    "{}: column {} has unsupported view type",
                    view.view_id, column.name
                ),
            );
        }
        if let ViewValue::Computed { rule } = &column.value
            && rule.output != column.ty
        {
            site.push(
                codes::CORE_ADMIT,
                &format!("{pointer}/select/{col_index}"),
                format!(
                    "{}: computed column {} output type does not match column type",
                    view.view_id, column.name
                ),
            );
        }
    }
    if let Some(filter) = &view.filter
        && filter.output != CoreType::Bool
    {
        site.push(
            codes::CORE_ADMIT,
            &format!("{pointer}/filter"),
            format!("{}: view filter must return bool", view.view_id),
        );
    }
}

impl World {
    /// Admit every program of the view at `views/<index>` and check that
    /// nothing it reads carries a marking its access policy does not reveal.
    pub(super) fn view(&self, site: &mut Site<'_>, index: usize, raw: &Value, owner: Option<&str>) {
        let pointer = format!("{SLOT}/views/{index}");
        let view: ViewIrV2 = match serde_json::from_value(raw.clone()) {
            Ok(view) => view,
            Err(error) => {
                site.push(
                    codes::CORE_ADMIT,
                    &pointer,
                    format!("v2 view does not decode: {error}"),
                );
                return;
            }
        };
        if let Some(owner) = owner
            && owner != view.from.0
        {
            site.push(
                codes::CORE_ADMIT,
                &format!("{pointer}/from"),
                format!(
                    "{}: view declared on {} cannot read {}",
                    view.view_id, owner, view.from.0
                ),
            );
            return;
        }
        validate_view_shape(site, &pointer, &view);
        let none = Grants::new();
        let access = view.access.as_deref();
        let grants = access.and_then(|id| self.policies.get(id)).unwrap_or(&none);
        let revealed = self.revealed(grants);
        let policy = access.unwrap_or("no access policy");
        let row_label = self
            .row(&view.from.0)
            .unwrap_or_else(|_| self.every.clone());
        if !self.catalog.flows_to(&row_label, &revealed) {
            site.push(
                codes::IFC_FLOW,
                &pointer,
                format!(
                    "{}: rows of marked {} flow into the view, which {policy} reveals to no role",
                    view.view_id, view.from.0
                ),
            );
        }
        let ctx = ViewContext {
            pointer: &pointer,
            view: &view,
            raw,
            access,
            grants,
            revealed: &revealed,
            policy,
        };
        for (member, rule) in view.rules() {
            self.view_rule(site, &ctx, &member, rule);
        }
        self.outputs(site, &pointer, &view, &revealed, policy);
    }

    fn view_rule(
        &self,
        site: &mut Site<'_>,
        ctx: &ViewContext<'_>,
        member: &str,
        rule: &RulePayloadV3,
    ) {
        let at = format!("{}{member}", ctx.pointer);
        let raw_rule = ctx.raw.pointer(member).cloned().unwrap_or(Value::Null);
        let mut foreign_slice = false;
        for entry in &rule.slice {
            if entry.object_type != ctx.view.from {
                foreign_slice = true;
                site.push(
                    codes::CORE_ADMIT,
                    &at,
                    format!(
                        "{}: rule slice alias {} targets {}, not {}",
                        ctx.view.view_id, entry.name, entry.object_type.0, ctx.view.from.0
                    ),
                );
            }
        }
        if foreign_slice {
            return;
        }
        let aliases: BTreeMap<String, String> = rule
            .slice
            .iter()
            .map(|entry| (entry.name.clone(), ctx.view.from.0.clone()))
            .collect();
        let env = norn_core::CoreEnv {
            aliases: aliases
                .keys()
                .map(|alias| (alias.clone(), ReadSource::Snapshot))
                .collect(),
            budget: BUDGET,
        };
        let Some((payload, facts)) = site.admit(&at, &raw_rule, &env) else {
            return;
        };
        site.matches(&at, &payload.rule_id, &facts);
        let core = facts.admitted().program();
        let schema = self.schema(core, &aliases);
        let rules = approved(core, ctx.grants);
        let target = WriteTarget {
            object_type: ctx.view.from.clone(),
            property: PropertyId(member.to_owned()),
            value: core.body.result,
            sink: ctx.revealed.clone(),
        };
        let flows = ActionFlows {
            preconditions: &[],
            identity: &[],
            writes: std::slice::from_ref(&target),
            governing: &[],
            declassify: DeclassifyGuard {
                ledger_category: None,
                access_policy: ctx.access,
                scope_required: &[],
                rules: &rules,
                endorse_granted: ctx.grants.keys().any(|marking| grants_endorse(marking)),
            },
            schema: &schema,
        };
        let report = facts.summarize(&self.catalog, &flows);
        for finding in report.findings {
            if let FlowWitness::IfcFlowPath { source, .. } = finding {
                site.push(
                    codes::IFC_FLOW,
                    &at,
                    format!(
                        "{}: {} flows into the rows of view {} ({member}), which {} reveals to no role",
                        payload.rule_id,
                        describe(&source),
                        ctx.view.view_id,
                        ctx.policy
                    ),
                );
            }
        }
        let decider = self.floor(&report.summary.commit_pc, &schema);
        if !self.catalog.flows_to(&decider, ctx.revealed) {
            site.push(
                codes::IFC_FLOW,
                &at,
                format!(
                    "{}: whether view {} returns rows depends on {}, which {} reveals to no role",
                    payload.rule_id,
                    ctx.view.view_id,
                    describe(&report.summary.commit_pc),
                    ctx.policy
                ),
            );
        }
    }

    /// Check that every field column, aggregate column and group key of
    /// `view` reads only markings `revealed` covers.
    fn outputs(
        &self,
        site: &mut Site<'_>,
        pointer: &str,
        view: &ViewIrV2,
        revealed: &LabelSet,
        policy: &str,
    ) {
        let aliases = BTreeMap::from([(ROW.to_owned(), view.from.0.clone())]);
        for (member, path) in view.paths() {
            let read = ReadPath {
                alias: ROW.to_owned(),
                hops: path.hops,
                property: path.property,
            };
            let label = self
                .read(&aliases, &read)
                .unwrap_or_else(|| self.every.clone());
            if !self.catalog.flows_to(&label, revealed) {
                let mut segments: Vec<&str> =
                    read.hops.iter().map(norn_ir::LinkId::as_str).collect();
                segments.push(read.property.as_str());
                site.push(
                    codes::IFC_FLOW,
                    &format!("{pointer}{member}"),
                    format!(
                        "{}: marked {}.{} is an output of the view, which {policy} reveals to no role",
                        view.view_id,
                        view.from.0,
                        segments.join(".")
                    ),
                );
            }
        }
    }

    /// The join of every declared marking `grants` let some role reveal. A
    /// view only discloses, so it accepts untrusted rows: integrity bounds
    /// writes and decisions, never reads.
    fn revealed(&self, grants: &Grants) -> LabelSet {
        let ids: Vec<MarkingId> = self
            .catalog
            .declared_ids()
            .filter(|id| granted(grants, id.as_str()))
            .cloned()
            .collect();
        LabelSet {
            integrity: IntegrityLevel::Untrusted,
            ..self.catalog.label(&ids).unwrap_or_default()
        }
    }
}
