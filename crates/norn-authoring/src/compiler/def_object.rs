//! Object-owned definitions use the same lowering and exact version as explicit definitions.
use std::collections::{BTreeSet, HashMap, HashSet};
use tsrs_ast::{Kind, Node, SourceFile, get_source_file_of_node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::canonical::is_dotted_lower_id;
use super::def_fields::{ObjectFields, field_error};
use super::def_helpers::{DefinitionCompiler, LoweredDef, Members, OBJECT, OBJECT_TYPES};
use super::schema::{MAX_SCHEMA_DEPTH, ProjectedProperty};
use super::types::{CompileError, EnvelopeOptions, is_string_literal_like};
use super::value_schema::ExpansionBudget;

pub(super) type PackVersions = HashMap<P<SourceFile>, HashMap<P<Node>, BTreeSet<String>>>;
type ActionSelection = (P<Node>, String, P<Node>);

pub(super) const TRAIT: &str = "@norn/traits#defineTrait";

struct TraitContract {
    name: String,
    version: String,
    members: Members,
}

impl DefinitionCompiler<'_> {
    pub(super) fn object_members(
        &self,
        checker: &mut Checker,
        call: P<Node>,
    ) -> Result<Members, CompileError> {
        let [name, spec] = call.as_call_expression().arguments().nodes() else {
            return Err(field_error(
                "object takes a qualified name and a spec",
                call,
            ));
        };
        let raw = self.closed_record(
            checker,
            *spec,
            &[
                "title",
                "version",
                "description",
                "role",
                "consumption",
                "fields",
                "properties",
                "extends",
                "implements",
                "traits",
                "distinctFrom",
                "acknowledge",
                "links",
                "ownedCollections",
                "accountingLeg",
                "identity",
                "defaults",
                "states",
                "lifecycles",
                "markings",
                "propertyMarkings",
                "dependencies",
                "pathEquations",
                "protected",
                "origins",
                "immutableAfterCreate",
                "immutable",
                "laws",
                "actions",
                "security",
                "label",
                "localizedDescription",
                "needsReview",
                "propertyLabels",
                "valueLabels",
            ],
            &["title"],
        )?;
        if raw.has("fields") && raw.has("properties") {
            return Err(field_error(
                "declare either fields or properties, not both",
                call,
            ));
        }
        if !raw.has("fields") && !raw.has("properties") && !raw.has("extends") {
            return Err(field_error(
                "an object needs fields unless it extends another object",
                call,
            ));
        }
        if raw.has("states") && raw.has("lifecycles") {
            return Err(field_error(
                "declare either states or lifecycles, not both",
                call,
            ));
        }
        let mut members = Members::default();
        for (key, value) in raw.iter() {
            members.insert(key.to_owned(), value);
        }
        members.insert("name".to_owned(), *name);
        Ok(members)
    }

    pub(super) fn object_version(
        &self,
        checker: &mut Checker,
        members: &Members,
        call: P<Node>,
    ) -> Result<String, CompileError> {
        let object = self.call_id(checker, call).as_deref() == Some(OBJECT);
        let version = if let Some(version) = members.get("version") {
            self.string(checker, version)?
        } else if object {
            self.enclosing_pack_version(checker, call)?
        } else {
            return Err(field_error("a definition needs version", call));
        };
        if object && !super::def_pack::is_exact_version(&version) {
            return Err(field_error("an object needs an exact version", call));
        }
        Ok(version)
    }

    fn enclosing_pack_version(
        &self,
        checker: &mut Checker,
        call: P<Node>,
    ) -> Result<String, CompileError> {
        let file = get_source_file_of_node(call)
            .ok_or_else(|| field_error("missing object source", call))?;
        let mut cache = self.object_versions.borrow_mut();
        let packs = match cache.entry(file) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(self.module_pack_versions(checker, file)?)
            }
        };
        match packs.get(&call) {
            Some(versions) if versions.len() > 1 => Err(field_error(
                "declare the object's version when its local packs have different versions",
                call,
            )),
            versions => Ok(versions
                .and_then(BTreeSet::first)
                .cloned()
                .unwrap_or_else(|| "1.0.0".to_owned())),
        }
    }

    fn module_pack_versions(
        &self,
        checker: &mut Checker,
        file: P<SourceFile>,
    ) -> Result<HashMap<P<Node>, BTreeSet<String>>, CompileError> {
        let mut versions: HashMap<_, BTreeSet<_>> = HashMap::new();
        for stmt in file.as_node().statements() {
            if stmt.kind() != Kind::VariableStatement {
                continue;
            }
            let declarations = stmt
                .as_variable_statement()
                .declaration_list
                .as_variable_declaration_list()
                .declarations
                .nodes();
            for decl in declarations {
                let Some(init) = decl
                    .as_variable_declaration()
                    .initializer()
                    .map(Self::unwrap)
                else {
                    continue;
                };
                if init.kind() != Kind::CallExpression
                    || self.call_id(checker, init).as_deref() != Some(super::def_helpers::PACK)
                {
                    continue;
                }
                let spec = self.meta(
                    checker,
                    init,
                    &["id", "title", "version", "provides", "artifacts"],
                )?;
                let version = self.string(checker, Self::member(&spec, "version", init)?)?;
                for handle in self.list(checker, Self::member(&spec, "artifacts", init)?)? {
                    let member = self.deref(checker, handle)?;
                    if member.kind() == Kind::CallExpression
                        && self.call_id(checker, member).as_deref() == Some(OBJECT)
                    {
                        versions.entry(member).or_default().insert(version.clone());
                    }
                }
            }
        }
        Ok(versions)
    }

    pub(super) fn project_members(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        call: P<Node>,
    ) -> Result<Vec<ProjectedProperty>, CompileError> {
        if members.has("fields") && members.has("properties") {
            return Err(field_error(
                "declare either fields or properties, not both",
                call,
            ));
        }
        if let Some(fields) = members.get("fields") {
            return Ok(self
                .object_fields(checker, expansion, fields)?
                .projected
                .clone());
        }
        if let Some(props) = members.get("properties") {
            let schema = self.schemas.read(checker, props)?;
            return self.schemas.properties(&schema, expansion);
        }
        if members.has("extends") {
            return Ok(Vec::new());
        }
        Err(field_error("expected fields or properties", call))
    }

    fn object_lineage(
        &self,
        checker: &mut Checker,
        members: &Members,
        call: P<Node>,
    ) -> Result<Vec<(P<Node>, Members)>, CompileError> {
        let mut chain = Vec::new();
        let mut seen = HashSet::from([call]);
        let mut current = members.get("extends");
        for _ in 0..MAX_SCHEMA_DEPTH {
            let Some(ext) = current else {
                break;
            };
            let resolved = self.deref(checker, ext)?;
            if is_string_literal_like(resolved) {
                break;
            }
            let (parent_call, parent_members) =
                self.referenced(checker, ext, OBJECT_TYPES, "a parent object type")?;
            if !seen.insert(parent_call) {
                break;
            }
            current = parent_members.get("extends");
            chain.push((parent_call, parent_members));
        }
        chain.reverse();
        Ok(chain)
    }

    pub(super) fn effective_object_properties(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        call: P<Node>,
    ) -> Result<Vec<ProjectedProperty>, CompileError> {
        let ancestors = self.object_lineage(checker, members, call)?;
        let mut merged = Vec::new();
        let mut index = HashMap::new();
        for (node, node_members) in ancestors {
            let props = self.project_members(checker, expansion, &node_members, node)?;
            merge_projected_props(props, &mut merged, &mut index);
        }
        let local = self.project_members(checker, expansion, members, call)?;
        merge_projected_props(local, &mut merged, &mut index);
        Ok(merged)
    }

    fn effective_object_fields(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        call: P<Node>,
    ) -> Result<ObjectFields, CompileError> {
        let ancestors = self.object_lineage(checker, members, call)?;
        let mut merged = ObjectFields::default();
        let mut prop_index = HashMap::new();
        let mut link_index = HashMap::new();
        let mut found_any = false;
        for (_, node_members) in ancestors {
            found_any |= self.merge_member_fields(
                checker,
                expansion,
                &node_members,
                &mut merged,
                &mut prop_index,
                &mut link_index,
            )?;
        }
        found_any |= self.merge_member_fields(
            checker,
            expansion,
            members,
            &mut merged,
            &mut prop_index,
            &mut link_index,
        )?;
        if !found_any {
            return Err(field_error("a definition needs fields", call));
        }
        Ok(merged)
    }

    fn merge_member_fields(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        merged: &mut ObjectFields,
        prop_index: &mut HashMap<String, usize>,
        link_index: &mut HashMap<String, usize>,
    ) -> Result<bool, CompileError> {
        if let Some(fields_node) = members.get("fields") {
            let fields = self.object_fields(checker, expansion, fields_node)?;
            merge_projected_props(fields.projected.clone(), &mut merged.projected, prop_index);
            for (k, v) in &fields.defaults {
                merged.defaults.insert(k.clone(), v.clone());
            }
            for (k, marks) in &fields.marks {
                let combined: BTreeSet<String> = merged
                    .marks
                    .get(k)
                    .into_iter()
                    .flatten()
                    .chain(marks.iter())
                    .cloned()
                    .collect();
                merged
                    .marks
                    .insert(k.clone(), combined.into_iter().collect());
            }
            for link in &fields.links {
                if let Some(id) = link.get("id").and_then(serde_json::Value::as_str) {
                    if let Some(&pos) = link_index.get(id) {
                        if let Some(slot) = merged.links.get_mut(pos) {
                            *slot = link.clone();
                        }
                    } else {
                        let pos = merged.links.len();
                        link_index.insert(id.to_owned(), pos);
                        merged.links.push(link.clone());
                    }
                }
            }
            return Ok(true);
        }
        if let Some(props_node) = members.get("properties") {
            let schema = self.schemas.read(checker, props_node)?;
            let props = self.schemas.properties(&schema, expansion)?;
            merge_projected_props(props, &mut merged.projected, prop_index);
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn nested_members(
        &self,
        checker: &mut Checker,
        members: &Members,
        key: &str,
    ) -> Result<Members, CompileError> {
        members
            .get(key)
            .map(|node| self.record(checker, node))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    pub(super) fn compile_object(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        options: &EnvelopeOptions,
    ) -> Result<Vec<LoweredDef>, CompileError> {
        let members = self.object_members(checker, call)?;
        let actions = self.nested_members(checker, &members, "actions")?;
        let laws = self.nested_members(checker, &members, "laws")?;
        self.check_object_traits(checker, expansion, &members, &laws, &actions, call)?;
        let mut defs =
            vec![self.compile_entity_members(checker, expansion, call, options, None, &members)?];
        for (name, selection) in laws.iter() {
            if !super::canonical::is_snake_ident(name) {
                return Err(field_error("law names must be snake_case", selection));
            }
            let (node, source) = self.object_law_selection(checker, selection)?;
            let mut law = self.closed_record(
                checker,
                node,
                &["because", "when", "must", "never", "severity"],
                &["because"],
            )?;
            law.insert("on".to_owned(), call);
            let mut lowered = self.lower_named_law(
                checker,
                expansion,
                node,
                options,
                (name, source.as_deref().unwrap_or(&options.source_path)),
                &law,
            )?;
            lowered.at = Some(self.at(selection));
            defs.push(lowered);
        }
        for (name, node) in actions.iter() {
            defs.push(self.compile_object_action(checker, expansion, options, call, name, node)?);
        }
        if let Some(security) = members.get("security") {
            let mut spec =
                self.closed_record(checker, security, &["id", "title", "allow"], &["allow"])?;
            spec.insert("rules".to_owned(), Self::member(&spec, "allow", security)?);
            let owner = self.string(checker, Self::member(&members, "name", call)?)?;
            let id = self.owned_id(checker, &spec, &owner, "access", security)?;
            let title = spec
                .get("title")
                .map(|n| self.string(checker, n))
                .transpose()?
                .unwrap_or_else(|| format!("{owner} access"));
            let version = self.object_version(checker, &members, call)?;
            defs.push(self.lower_access(
                checker,
                expansion,
                security,
                options,
                &spec,
                (id, title, version, Some(&owner)),
            )?);
        }
        Ok(defs)
    }

    pub(super) fn owned_id(
        &self,
        checker: &mut Checker,
        spec: &Members,
        owner: &str,
        name: &str,
        node: P<Node>,
    ) -> Result<String, CompileError> {
        let id = spec
            .get("id")
            .map(|n| self.string(checker, n))
            .transpose()?
            .unwrap_or_else(|| {
                format!(
                    "{}.{}",
                    owner.to_ascii_lowercase(),
                    name.to_ascii_lowercase()
                )
            });
        if !is_dotted_lower_id(&id) {
            return Err(field_error(
                "an owned definition needs a dotted lower-case ID",
                node,
            ));
        }
        Ok(id)
    }

    pub(super) fn is_trait_handle(
        &self,
        checker: &mut Checker,
        node: P<Node>,
    ) -> Result<bool, CompileError> {
        let call = self.deref(checker, node)?;
        Ok(call.kind() == Kind::CallExpression
            && self.call_id(checker, call).as_deref() == Some(TRAIT))
    }

    pub(super) fn apply_object_states(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        obj_type: &mut serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), CompileError> {
        let Some(states) = members.get("states") else {
            return Ok(());
        };
        let states = if self.deref(checker, states)?.kind() == Kind::ArrayLiteralExpression {
            self.list(checker, states)?
        } else {
            vec![states]
        };
        let lifecycles = states
            .into_iter()
            .map(|state| self.compile_lifecycle(checker, expansion, state))
            .collect::<Result<Vec<_>, _>>()?;
        if !lifecycles.is_empty() {
            obj_type.insert(
                "lifecycles".to_owned(),
                serde_json::Value::Array(lifecycles),
            );
        }
        Ok(())
    }

    fn trait_spec(
        &self,
        checker: &mut Checker,
        handle: P<Node>,
    ) -> Result<TraitContract, CompileError> {
        let call = self.deref(checker, handle)?;
        if call.kind() != Kind::CallExpression
            || self.call_id(checker, call).as_deref() != Some(TRAIT)
        {
            return Err(field_error(
                "implements requires a compile-time trait handle",
                handle,
            ));
        }
        let [name, spec] = call.as_call_expression().arguments().nodes() else {
            return Err(field_error("a trait needs its name and contract", call));
        };
        let name = self.string(checker, *name)?;
        if !super::canonical::is_object_type_name(&name) {
            return Err(field_error("a trait needs a qualified name", call));
        }
        let contract = self.closed_record(
            checker,
            *spec,
            &["version", "fields", "laws", "actions"],
            &["version", "fields"],
        )?;
        let version = self.string(checker, Self::member(&contract, "version", call)?)?;
        if !super::def_pack::is_exact_version(&version) {
            return Err(field_error("a trait needs an exact version", *spec));
        }
        Ok(TraitContract {
            name,
            version,
            members: contract,
        })
    }

    pub(super) fn validate_trait(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
    ) -> Result<(), CompileError> {
        let contract = self.trait_spec(checker, call)?.members;
        self.object_fields(checker, expansion, Self::member(&contract, "fields", call)?)?;
        Ok(())
    }

    fn check_object_traits(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        laws: &Members,
        actions: &Members,
        call: P<Node>,
    ) -> Result<(), CompileError> {
        let mut trait_handles = Vec::new();
        if let Some(traits) = members.get("traits") {
            trait_handles.extend(self.list(checker, traits)?);
        }
        if let Some(impls) = members.get("implements") {
            for handle in self.list(checker, impls)? {
                if self.is_trait_handle(checker, handle)? {
                    trait_handles.push(handle);
                }
            }
        }
        if trait_handles.is_empty() {
            return Ok(());
        }
        let actual = self.effective_object_fields(checker, expansion, members, call)?;
        let actual_types: std::collections::BTreeMap<_, _> = actual
            .projected
            .iter()
            .map(|p| (p.id.as_str(), &p.projection))
            .collect();
        let actual_links: std::collections::BTreeMap<_, _> = actual
            .links
            .iter()
            .filter_map(|l| Some((l.get("id")?.as_str()?, l)))
            .collect();
        for handle in trait_handles {
            let contract = self.trait_spec(checker, handle)?.members;
            let required = self.object_fields(
                checker,
                expansion,
                Self::member(&contract, "fields", handle)?,
            )?;
            for field in &required.projected {
                if !actual_types.get(field.id.as_str()).is_some_and(|ty| {
                    ty.prop_type == field.projection.prop_type
                        && ty.nullable == field.projection.nullable
                }) {
                    return Err(CompileError::new(
                        "NORN-FLOW-VALUE",
                        format!("incompatible or missing trait field {}", field.id),
                        handle,
                    ));
                }
            }
            for (id, marks) in &required.marks {
                if !actual.marks.get(id).is_some_and(|present| {
                    marks.iter().all(|mark| present.binary_search(mark).is_ok())
                }) {
                    return Err(field_error("missing required trait field marking", handle));
                }
            }
            if !required
                .defaults
                .iter()
                .all(|(id, val)| actual.defaults.get(id) == Some(val))
            {
                return Err(field_error("missing required trait field default", handle));
            }
            if !required.links.iter().all(|l| {
                l.get("id")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|id| actual_links.get(id))
                    .copied()
                    == Some(l)
            }) {
                return Err(field_error("missing trait relationship", handle));
            }
            for (name, _) in self.nested_members(checker, &contract, "laws")?.iter() {
                if !laws.has(name) {
                    return Err(field_error("missing explicitly declared trait law", handle));
                }
            }
            if let Some(declared) = contract.get("actions") {
                for name in self.strings(checker, declared)? {
                    if !actions.has(&name) {
                        return Err(field_error(
                            "missing explicitly declared trait action",
                            handle,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn object_law_selection(
        &self,
        checker: &mut Checker,
        selection: P<Node>,
    ) -> Result<(P<Node>, Option<String>), CompileError> {
        let value = self.deref(checker, selection)?;
        if let Some((owner, name)) = selected_member(value, "laws") {
            let contract = self.trait_spec(checker, owner)?;
            let laws = self.nested_members(checker, &contract.members, "laws")?;
            let pin = format!("{}@{}/laws/{name}", contract.name, contract.version);
            return Ok((Self::member(&laws, &name, selection)?, Some(pin)));
        }
        Ok((value, None))
    }

    pub(super) fn owned_action(
        &self,
        checker: &mut Checker,
        node: P<Node>,
    ) -> Result<Option<ActionSelection>, CompileError> {
        let value = self.deref(checker, node)?;
        let Some((owner, name)) = selected_member(value, "actions") else {
            return Ok(None);
        };
        let call = self.deref(checker, owner)?;
        if call.kind() != Kind::CallExpression
            || self.call_id(checker, call).as_deref() != Some(OBJECT)
        {
            return Err(field_error(
                "action member requires an object handle",
                owner,
            ));
        }
        let members = self.object_members(checker, call)?;
        let actions = self.nested_members(checker, &members, "actions")?;
        let action = Self::member(&actions, &name, node)?;
        Ok(Some((call, name, action)))
    }
}

fn selected_member(node: P<Node>, group: &str) -> Option<(P<Node>, String)> {
    if node.kind() != Kind::PropertyAccessExpression {
        return None;
    }
    let member = node.as_property_access_expression();
    let access = member.expression();
    if access.kind() != Kind::PropertyAccessExpression {
        return None;
    }
    let slot = access.as_property_access_expression();
    (slot.name().text() == group).then(|| (slot.expression(), member.name().text().to_owned()))
}

pub(super) fn merge_field_extras(
    fields: &super::def_fields::ObjectFields,
    defaults: &mut std::collections::BTreeMap<String, serde_json::Value>,
    prop_markings: &mut std::collections::BTreeMap<String, Vec<String>>,
    call: P<Node>,
) -> Result<(), CompileError> {
    for (key, value) in &fields.defaults {
        if defaults.insert(key.clone(), value.clone()).is_some() {
            return Err(field_error("duplicate default for field", call));
        }
    }
    for (key, marks) in &fields.marks {
        let merged: BTreeSet<String> = prop_markings
            .get(key)
            .into_iter()
            .flatten()
            .chain(marks.iter())
            .cloned()
            .collect();
        prop_markings.insert(key.clone(), merged.into_iter().collect());
    }
    Ok(())
}

pub(super) fn merge_field_links(
    fields: &super::def_fields::ObjectFields,
    obj_type: &mut serde_json::Map<String, serde_json::Value>,
    call: P<Node>,
) -> Result<(), CompileError> {
    if fields.links.is_empty() {
        return Ok(());
    }
    let mut merged = match obj_type.remove("links") {
        Some(serde_json::Value::Array(existing)) => existing,
        _ => Vec::new(),
    };
    let mut seen: BTreeSet<String> = merged
        .iter()
        .filter_map(|link| {
            link.get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    for link in &fields.links {
        if let Some(id) = link.get("id").and_then(serde_json::Value::as_str)
            && !seen.insert(id.to_owned())
        {
            return Err(field_error(
                "duplicate link id declared in both fields and links",
                call,
            ));
        }
        merged.push(link.clone());
    }
    obj_type.insert("links".to_owned(), serde_json::Value::Array(merged));
    Ok(())
}

fn merge_projected_props(
    incoming: Vec<ProjectedProperty>,
    merged: &mut Vec<ProjectedProperty>,
    index: &mut HashMap<String, usize>,
) {
    for prop in incoming {
        if let Some(&pos) = index.get(&prop.id) {
            if let Some(slot) = merged.get_mut(pos) {
                *slot = prop;
            }
        } else {
            let pos = merged.len();
            index.insert(prop.id.clone(), pos);
            merged.push(prop);
        }
    }
}
