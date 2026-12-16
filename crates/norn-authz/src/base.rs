#![doc = " The Norn base schema and loading of the projected schema."]
#![doc = ""]
#![doc = " The authorization schema is two Cedar schema fragments composed by"]
#![doc = " `cedar-policy`:"]
#![doc = ""]
#![doc = " - the **base fragment** ([`NORN_BASE_SCHEMA`]), owned here: the structural"]
#![doc = "   `Norn::Scope` record and `Norn::Role`;"]
#![doc = " - the **projected fragment**, emitted by `norn-projections` from"]
#![doc = "   `EntityIR` v2 + `ActionIR`: one entity type per object"]
#![doc = "   type and one `Norn::Action` per action."]
#![doc = ""]
#![doc = " The projection contract this crate relies on, and the validator enforces"]
#![doc = " for every compiled policy:"]
#![doc = ""]
#![doc = " - the principal type `Norn::Actor` is declared by the projection (so it"]
#![doc = "   can carry an optional `represents` identity record and inferred trusted"]
#![doc = "   scalar or set attributes), is a member of `Norn::Role`"]
#![doc = "   (`entity Actor in [Role]`), and carries `scope: Norn::Scope`;"]
#![doc = " - an object type `a.b.C` is the Cedar entity type `a::b::C`, and every"]
#![doc = "   resource type carries `scope: Norn::Scope`;"]
#![doc = " - an action with id `x` is `Norn::Action::\"x\"`, applies to principal"]
#![doc = "   `Norn::Actor`, and its context carries `scope: Norn::Scope`;"]
#![doc = " - projected ontology link roles are optional `{ type, key }` record"]
#![doc = "   attributes (sets for many links); host `acted_by` retains actor references."]
#![doc = "   The generic schema-only compiler also supports legacy entity link roles."]
#![doc = ""]
#![doc = " A projected fragment that breaks the contract is not rejected on load; a"]
#![doc = " policy that relies on the missing piece fails admission instead"]
#![doc = " ([`crate::AuthzCode::PolicyInvalid`], or"]
#![doc = " [`crate::AuthzCode::SchemaScopeType`] when a `scope` is mistyped)."]

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use cedar_policy::{EntityTypeName, Schema, SchemaFragment, Validator};

use crate::diag::{AuthzCode, AuthzError};
use crate::narrow::SchemaNarrower;

#[doc = " The Norn-owned base Cedar schema fragment (Cedar schema syntax)."]
#[doc = ""]
#[doc = " `Norn::ScopeWitness` exists only so admission can prove, by strict type"]
#[doc = " checking, that every `scope` the scope conjunct compares is a"]
#[doc = " `Norn::Scope` ([`crate::AuthzCode::SchemaScopeType`]); it is never a"]
#[doc = " principal, resource, or stored entity."]
#[doc = ""]
#[doc = " `Norn::Scope` is the kernel's five-dimension scope key: `org` is required,"]
#[doc = " the rest are optional. Records compare by exact equality, so an absent"]
#[doc = " dimension matches only an absent dimension; it is never a wildcard."]
pub const NORN_BASE_SCHEMA: &str = "namespace Norn {
  type Scope = {
    org: String,
    tenant?: String,
    workspace?: String,
    environment?: String,
    businessUnit?: String
  };
  entity Role;
  entity ScopeWitness = {
    scope: Scope
  };
}
";

#[doc = " Runtime-only Cedar schema retained after T2 policy admission completes."]
#[doc = " Drops admission-only `fragments`, `narrower`, and `validator` to cut"]
#[doc = " resident Cedar RAM 3-4x."]
#[derive(Debug)]
pub(crate) struct RuntimeAuthzSchema {
    schema: Schema,
    entity_types: HashMap<String, EntityTypeName>,
}

impl RuntimeAuthzSchema {
    pub(crate) fn cedar(&self) -> &Schema {
        &self.schema
    }

    pub(crate) fn lookup_entity_type(&self, object_type: &str) -> Option<&EntityTypeName> {
        self.entity_types.get(object_type)
    }
}

#[derive(Debug)]
struct AuthzSchemaInner {
    runtime: Arc<RuntimeAuthzSchema>,
    fragments: Vec<SchemaFragment>,
    narrower: OnceLock<Option<SchemaNarrower>>,
    validator: OnceLock<Validator>,
}

#[doc = " A composed, validated authorization schema: the Norn base fragment plus"]
#[doc = " one projected fragment."]
#[derive(Debug, Clone)]
pub struct AuthzSchema {
    inner: Arc<AuthzSchemaInner>,
}

impl AuthzSchema {
    #[doc = " Load a projected fragment in the Cedar JSON schema format (the"]
    #[doc = " `norn-projections` output form) and compose it with the base fragment."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`AuthzCode::SchemaParse`] when the fragment does not parse;"]
    #[doc = " [`AuthzCode::SchemaInvalid`] when the fragments do not compose (an"]
    #[doc = " undeclared or duplicate type or action)."]
    pub fn from_projected_json(projected: &str) -> Result<Self, AuthzError> {
        let fragment = SchemaFragment::from_json_str(projected).map_err(|error| {
            AuthzError::one(
                AuthzCode::SchemaParse,
                format!("projected schema (JSON): {error}"),
            )
        })?;
        Self::compose(fragment)
    }

