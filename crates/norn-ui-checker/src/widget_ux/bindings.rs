//! Data bindings, query filters/sorts, physical `SQLite` column limits, and source availability.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_instance::{EffectiveKind, EffectiveObjectType, EffectiveProperty};
use norn_checker::entity_lowering::entity_object_type;
use norn_checker::graph::{cycle_groups, topological_order};
use norn_expr::Type;
use norn_ir::{
    ArtifactKind, ArtifactPayload, JsonValue, PropertyType, WidgetActionLocation,
    WidgetActionPlacement, WidgetComponent, WidgetDataBinding, WidgetDataQuery, WidgetFieldTarget,
    WidgetFilter, WidgetFilterOperator, WidgetFilterValue, WidgetForm, WidgetKeyValue,
    WidgetPageBounds, WidgetSelectionMode, WidgetSort, WidgetUxActionBinding, WidgetValueType,
};

use super::child_grid::child_grid_component;
use super::indexing::binding_record_dependencies;
use super::types::{
    is_orderable_type, is_ordered_filter_operator, property_type, types_compatible, value_type,
};
use super::{ActionSurface, Usage, UxChecker, path_index};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingColumnError {
    Computed,
    Overflow,
    NotDeclared,
    Unavailable,
}

fn is_detail_query(query: &WidgetDataQuery) -> bool {
    matches!(
        query,
        WidgetDataQuery::ObjectDetail { .. } | WidgetDataQuery::ObjectRuntimeDetail { .. }
    )
}

fn first_cycle_edge<'a>(
    refs: &'a [(usize, usize, String)],
    group: &BTreeSet<usize>,
) -> Option<&'a str> {
    refs.iter()
        .find(|(from, to, _)| set_has_usize(group, *from) && set_has_usize(group, *to))
        .map(|(_, _, ptr)| ptr.as_str())
}

fn find_property<'a>(
    def: &'a norn_ir::ObjectTypeDef,
    property_id: &str,
) -> Option<&'a norn_ir::Property> {
    def.properties.iter().find(|p| p.id.as_str() == property_id)
}

fn is_inherited(inherited: &BTreeSet<String>, id: &str) -> bool {
    inherited.contains(id)
}

fn is_sort_type(property: &EffectiveProperty) -> bool {
    matches!(
        &property.kind,
        EffectiveKind::Base(
            PropertyType::Text { .. }
                | PropertyType::Enum { .. }
                | PropertyType::Integer { .. }
                | PropertyType::Boolean {}
                | PropertyType::Date {}
        )
    )
}

