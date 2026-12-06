use std::collections::BTreeSet;

use serde_json::{Map, Value};
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_helpers::{APPROVAL, DefinitionCompiler, LoweredDef, PACK, is_definition_call};
use super::types::{CompileError, EnvelopeMeta, EnvelopeOptions, build_envelope_checked};
use super::value_schema::ExpansionBudget;

const PACK_MEMBER_CODE: &str = "NORN-PACK-MEMBER";
const PACK_DUPLICATE_CODE: &str = "NORN-PACK-DUPLICATE";
const PACK_VERSION_CODE: &str = "NORN-PACK-VERSION";
const PACK_CYCLE_CODE: &str = "NORN-PACK-CYCLE";

const PACK_ARTIFACT_KINDS: &[&str] = &[
    "entity",
    "relation",
    "action",
    "rule",
    "connector",
    "widget",
    "customization",
    "setting",
    "business_pack",
    "policy",
    "source_schema",
    "mapping",
    "law",
    "defined_concept",
    "labels",
    "model",
    "derived",
];

const PIN_MEMBERS: &[&str] = &["artifactId", "version", "kind"];

struct PackMember {
    artifact_id: String,
    version: String,
    kind: String,
    node: P<Node>,
}

impl PackMember {
    fn to_json(&self) -> Value {
        let mut pin = Map::new();
        pin.insert(
            "artifactId".to_owned(),
            Value::String(self.artifact_id.clone()),
        );
        pin.insert("kind".to_owned(), Value::String(self.kind.clone()));
        pin.insert("version".to_owned(), Value::String(self.version.clone()));
        Value::Object(pin)
    }
}

pub(super) fn is_exact_version(version: &str) -> bool {
    let (rest, build) = match version.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (version, None),
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let mut parts = core.split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [major, minor, patch].into_iter().all(is_numeric_identifier)
        && pre.is_none_or(|pre| {
            pre.split('.').all(|id| {
                is_dot_identifier(id)
                    && (!id.bytes().all(|b| b.is_ascii_digit()) || is_numeric_identifier(id))
            })
        })
        && build.is_none_or(|build| build.split('.').all(is_dot_identifier))
}

fn is_numeric_identifier(part: &str) -> bool {
    !part.is_empty()
        && part.bytes().all(|b| b.is_ascii_digit())
        && (part == "0" || !part.starts_with('0'))
}