    #[doc = " Load a projected fragment in the Cedar schema syntax and compose it"]
    #[doc = " with the base fragment. Any schema warning rejects the fragment."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " As [`Self::from_projected_json`]; a schema warning is"]
    #[doc = " [`AuthzCode::SchemaInvalid`]."]
    pub fn from_projected_cedarschema(projected: &str) -> Result<Self, AuthzError> {
        let fragment = parse_cedarschema("projected schema", projected)?;
        Self::compose(fragment)
    }

    #[doc = " Validate projected Cedar schema syntax against the Norn base schema"]
    #[doc = " and serialize the fragment in Cedar's JSON schema format."]
    #[doc = ""]
    #[doc = " This preserves the same fragment that is composed for policy"]
    #[doc = " admission; callers do not need to implement a second Cedar syntax"]
    #[doc = " translator."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`AuthzCode::SchemaParse`] for invalid syntax; [`AuthzCode::SchemaInvalid`]"]
    #[doc = " for warnings, composition failures, or serialization errors."]
    pub fn projected_json(projected: &str) -> Result<String, AuthzError> {
        let fragment = parse_cedarschema("projected schema", projected)?;
        Self::compose(fragment.clone())?;
        fragment.to_json_string().map_err(|error| {
            AuthzError::one(
                AuthzCode::SchemaInvalid,
                format!("projected schema JSON serialization: {error}"),
            )
        })
    }

    #[doc = " Like [`Self::from_projected_cedarschema`] for several projected"]
    #[doc = " fragments (Cedar schema syntax) composed together, for example the"]
    #[doc = " entity projection and a host's system actions. Fragments may share"]
    #[doc = " namespaces; a type or action declared twice is refused."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " As [`Self::from_projected_cedarschema`]."]
    pub fn from_projected_cedarschema_fragments(projected: &[&str]) -> Result<Self, AuthzError> {
        let mut fragments = Vec::with_capacity(projected.len());
        for (index, text) in projected.iter().enumerate() {
            fragments.push(parse_cedarschema(
                &format!("projected schema fragment {index}"),
                text,
            )?);
        }
        Self::compose_all(fragments)
    }

    fn compose(projected: SchemaFragment) -> Result<Self, AuthzError> {
        Self::compose_all(vec![projected])
    }

    fn compose_all(projected: Vec<SchemaFragment>) -> Result<Self, AuthzError> {
        let base = base_schema_fragment()?.clone();
        let mut fragments = Vec::with_capacity(projected.len().saturating_add(1));
        fragments.push(base);
        fragments.extend(projected);
        let schema = Schema::from_schema_fragments(fragments.iter().cloned()).map_err(|error| {
            AuthzError::one(AuthzCode::SchemaInvalid, format!("schema: {error}"))
        })?;
        let mut entity_types = HashMap::new();
        for type_name in schema.principals().chain(schema.resources()) {
            let norn_name = type_name.to_string().replace("::", ".");
            entity_types
                .entry(norn_name)
                .or_insert_with(|| type_name.clone());
        }
        Ok(Self {
            inner: Arc::new(AuthzSchemaInner {
                runtime: Arc::new(RuntimeAuthzSchema {
                    schema,
                    entity_types,
                }),
                fragments,
                narrower: OnceLock::new(),
                validator: OnceLock::new(),
            }),
        })
    }

    pub(crate) fn runtime(&self) -> Arc<RuntimeAuthzSchema> {
        Arc::clone(&self.inner.runtime)
    }

    pub(crate) fn narrower(&self) -> Option<&SchemaNarrower> {
        self.inner
            .narrower
            .get_or_init(|| SchemaNarrower::from_fragments(&self.inner.fragments))
            .as_ref()
    }

    pub(crate) fn validator(&self) -> &Validator {
        self.inner
            .validator
            .get_or_init(|| Validator::new(self.inner.runtime.schema.clone()))
    }
}

fn base_schema_fragment() -> Result<&'static SchemaFragment, AuthzError> {
    static PARSED: OnceLock<Result<SchemaFragment, AuthzError>> = OnceLock::new();
    PARSED
        .get_or_init(|| parse_cedarschema("Norn base schema", NORN_BASE_SCHEMA))
        .as_ref()
        .map_err(Clone::clone)
}

fn parse_cedarschema(what: &str, src: &str) -> Result<SchemaFragment, AuthzError> {
    let (fragment, warnings) = SchemaFragment::from_cedarschema_str(src)
        .map_err(|error| AuthzError::one(AuthzCode::SchemaParse, format!("{what}: {error}")))?;
    let warnings: Vec<String> = warnings.map(|warning| warning.to_string()).collect();
    if warnings.is_empty() {
        Ok(fragment)
    } else {
        Err(AuthzError::one(
            AuthzCode::SchemaInvalid,
            format!("{what}: warnings: {}", warnings.join("; ")),
        ))
    }
}