fn set_has_usize(set: &BTreeSet<usize>, value: usize) -> bool {
    set.contains(&value)
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_bindings(&mut self) {
        for (i, binding) in self.ux.data_bindings.iter().enumerate() {
            let path = format!("/payload/ux/dataBindings/{i}");
            let Some(entity) = self.resolve_ref(
                &binding.object.id,
                &binding.object.version,
                &ArtifactKind::Entity,
                &format!("{path}/object"),
            ) else {
                continue;
            };
            let ArtifactPayload::Entity(payload) = &entity.payload else {
                continue;
            };
            let object = match entity_object_type(payload) {
                Ok(Some(o)) => o,
                Ok(None) => {
                    self.error(
                        &format!("{path}/object"),
                        "binding artifact does not define an object type",
                    );
                    continue;
                }
                Err(e) => {
                    self.error(
                        &format!("{path}/object"),
                        format!("binding entity cannot be decoded: {e}"),
                    );
                    continue;
                }
            };
            let Some(Ok(effective)) = self.catalog.object_type(&entity.artifact_id) else {
                self.error(
                    &format!("{path}/object"),
                    "binding object type is not available in the effective entity catalog",
                );
                continue;
            };
            if effective.name.as_str() != object.root.object_type.name.as_str() {
                self.error(
                    &format!("{path}/object"),
                    "binding artifact does not own the resolved object type",
                );
                continue;
            }
            self.check_data_query(binding, effective, i, &path);
        }
    }

    pub(super) fn check_binding_record_cycles(&self) {
        let bindings = &self.ux.data_bindings;
        let indices: BTreeMap<&str, usize> = bindings
            .iter()
            .enumerate()
            .map(|(i, b)| (b.binding_id.as_str(), i))
            .collect();
        let mut requires: BTreeMap<usize, BTreeSet<usize>> =
            (0..bindings.len()).map(|i| (i, BTreeSet::new())).collect();
        let mut refs = Vec::new();
        for (i, b) in bindings.iter().enumerate() {
            for (src_id, ptr) in binding_record_dependencies(b, i) {
                if let Some(&src_i) = indices.get(src_id) {
                    requires.entry(i).or_default().insert(src_i);
                    refs.push((i, src_i, ptr));
                }
            }
        }
        let (_, blocked) = topological_order(&requires, |i| i);
        for group in cycle_groups(&requires, &blocked) {
            let Some(ptr) = first_cycle_edge(&refs, &group) else {
                continue;
            };
            let names: Vec<&str> = group
                .iter()
                .filter_map(|&i| bindings.get(i))
                .map(|b| b.binding_id.as_str())
                .collect();
            self.error(
                ptr,
                format!("data bindings {names:?} have a query record dependency cycle; their current records cannot initialize"),
            );
        }
    }

    fn check_data_query(
        &mut self,
        binding: &WidgetDataBinding,
        object: &EffectiveObjectType,
        index: usize,
        path: &str,
    ) {
        match &binding.query {
            WidgetDataQuery::ObjectList {
                filters,
                sort,
                page,
            } => {
                self.check_page_bounds(page, &format!("{path}/query/page"));
                for (i, filter) in filters.iter().enumerate() {
                    let fp = format!("{path}/query/filters/{i}");
                    self.check_filter(filter, &binding.binding_id, &fp);
                    self.check_filter_column(filter, &binding.binding_id, object, &fp);
                }
                if sort.len() > 1 {
                    self.error(
                        &format!("{path}/query/sort"),
                        "binding list sorting supports at most one sort key because indexes provide one exact property order",
                    );
                }
                for (i, key) in sort.iter().enumerate() {
                    self.check_sort(
                        key,
                        &binding.binding_id,
                        object,
                        &format!("{path}/query/sort/{i}"),
                    );
                }
            }
            WidgetDataQuery::ObjectRuntimeDetail {
                page_id,
                parameter_id,
            } => {
                self.check_context_page_at(page_id, &format!("{path}/query/pageId"));
                if !self
                    .context_parameter(page_id, parameter_id)
                    .is_some_and(|p| {
                        p.required
                            && p.value_type == WidgetValueType::Text
                            && p.runtime_key_of.as_ref() == Some(&binding.object)
                    })
                {
                    self.error(
                        &format!("{path}/query/parameterId"),
                        "runtime detail requires a required text parameter marked with the exact bound entity",
                    );
                }
            }
            WidgetDataQuery::ObjectDetail { key } => {
                self.check_object_detail_query(object, key, path);
            }
            WidgetDataQuery::LinkTraversal {
                source_binding_id,
                link_id,
                max_depth,
                max_rows,
                page,
            } => self.check_link_traversal(
                binding,
                object,
                index,
                (source_binding_id, link_id, max_depth.0, max_rows.0, page),
                path,
            ),
        }
    }

    fn check_object_detail_query(
        &mut self,
        object: &EffectiveObjectType,
        key: &[WidgetKeyValue],
        path: &str,
    ) {
        let supplied: Vec<&str> = key.iter().map(|m| m.property_id.as_str()).collect();
        if supplied.iter().collect::<BTreeSet<_>>().len() != supplied.len() {
            self.error(
                &format!("{path}/query/key"),
                "object detail identity key contains a duplicate property",
            );
            return;
        }
        let matches = object.keys.iter().any(|id| {
            id.components
                .iter()
                .map(norn_ir::PropertyId::as_str)
                .eq(supplied.iter().copied())
        });
        if !matches {
            self.error(
                &format!("{path}/query/key"),
                "object detail key must exactly match one declared identity key in component order",
            );
        }
        for (i, member) in key.iter().enumerate() {
            let Some(prop) = object.property(&member.property_id) else {
                self.error(
                    &format!("{path}/query/key/{i}/propertyId"),
                    "identity property does not exist on the bound object",
                );
                continue;
            };
            self.check_filter_value(
                &member.value,
                prop,
                &format!("{path}/query/key/{i}/value"),
                None,
            );
        }
    }

    fn check_link_traversal(
        &mut self,
        binding: &WidgetDataBinding,
        object: &EffectiveObjectType,
        index: usize,
        spec: (&str, &str, u64, u64, &WidgetPageBounds),
        path: &str,
    ) {
        let (src_id, link_id, max_depth, max_rows, page) = spec;
        self.check_page_bounds(page, &format!("{path}/query/page"));
        if max_depth == 0 || max_rows == 0 || page.max_size.0 > max_rows {
            self.error(
                &format!("{path}/query"),
                "link traversal requires positive depth and row bounds, with page.maxSize no greater than maxRows",
            );
        }
        let Some((src_idx, src_binding)) = self
            .ux
            .data_bindings
            .iter()
            .enumerate()
            .find(|(_, c)| c.binding_id == src_id)
        else {
            self.error(
                &format!("{path}/query/sourceBindingId"),
                "link traversal source binding does not exist",
            );
            return;
        };
        if src_idx >= index {
            self.error(
                &format!("{path}/query/sourceBindingId"),
                "link traversal source must be declared before its target binding",
            );
        }
        if !self.record_source_available(src_id, path) {
            self.error(
                &format!("{path}/query/sourceBindingId"),
                "link traversal source must be a detail record or a single-selection list",
            );
        }
        let Some(src_entity) = self.resolve_ref(
            &src_binding.object.id,
            &src_binding.object.version,
            &ArtifactKind::Entity,
            &format!("/payload/ux/dataBindings/{src_idx}/object"),
        ) else {
            return;
        };
        let Some(Ok(src_obj)) = self.catalog.object_type(&src_entity.artifact_id) else {
            self.error(
                &format!("{path}/query/linkId"),
                "source object type is unavailable",
            );
            return;
        };
        let Some(link) = self
            .catalog
            .links_for_object_type(src_obj.name.as_str())
            .and_then(|ls| ls.iter().find(|l| l.id.as_str() == link_id))
        else {
            self.error(
                &format!("{path}/query/linkId"),
                "link is not declared on the source object type",
            );
            return;
        };
        if let Some(target) = self.entity_object_name(&binding.object, &format!("{path}/object")) {
            let valid = self.catalog.target_types(link.target.as_str());
            if target != link.target.as_str() && !valid.is_some_and(|ts| ts.contains(&target)) {
                self.error(
                    &format!("{path}/object"),
                    "traversal result binding does not match the declared link target",
                );
            }
        }
        if link.cardinality.to == norn_ir::Multiplicity::One
            && is_detail_query(&src_binding.query)
            && max_rows > 1
        {
            self.error(
                &format!("{path}/query/maxRows"),
                "a single-valued link cannot return more than one row per source object",
            );
        }
        if max_depth > 1
            && (src_obj.name != object.name || link.target.as_str() != src_obj.name.as_str())
        {
            self.error(
                &format!("{path}/query/maxDepth"),
                "traversal depth greater than one requires a recursive self-target link",
            );
        }
    }

    fn check_page_bounds(&mut self, bounds: &WidgetPageBounds, path: &str) {
        if bounds.size.0 == 0 || bounds.max_size.0 == 0 || bounds.size > bounds.max_size {
            self.error(
                path,
                "page bounds require positive size and maxSize, with size no greater than maxSize",
            );
        }
    }

    fn check_filter(&mut self, filter: &WidgetFilter, binding_id: &str, path: &str) {
        if filter.property.binding_id != binding_id {
            self.error(
                &format!("{path}/property/bindingId"),
                "filter property must belong to the queried binding",
            );
        }
        let Some(prop) = self.resolve_property(&filter.property, &format!("{path}/property"))
        else {
            return;
        };
        if is_ordered_filter_operator(filter.operator)
            && property_type(prop).is_none_or(|ty| !is_orderable_type(&ty))
        {
            self.error(
                &format!("{path}/operator"),
                "ordered comparison requires a text, numeric, date, or timestamp property",
            );
        }
        if filter.operator == WidgetFilterOperator::In {
            match &filter.value {
                WidgetFilterValue::Literal {
                    value: JsonValue::Array(vals),
                } => {
                    for (i, v) in vals.iter().enumerate() {
                        self.check_literal_value(v, prop, &format!("{path}/value/{i}"));
                    }
                }
                WidgetFilterValue::Record { property } if property.property_id == "$key" => {
                    self.error(
                        &format!("{path}/value"),
                        "runtime keys cannot supply query or filter values",
                    );
                }
                WidgetFilterValue::Literal { .. }
                | WidgetFilterValue::ContextParameter { .. }
                | WidgetFilterValue::Record { .. } => {
                    self.error(
                        &format!("{path}/value"),
                        "the in operator requires a literal array of values",
                    );
                }
            }
        } else {
            self.check_filter_value(
                &filter.value,
                prop,
                &format!("{path}/value"),
                Some(filter.operator),
            );
        }
    }

    fn check_filter_column(
        &mut self,
        filter: &WidgetFilter,
        binding_id: &str,
        object: &EffectiveObjectType,
        path: &str,
    ) {
        if filter.property.binding_id != binding_id
            || object.property(&filter.property.property_id).is_none()
        {
            return;
        }
        let pp = format!("{path}/property");
        if let Err(err) = self.binding_property_column_owner(object, &filter.property.property_id) {
            let msg = match err {
                BindingColumnError::Computed => {
                    "computed filter properties have no stored column for a binding index"
                }
                BindingColumnError::Overflow => {
                    "filter property is stored in the overflow payload, not a physical column for a binding index"
                }
                BindingColumnError::NotDeclared => {
                    "filter property is not declared on the object hierarchy and has no physical column for a binding index"
                }
                BindingColumnError::Unavailable => {
                    "filter property storage cannot be resolved for a binding index"
                }
            };
            self.error(&pp, msg);
        }
    }

    fn check_sort(
        &mut self,
        sort: &WidgetSort,
        binding_id: &str,
        object: &EffectiveObjectType,
        path: &str,
    ) {
        if sort.property.binding_id != binding_id {
            self.error(
                &format!("{path}/property/bindingId"),
                "sort property must belong to the queried binding",
            );
            return;
        }
        let pp = format!("{path}/property");
        let Some(prop) = self.resolve_property(&sort.property, &pp) else {
            return;
        };
        if prop.is_computed() {
            self.error(
                &pp,
                "computed sort properties have no stored column and cannot provide exact indexed order",
            );
            return;
        }
        if !is_sort_type(prop) {
            self.error(
                &pp,
                "sort property type has no exact binding-index order; supported types are text, enum, integer, boolean, and date",
            );
            return;
        }
        match self.binding_property_column_owner(object, &sort.property.property_id) {
            Ok(owner) => match object.lineage.last() {
                None => self.error(
                    &pp,
                    "sort property storage has no hierarchy root for an exact binding index",
                ),
                Some(root) if owner != root.as_str() => self.error(
                    &pp,
                    "sort property is declared below the hierarchy root and cannot provide exact order from the root binding index",
                ),
                Some(_) => {}
            },
            Err(BindingColumnError::Computed) => self.error(
                &pp,
                "computed sort properties have no stored column and cannot provide exact indexed order",
            ),
            Err(BindingColumnError::Overflow) => self.error(
                &pp,
                "sort property is stored in the overflow payload, not a physical column, and cannot provide exact indexed order",
            ),
            Err(BindingColumnError::NotDeclared) => self.error(
                &pp,
                "sort property is not declared on the object hierarchy and has no physical column for exact indexed order",
            ),
            Err(BindingColumnError::Unavailable) => self.error(
                &pp,
                "sort property storage cannot be resolved for exact binding-index order",
            ),
        }
    }

    fn binding_property_column_owner(
        &self,
        object: &EffectiveObjectType,
        property_id: &str,
    ) -> Result<String, BindingColumnError> {
        let mut decl = None;
        for (li, name) in object.lineage.iter().enumerate().rev() {
            let def = self
                .object_type_definition(name.as_str())
                .ok_or(BindingColumnError::Unavailable)?;
            if let Some(prop) = find_property(&def, property_id) {
                decl = Some((li, name.as_str().to_owned(), def.clone(), prop.clone()));
                break;
            }
        }
        let (li, owner, def, prop) = decl.ok_or(BindingColumnError::NotDeclared)?;
        if prop.computed.is_some() {
            return Err(BindingColumnError::Computed);
        }
        let mut inherited = BTreeSet::new();
        for anc in object.lineage.iter().skip(li.saturating_add(1)) {
            let adef = self
                .object_type_definition(anc.as_str())
                .ok_or(BindingColumnError::Unavailable)?;
            inherited.extend(adef.properties.iter().map(|p| p.id.as_str().to_owned()));
        }
        let stored: Vec<_> = def
            .properties
            .iter()
            .filter(|c| c.computed.is_none() && !is_inherited(&inherited, c.id.as_str()))
            .collect();
        let col = stored
            .iter()
            .position(|c| c.id.as_str() == property_id)
            .ok_or(BindingColumnError::NotDeclared)?;
        let sys = if def.extends.is_none() { 5 } else { 3 };
        let budget = norn_ir::MAX_SQLITE_COLUMNS_PER_TABLE.saturating_sub(sys);
        let phys = if stored.len() > budget {
            budget.saturating_sub(1)
        } else {
            stored.len()
        };
        if col >= phys {
            return Err(BindingColumnError::Overflow);
        }
        Ok(owner)
    }

    fn object_type_definition(&self, name: &str) -> Option<norn_ir::ObjectTypeDef> {
        let mut cache = self.object_type_defs.borrow_mut();
        let defs = cache.get_or_insert_with(|| {
            let mut map = BTreeMap::new();
            for art in self.all.iter().rev() {
                if !norn_checker::entity_scopes::scope_visible(&self.owner.scope, &art.scope) {
                    continue;
                }
                if let ArtifactPayload::Entity(payload) = &art.payload
                    && let Ok(Some(entity)) = entity_object_type(payload)
                {
                    map.entry(entity.root.object_type.name.as_str().to_owned())
                        .or_insert(entity.root.object_type);
                }
            }
            map
        });
        defs.get(name).cloned()
    }

    fn check_filter_value(
        &mut self,
        value: &WidgetFilterValue,
        property: &EffectiveProperty,
        path: &str,
        op: Option<WidgetFilterOperator>,
    ) {
        match value {
            WidgetFilterValue::Literal { value } => {
                if matches!(value, JsonValue::Null) && op.is_some_and(is_ordered_filter_operator) {
                    self.error(path, "ordered filter values cannot be null");
                } else {
                    self.check_literal_value(value, property, path);
                }
            }
            WidgetFilterValue::ContextParameter {
                page_id,
                parameter_id,
            } => {
                self.check_context_filter_value(page_id, parameter_id, property, path, op);
            }
            WidgetFilterValue::Record { property } if property.property_id == "$key" => {
                self.error(path, "runtime keys cannot supply query or filter values");
            }
            WidgetFilterValue::Record { property: source } => {
                if !self.bindings.contains_key(source.binding_id.as_str()) {
                    self.error(path, "record value names an unknown data binding");
                    return;
                }
                if !self.record_source_available(&source.binding_id, path) {
                    self.error(path, "record value requires a detail record, list row, or single selection context");
                }
                let Some(src_prop) = self.resolve_property(source, path) else {
                    return;
                };
                let (Some(actual), Some(expected)) =
                    (property_type(src_prop), property_type(property))
                else {
                    self.error(
                        path,
                        "record value has an unresolved or opaque property type",
                    );
                    return;
                };
                if !types_compatible(&actual, &expected) {
                    self.error(
                        path,
                        "record value property type is incompatible with the target property",
                    );
                }
                if op.is_some_and(is_ordered_filter_operator) && !is_orderable_type(&actual) {
                    self.error(
                        path,
                        "ordered filter value must be text, numeric, date, or timestamp",
                    );
                }
            }
        }
    }

    fn check_context_filter_value(
        &self,
        page_id: &str,
        parameter_id: &str,
        property: &EffectiveProperty,
        path: &str,
        op: Option<WidgetFilterOperator>,
    ) {
        self.check_context_page_at(page_id, path);
        let Some(page) = self.pages.get(page_id) else {
            self.error(path, "context value names an unknown page");
            return;
        };
        let Some(param) = page
            .context_params
            .iter()
            .find(|p| p.param_id == parameter_id)
        else {
            self.error(path, "context value names an unknown page parameter");
            return;
        };
        let actual = value_type(param.value_type, param.required);
        let Some(expected) = property_type(property) else {
            self.error(path, "filter property has an unresolved or opaque type");
            return;
        };
        if !types_compatible(&actual, &expected) {
            self.error(
                path,
                "context parameter type is incompatible with the filter property",
            );
        }
        if matches!(actual, Type::Optional(_)) {
            self.error(
                path,
                "optional context parameters cannot supply a filter value",
            );
        }
        if param.runtime_key_of.is_some() {
            self.error(
                path,
                "runtime-key context parameters cannot supply query or filter values",
            );
        }
        if op.is_some_and(is_ordered_filter_operator) && matches!(actual, Type::Bool | Type::Json) {
            self.error(
                path,
                "ordered filter value must be text, numeric, date, or timestamp",
            );
        }
    }

    fn check_literal_value(&mut self, value: &JsonValue, prop: &EffectiveProperty, path: &str) {
        if matches!(value, JsonValue::Null) && prop.nullable {
            return;
        }
        let Ok(val) = norn_checker::entity_instance::instance_json(value) else {
            self.error(path, "literal cannot be represented as a runtime value");
            return;
        };
        if let Err(err) = prop.check_value(&val) {
            self.error(
                path,
                format!("literal does not match its property: {err:?}"),
            );
        }
    }

    pub(super) fn list_rendered_at(&self, binding_id: &str, path: &str) -> bool {
        let pages = self.pages_at(path);
        !pages.is_empty()
            && self
                .rendered_lists
                .get(binding_id)
                .is_some_and(|r| pages.iter().all(|p| p.is_some() && r.contains(p)))
    }

    pub(super) fn selection_available_at(&self, bid: &str, path: &str) -> bool {
        if !self.list_rendered_at(bid, path) {
            return false;
        }
        let pl_ok = |p: &WidgetActionPlacement| {
            p.location == WidgetActionLocation::Selection
                && p.selection_binding_id.as_deref() == Some(bid)
        };
        if let Some(i) = path_index(path, "/payload/ux/actionBindings/") {
            let Some(b) = self.ux.action_bindings.get(i) else {
                return false;
            };
            if self
                .ux
                .forms
                .iter()
                .any(|f| f.submit_binding_id == b.binding_id)
            {
                return false;
            }
            let mut pls = self
                .ux
                .action_placements
                .iter()
                .filter(|p| p.binding_id == b.binding_id);
            return pls.clone().next().is_some() && pls.all(|p| p.form_id.is_none() && pl_ok(p));
        }
        if let Some(i) = path_index(path, "/payload/ux/actionPlacements/") {
            return self.ux.action_placements.get(i).is_some_and(pl_ok);
        }
        if let Some(i) = path_index(path, "/payload/ux/fields/") {
            return self
                .ux
                .fields
                .get(i)
                .is_some_and(|f| matches!(&f.target, WidgetFieldTarget::Property { .. }));
        }
        if path_index(path, "/payload/ux/overrides/").is_some() {
            return self
                .usage_at(path)
                .filter(
                    |u| !matches!(u, Usage::Semantic(id) if self.form_owned_semantics.contains(id)),
                )
                .and_then(|u| self.usage_surfaces.get(&u))
                .is_some_and(|ss| {
                    !ss.is_empty() && ss.iter().all(|s| !matches!(s, ActionSurface::Form(_)))
                });
        }
        path_index(path, "/payload/ux/navigationItems/").is_some()
    }

    pub(super) fn record_source_available(&self, bid: &str, path: &str) -> bool {
        self.bindings
            .get(bid)
            .is_some_and(|b| is_detail_query(&b.query))
            || (self.list_selections.get(bid) == Some(&WidgetSelectionMode::Single)
                && self.list_rendered_at(bid, path))
    }

    pub(super) fn value_source_available_at(
        &self,
        bid: &str,
        path: &str,
        form: Option<&WidgetForm>,
    ) -> bool {
        match form {
            Some(f) => {
                f.data_binding_id.as_deref() == Some(bid)
                    && self.record_source_available_for_form(f, bid)
            }
            None => self.record_source_available_at(bid, path),
        }
    }

    pub(super) fn record_source_available_for_form(&self, form: &WidgetForm, bid: &str) -> bool {
        let Some(i) = self.ux.forms.iter().position(|c| c.form_id == form.form_id) else {
            return false;
        };
        let path = format!("/payload/ux/forms/{i}");
        self.record_source_available(bid, &path)
            || (self.list_row_contexts.contains(bid)
                && self.list_rendered_at(bid, &path)
                && self.ux.action_placements.iter().any(|p| {
                    p.form_id.as_deref() == Some(form.form_id.as_str())
                        && p.selection_binding_id.as_deref() == Some(bid)
                        && match p.location {
                            WidgetActionLocation::Row => true,
                            WidgetActionLocation::Selection => {
                                self.list_selections.get(bid) == Some(&WidgetSelectionMode::Single)
                            }
                            WidgetActionLocation::Toolbar
                            | WidgetActionLocation::Detail
                            | WidgetActionLocation::FormFooter => false,
                        }
                }))
    }

    pub(super) fn draft_source_available_at(&self, form_id: &str, path: &str) -> bool {
        let Some(usage) = self.usage_at(path) else {
            return false;
        };
        if let Usage::Action(id) = &usage {
            return self
                .action_bindings
                .get(id.as_str())
                .is_some_and(|b| self.action_draft_available(b, form_id));
        }
        self.usage_surfaces.get(&usage).is_some_and(|ss| {
            !ss.is_empty()
                && ss
                    .iter()
                    .all(|s| matches!(s, ActionSurface::Form(id) if id == form_id))
        })
    }

    fn action_draft_available(&self, b: &WidgetUxActionBinding, form_id: &str) -> bool {
        let mut pls = self
            .ux
            .action_placements
            .iter()
            .filter(|p| p.binding_id == b.binding_id);
        let mut forms = self
            .ux
            .forms
            .iter()
            .filter(|f| f.submit_binding_id == b.binding_id);
        (pls.clone().next().is_some() || forms.clone().next().is_some())
            && pls.all(|p| {
                if let Some(open) = &p.form_id {
                    open == form_id && p.location != WidgetActionLocation::FormFooter
                } else {
                    p.location == WidgetActionLocation::FormFooter
                        && self
                            .usage_surfaces
                            .get(&Usage::Placement(p.placement_id.clone()))
                            .is_some_and(|ss| {
                                !ss.is_empty()
                                    && ss.iter().all(
                                        |s| matches!(s, ActionSurface::Form(id) if id == form_id),
                                    )
                            })
                }
            })
            && forms.all(|f| f.form_id == form_id)
    }

    pub(super) fn record_source_available_at(&self, bid: &str, path: &str) -> bool {
        if self.is_bounded_list_binding(bid) && !self.list_rendered_at(bid, path) {
            return false;
        }
        if let Some(i) = path_index(path, "/payload/ux/navigationItems/") {
            return self.ux.navigation_items.get(i).is_some_and(|it| {
                self.navigation_record_contexts(&it.item_id, path)
                    .contains(bid)
            });
        }
        if let Some(i) = path_index(path, "/payload/ux/actionBindings/") {
            return self.action_record_available(i, bid);
        }
        if let Some(i) = path_index(path, "/payload/ux/forms/") {
            return self.ux.forms.get(i).is_some_and(|f| {
                f.data_binding_id.as_deref() == Some(bid)
                    && self.record_source_available_for_form(f, bid)
            });
        }
        if self.record_source_available(bid, path) {
            return true;
        }
        if !self.list_row_contexts.contains(bid) {
            return false;
        }
        if let Some(i) = path_index(path, "/payload/ux/fields/") {
            return self.ux.fields.get(i).is_some_and(|f| match &f.target {
                WidgetFieldTarget::Property { property } => {
                    property.binding_id == bid && self.row_record_available_at(bid, path)
                }
                WidgetFieldTarget::ChildRowProperty {
                    form_id,
                    collection_id,
                    ..
                } => child_grid_component(self.ux, form_id, collection_id).is_some_and(|c| {
                    matches!(c, WidgetComponent::ChildGrid { data_binding_id: Some(gb), .. } if gb == bid)
                        && self.row_record_available_at(bid, path)
                }),
                WidgetFieldTarget::FormInput { form_id, .. }
                | WidgetFieldTarget::ParentProperty { form_id, .. } => self
                    .forms
                    .get(form_id.as_str())
                    .is_some_and(|form| self.record_source_available_for_form(form, bid)),
            });
        }
        if let Some(i) = path_index(path, "/payload/ux/actionPlacements/") {
            return self.ux.action_placements.get(i).is_some_and(|p| {
                p.location == WidgetActionLocation::Row
                    && p.selection_binding_id.as_deref() == Some(bid)
            });
        }
        path_index(path, "/payload/ux/overrides/").is_some()
            && self.row_record_available_at(bid, path)
    }

    fn action_record_available(&self, idx: usize, bid: &str) -> bool {
        let Some(b) = self.ux.action_bindings.get(idx) else {
            return false;
        };
        if b.inputs.record_binding_id.as_deref() != Some(bid) {
            return false;
        }
        let path = format!("/payload/ux/actionBindings/{idx}");
        if self.is_bounded_list_binding(bid) && !self.list_rendered_at(bid, &path) {
            return false;
        }
        let mut pls = self
            .ux
            .action_placements
            .iter()
            .filter(|p| p.binding_id == b.binding_id);
        let mut forms = self
            .ux
            .forms
            .iter()
            .filter(|f| f.submit_binding_id == b.binding_id);
        (pls.clone().next().is_some() || forms.clone().next().is_some())
            && pls.all(|p| match p.location {
                WidgetActionLocation::Row => p.selection_binding_id.as_deref() == Some(bid),
                WidgetActionLocation::Selection => {
                    p.selection_binding_id.as_deref() == Some(bid)
                        && self.list_selections.get(bid) == Some(&WidgetSelectionMode::Single)
                }
                WidgetActionLocation::Detail => self.record_source_available(bid, &path),
                WidgetActionLocation::FormFooter => b
                    .inputs
                    .draft_form_id
                    .as_deref()
                    .and_then(|fid| self.forms.get(fid))
                    .is_some_and(|f| {
                        f.data_binding_id.as_deref() == Some(bid)
                            && self.record_source_available_for_form(f, bid)
                    }),
                WidgetActionLocation::Toolbar => false,
            })
            && forms.all(|f| {
                f.data_binding_id.as_deref() == Some(bid)
                    && self.record_source_available_for_form(f, bid)
            })
    }

    fn row_record_available_at(&self, bid: &str, path: &str) -> bool {
        self.usage_at(path)
            .and_then(|u| self.usage_surfaces.get(&u))
            .is_some_and(|ss| {
                !ss.is_empty()
                    && ss
                        .iter()
                        .all(|s| matches!(s, ActionSurface::List(id) if id == bid))
            })
    }
}
