use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use cedar_policy::{EntityTypeName, Schema, SchemaFragment, Validator};

use crate::diag::{AuthzCode, AuthzError};
use crate::narrow::SchemaNarrower;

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

#[derive(Debug, Clone)]
pub struct AuthzSchema {
    inner: Arc<AuthzSchemaInner>,
}

impl AuthzSchema {
    pub fn from_projected_json(projected: &str) -> Result<Self, AuthzError> {
        let fragment = SchemaFragment::from_json_str(projected).map_err(|error| {
            AuthzError::one(
                AuthzCode::SchemaParse,
                format!("projected schema (JSON): {error}"),
            )
        })?;
        Self::compose(fragment)
    }

    pub fn from_projected_cedarschema(projected: &str) -> Result<Self, AuthzError> {
        let fragment = parse_cedarschema("projected schema", projected)?;
        Self::compose(fragment)
    }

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
