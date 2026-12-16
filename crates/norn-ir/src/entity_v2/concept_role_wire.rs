#![doc = " The wire encoding of [`Role`] (`super::concept_role::ConceptRole`)."]
#![doc = ""]
#![doc = " `concept_role.rs` is kept free of derive-macro crate dependencies so"]
#![doc = " standalone verification tools can compile it directly. Its encoding is"]
#![doc = " therefore derived here, on a private mirror with the same name and variants,"]
#![doc = " and the role delegates to it. The exhaustive conversions below keep the two"]
#![doc = " in step: a variant added to one without the other does not compile."]

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::concept_role::ConceptRole as Role;

#[doc = " Semantic role of an ordinary concept, independent of lifecycle presence."]
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ConceptRole {
    #[doc = " A persistent thing."]
    Thing,
    #[doc = " A concept that occurs, runs or terminates in time."]
    Happening,
}

impl From<Role> for ConceptRole {
    fn from(role: Role) -> Self {
        match role {
            Role::Thing => Self::Thing,
            Role::Happening => Self::Happening,
        }
    }
}

impl From<ConceptRole> for Role {
    fn from(role: ConceptRole) -> Self {
        match role {
            ConceptRole::Thing => Self::Thing,
            ConceptRole::Happening => Self::Happening,
        }
    }
}

impl Serialize for Role {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ConceptRole::from(*self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Role {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ConceptRole::deserialize(deserializer).map(Self::from)
    }
}

impl JsonSchema for Role {
    fn inline_schema() -> bool {
        ConceptRole::inline_schema()
    }

    fn schema_name() -> Cow<'static, str> {
        ConceptRole::schema_name()
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_ir::entity_v2::concept_role::ConceptRole")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        ConceptRole::json_schema(generator)
    }
}
