//! Object-owned definitions use the same lowering and exact version as explicit definitions.
use std::collections::{BTreeSet, HashMap};
use tsrs_ast::{Kind, Node, SourceFile, get_source_file_of_node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::canonical::is_dotted_lower_id;
use super::def_fields::field_error;
use super::def_helpers::{DefinitionCompiler, LoweredDef, Members, OBJECT};
use super::schema::ProjectedProperty;
use super::types::{CompileError, EnvelopeOptions};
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
                "fields",
                "implements",
                "states",
                "laws",
                "actions",
                "security",
                "label",
                "localizedDescription",
                "needsReview",
            ],
            &["title", "fields"],
        )?;
        let mut members = Members::default();
        for (key, value) in raw.iter() {
            members.insert(
                if key == "implements" { "traits" } else { key }.to_owned(),
                value,
            );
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
        if let Some(fields) = members.get("fields") {
            return Ok(self
                .object_fields(checker, expansion, fields)?
                .projected
                .clone());
        }
        let props = Self::member(members, "properties", call)?;
        let schema = self.schemas.read(checker, props)?;
        self.schemas.properties(&schema, expansion)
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
        let Some(traits) = members.get("traits") else {
            return Ok(());
        };
        let actual =
            self.object_fields(checker, expansion, Self::member(members, "fields", call)?)?;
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
        for handle in self.list(checker, traits)? {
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
