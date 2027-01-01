mod money;

pub(super) use money::measures_in;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::MarkingId;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::v2::label::{IntegrityLevel, LabelSet, grants_endorse};
use norn_ir::v2::proof::DiagnosticWitness as FlowWitness;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{ViewIrV2, ViewValue, is_view_scalar};
use serde_json::Value;

use super::{Grants, SLOT, Site, World, approved, codes, describe, granted};
use crate::admitted_world_core::{plan_order_keys, validate_grouped_reads};
use crate::ifc::v2::admission::ActionFlows;
use crate::ifc::v2::summary::{DeclassifyGuard, WriteTarget};

const ROW: &str = "row";

struct ViewContext<'a> {
    pointer: &'a str,
    view: &'a ViewIrV2,
    raw: &'a Value,
    access: Option<&'a str>,
    grants: &'a Grants,
    revealed: &'a LabelSet,
    policy: &'a str,
}

fn view_is_grouped(view: &ViewIrV2) -> bool {
    !view.group_by.is_empty()
        || view
            .select
            .iter()
            .any(|column| matches!(column.value, ViewValue::Aggregate { .. }))
}

fn check_grouped_property(
    site: &mut Site<'_>,
    view: &ViewIrV2,
    pointer: &str,
    property: &PropertyId,
    detail: String,
) {
    let mut prop_ids = BTreeMap::<String, u64>::new();
    let mut next_id = 1_u64;
    let mut group_ids = Vec::with_capacity(view.group_by.len());
    for prop in &view.group_by {
        let id = *prop_ids.entry(prop.as_str().to_owned()).or_insert_with(|| {
            let id = next_id;
            next_id = next_id.saturating_add(1);
            id
        });
        group_ids.push(id);
    }
    let read_id = prop_ids.get(property.as_str()).copied().unwrap_or(0);
    if !validate_grouped_reads(&group_ids, &[read_id]) {
        site.push(codes::CORE_ADMIT, pointer, detail);
    }
}

fn check_grouped_rule_reads(
    site: &mut Site<'_>,
    view: &ViewIrV2,
    at: &str,
    member: &str,
    facts: &crate::ifc::v2::admission::ProgramFacts,
) {
    if !view_is_grouped(view) || !member.starts_with("/select/") {
        return;
    }
    for footprint in facts.admitted().footprints().prefetch.by_source.values() {
        for path in footprint.reads.iter().chain(&footprint.exists) {
            if path.hops.is_empty() {
                check_grouped_property(
                    site,
                    view,
                    at,
                    &path.property,
                    format!(
                        "{}: grouped view computed column reads {} outside groupBy",
                        view.view_id,
                        path.property.as_str()
                    ),
                );
            }
        }
    }
}

fn check_order_columns(site: &mut Site<'_>, pointer: &str, view: &ViewIrV2) {
    let mut col_ids = BTreeMap::<&str, u64>::new();
    let mut select_ids = Vec::with_capacity(view.select.len());
    for (idx, column) in view.select.iter().enumerate() {
        let id = u64::try_from(idx).unwrap_or(u64::MAX).saturating_add(1);
        col_ids.entry(column.name.as_str()).or_insert(id);
        select_ids.push(id);
    }
    let order_cols: Vec<u64> = view
        .order_by
        .iter()
        .map(|spec| col_ids.get(spec.column.as_str()).copied().unwrap_or(0))
        .collect();
    let order_dirs: Vec<u8> = view.order_by.iter().map(|_| 0_u8).collect();
    if plan_order_keys(&select_ids, &order_cols, &order_dirs).is_none() {
        for (ord_idx, spec) in view.order_by.iter().enumerate() {
            if !col_ids.contains_key(spec.column.as_str()) {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{pointer}/orderBy/{ord_idx}/column"),
                    format!(
                        "{}: orderBy column {} is not a declared output column",
                        view.view_id, spec.column
                    ),
                );
            }
        }
    }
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
    if let Some(display) = &view.presentation
        && let Err(error) = display.validate(
            view.select
                .iter()
                .map(|column| (column.name.as_str(), &column.ty)),
        )
    {
        site.push(codes::CORE_ADMIT, &format!("{pointer}/presentation"), error);
    }
    let mut names = BTreeSet::new();
    for (col_index, column) in view.select.iter().enumerate() {
        if !names.insert(&column.name) {
            site.push(
                codes::CORE_ADMIT,
                &format!("{pointer}/select/{col_index}/name"),
                format!("{}: duplicate output column {}", view.view_id, column.name),
            );
        }
        if !is_view_scalar(&column.ty) {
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
    check_order_columns(site, pointer, view);
    if view_is_grouped(view) {
        for (col_idx, column) in view.select.iter().enumerate() {
            if let ViewValue::Field { path } = &column.value
                && path.hops.is_empty()
            {
                check_grouped_property(
                    site,
                    view,
                    &format!("{pointer}/select/{col_idx}"),
                    &path.property,
                    format!(
                        "{}: grouped view column {} reads {} outside groupBy",
                        view.view_id,
                        column.name,
                        path.property.as_str()
                    ),
                );
            }
        }
    }
}

impl World {
    pub(super) fn view(
        &self,
        site: &mut Site<'_>,
        index: usize,
        raw: &Value,
        owner: Option<&str>,
        catalog: &crate::EffectiveCatalog,
    ) {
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
        let laws: Vec<&RulePayloadV3> = self
            .governed
            .get(view.from.as_str())
            .into_iter()
            .flatten()
            .filter_map(|law| law.decoded.as_ref().map(|decoded| &decoded.payload))
            .collect();
        money::check(site, &pointer, &view, catalog, &laws);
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
            budget: norn_core::fuel::V2_VIEW_FUEL,
            ..super::snapshot_env(aliases.keys().cloned())
        };
        let Some((payload, facts)) = site.admit(&at, &raw_rule, &env) else {
            return;
        };
        site.matches(&at, &payload.rule_id, &facts);
        check_grouped_rule_reads(site, ctx.view, &at, member, &facts);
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

    pub(super) fn revealed(&self, grants: &Grants) -> LabelSet {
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