fn is_dot_identifier(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl DefinitionCompiler<'_> {
    pub(crate) fn compile_pack(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        options: &EnvelopeOptions,
    ) -> Result<LoweredDef, CompileError> {
        let m = self.meta(
            checker,
            call,
            &["id", "title", "version", "provides", "artifacts"],
        )?;
        let id_node = Self::member(&m, "id", call)?;
        let id = self.string(checker, id_node)?;
        if id.trim().is_empty() {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "a pack needs a non-blank id",
                id_node,
            ));
        }
        let title = self.string(checker, Self::member(&m, "title", call)?)?;
        let version_node = Self::member(&m, "version", call)?;
        let version = self.string(checker, version_node)?;
        if !is_exact_version(&version) {
            return Err(CompileError::new(
                PACK_VERSION_CODE,
                format!("pack version {version:?} is not an exact MAJOR.MINOR.PATCH version"),
                version_node,
            ));
        }
        let provides = match m.get("provides") {
            Some(node) => self.strings(checker, node)?,
            None => Vec::new(),
        };
        let artifacts_node = Self::member(&m, "artifacts", call)?;
        let mut members = Vec::new();
        for node in self.list(checker, artifacts_node)? {
            members.extend(self.pack_member(checker, expansion, node, options)?);
        }
        if members.is_empty() {
            return Err(CompileError::new(
                PACK_MEMBER_CODE,
                "a pack pins at least one artifact",
                artifacts_node,
            ));
        }
        let mut seen = BTreeSet::new();
        for member in &members {
            if member.artifact_id == id {
                return Err(CompileError::new(
                    PACK_CYCLE_CODE,
                    format!("pack {id} cannot contain itself: it would have no installation order"),
                    member.node,
                ));
            }
            if !seen.insert(member.artifact_id.as_str()) {
                return Err(CompileError::new(
                    PACK_DUPLICATE_CODE,
                    format!(
                        "artifact {} is pinned more than once; a pack pins exactly one version of each artifact",
                        member.artifact_id
                    ),
                    member.node,
                ));
            }
        }
        let mut payload = Map::new();
        payload.insert("packId".to_owned(), Value::String(id.clone()));
        payload.insert("packVersion".to_owned(), Value::String(version.clone()));
        payload.insert(
            "packKind".to_owned(),
            Value::String("composition".to_owned()),
        );
        if !provides.is_empty() {
            payload.insert(
                "provides".to_owned(),
                Value::Array(provides.into_iter().map(Value::String).collect()),
            );
        }
        payload.insert(
            "artifacts".to_owned(),
            Value::Array(members.iter().map(PackMember::to_json).collect()),
        );
        let namespace = id.split('.').next().unwrap_or("").to_owned();
        let artifact = build_envelope_checked(
            EnvelopeMeta {
                kind: "business_pack".to_owned(),
                artifact_id: id,
                namespace,
                name: title,
                version,
                dependencies: Vec::new(),
            },
            Value::Object(payload),
            options,
            call,
        )?;
        Self::assert_expansion(expansion, &artifact, call)?;
        Ok(LoweredDef {
            artifact,
            labels: None,
            at: Some(self.at(call)),
        })
    }

    fn pack_member(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        node: P<Node>,
        options: &EnvelopeOptions,
    ) -> Result<Vec<PackMember>, CompileError> {
        if let Some((owner, name, action)) = self.owned_action(checker, node)? {
            let lowered =
                self.compile_object_action(checker, expansion, options, owner, &name, action)?;
            return std::iter::once(lowered.artifact)
                .chain(lowered.labels)
                .map(|artifact| Self::artifact_pin(&artifact, node))
                .collect();
        }
        let target = self.deref(checker, node)?;
        if target.kind() == Kind::ObjectLiteralExpression {
            return self.pack_pin(checker, node).map(|pin| vec![pin]);
        }
        if target.kind() == Kind::CallExpression {
            return self.pack_handle(checker, expansion, target, node, options);
        }
        Err(CompileError::new(
            PACK_MEMBER_CODE,
            "a pack member is a definition handle or an exact { artifactId, version, kind } pin",
            node,
        ))
    }

    fn pack_pin(&self, checker: &mut Checker, node: P<Node>) -> Result<PackMember, CompileError> {
        let pin = self.record(checker, node)?;
        for (key, value) in pin.iter() {
            if !PIN_MEMBERS.contains(&key) {
                return Err(CompileError::new(
                    PACK_MEMBER_CODE,
                    format!(
                        "unknown pack pin member {key}; a pin is {{ artifactId, version, kind }}"
                    ),
                    value.parent().unwrap_or(value),
                ));
            }
        }
        let mut read = |key: &str| -> Result<(String, P<Node>), CompileError> {
            let Some(value) = pin.get(key) else {
                return Err(CompileError::new(
                    PACK_MEMBER_CODE,
                    format!("a pack pin needs {key}"),
                    node,
                ));
            };
            Ok((self.string(checker, value)?, value))
        };
        let (artifact_id, id_node) = read("artifactId")?;
        let (version, version_node) = read("version")?;
        let (kind, kind_node) = read("kind")?;
        if artifact_id.trim().is_empty() {
            return Err(CompileError::new(
                PACK_MEMBER_CODE,
                "a pack pin needs a non-blank artifactId",
                id_node,
            ));
        }
        if !is_exact_version(&version) {
            return Err(CompileError::new(
                PACK_VERSION_CODE,
                format!(
                    "pin {artifact_id} names version {version:?}; a pack pins one exact MAJOR.MINOR.PATCH version"
                ),
                version_node,
            ));
        }
        if !PACK_ARTIFACT_KINDS.contains(&kind.as_str()) {
            return Err(CompileError::new(
                PACK_MEMBER_CODE,
                format!(
                    "pin {artifact_id} names kind {kind:?}; a pack pins one of {}",
                    PACK_ARTIFACT_KINDS.join(", ")
                ),
                kind_node,
            ));
        }
        Ok(PackMember {
            artifact_id,
            version,
            kind,
            node,
        })
    }

    fn pack_handle(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        node: P<Node>,
        options: &EnvelopeOptions,
    ) -> Result<Vec<PackMember>, CompileError> {
        let not_a_definition = || {
            CompileError::new(
                PACK_MEMBER_CODE,
                "a pack member is a definition handle or an exact { artifactId, version, kind } pin",
                node,
            )
        };
        let Some(id) = self.call_id(checker, call) else {
            return Err(not_a_definition());
        };
        if id == PACK {
            let Some(&meta) = call.as_call_expression().arguments().nodes().first() else {
                return Err(not_a_definition());
            };
            let nested = self.record(checker, meta)?;
            let artifact_id = self.string(checker, Self::member(&nested, "id", call)?)?;
            let version = self.string(checker, Self::member(&nested, "version", call)?)?;
            require_exact_handle_version(&version, node)?;
            return Ok(vec![PackMember {
                artifact_id,
                version,
                kind: "business_pack".to_owned(),
                node,
            }]);
        }
        if !(is_definition_call(&id)
            || (id == APPROVAL && self.is_approval_object_type_call(checker, call)))
        {
            return Err(not_a_definition());
        }
        let source_map = self.source_map.len();
        let warnings = self.warnings.len();
        let deferred = self.deferred_errors.len();
        let lowered = self.expand_definition(checker, expansion, &id, call, options);
        self.source_map.truncate(source_map);
        self.warnings.truncate(warnings);
        if let Some(error) = self.deferred_errors.drain(deferred..).next() {
            return Err(error);
        }
        lowered?
            .into_iter()
            .map(|(artifact, _)| Self::artifact_pin(&artifact, node))
            .collect()
    }

    fn artifact_pin(artifact: &Value, node: P<Node>) -> Result<PackMember, CompileError> {
        let field = |key: &str| {
            artifact
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    CompileError::new(PACK_MEMBER_CODE, "invalid definition envelope", node)
                })
        };
        let artifact_id = field("artifactId")?;
        let version = field("version")?;
        require_exact_handle_version(&version, node)?;
        let kind = field("kind")?;
        if !PACK_ARTIFACT_KINDS.contains(&kind.as_str()) {
            return Err(CompileError::new(
                PACK_MEMBER_CODE,
                format!("{artifact_id} lowers to a {kind} artifact, which a pack cannot pin"),
                node,
            ));
        }
        Ok(PackMember {
            artifact_id,
            version,
            kind,
            node,
        })
    }
}

fn require_exact_handle_version(version: &str, node: P<Node>) -> Result<(), CompileError> {
    if is_exact_version(version) {
        Ok(())
    } else {
        Err(CompileError::new(
            PACK_VERSION_CODE,
            format!("a pack member requires an exact version, got {version:?}"),
            node,
        ))
    }
}
