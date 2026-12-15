//! Shared `EntityIR` v2 property-type resolution, decimal ordering, and catalog checks.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use norn_ir::{
    DECIMAL_LITERAL_PATTERN, DiagnosticRemediation, DiagnosticSeverity, MarkingId,
    PROPERTY_TYPE_NAME_PATTERN, PropertyAdditivity, PropertyConstraints, PropertyId, PropertyType,
    PropertyTypeDef, PropertyTypeName,
};

use crate::{Diagnostic, DiagnosticCode, Span};

mod index;
pub(crate) use index::TypeIndex;
use index::{resolve_with, structured_metadata_with};

pub mod codes {
    pub const INVALID_NAME: &str = "property_type.validation.invalid_name";
    pub const DUPLICATE_NAME: &str = "property_type.validation.duplicate_name";
    pub const INVALID_SCALE: &str = "property_type.validation.invalid_scale";
    pub const INVALID_UNIT: &str = "property_type.validation.invalid_unit";
    pub const EMPTY_ENUM: &str = "property_type.validation.empty_enum";
    pub const INVALID_ENUM_VALUE: &str = "property_type.validation.invalid_enum_value";
    pub const DUPLICATE_ENUM_VALUE: &str = "property_type.validation.duplicate_enum_value";
    pub const UNKNOWN_REF: &str = "property_type.validation.unknown_ref";
    pub const REF_CYCLE: &str = "property_type.validation.ref_cycle";
    pub const CONSTRAINT_NOT_APPLICABLE: &str =
        "property_type.validation.constraint_not_applicable";
    pub const INVALID_BOUND: &str = "property_type.validation.invalid_bound";
    pub const INVALID_RANGE: &str = "property_type.validation.invalid_range";
    pub const INVALID_PATTERN: &str = "property_type.validation.invalid_pattern";
    pub const INVALID_RATE_UNIT: &str = "property_type.validation.invalid_rate_unit";
    pub const ADDITIVITY_NOT_APPLICABLE: &str =
        "property_type.validation.additivity_not_applicable";
    pub const ADDITIVITY_CONFLICT: &str = "property_type.validation.additivity_conflict";
    pub const UNIT_BINDING_REQUIRED: &str = "property_type.validation.unit_binding_required";
    pub const UNIT_SOURCE_NOT_APPLICABLE: &str =
        "property_type.validation.unit_source_not_applicable";
    pub const UNIT_SOURCE_INVALID: &str = "property_type.validation.unit_source_invalid";
    pub const UNIT_SOURCE_CONFLICT: &str = "property_type.validation.unit_source_conflict";
}

pub const MAX_DECIMAL_SCALE: u8 = norn_core::MAX_SCALE;
pub const PATTERN_SIZE_LIMIT: usize = 1 << 20;

static NAME_GRAMMAR: LazyLock<Option<regex_lite::Regex>> =
    LazyLock::new(|| regex_lite::Regex::new(PROPERTY_TYPE_NAME_PATTERN).ok());
static DECIMAL_GRAMMAR: LazyLock<Option<regex_lite::Regex>> =
    LazyLock::new(|| regex_lite::Regex::new(DECIMAL_LITERAL_PATTERN).ok());

#[must_use]
pub fn check_property_type_defs(
    defs: &[PropertyTypeDef],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut local: BTreeMap<&PropertyTypeName, usize> = BTreeMap::new();
    for (index, def) in defs.iter().enumerate() {
        let at = |segments: &[&str]| span(index, segments);
        if !matches_grammar(&NAME_GRAMMAR, def.name.as_str()) {
            diagnostics.push(error(
                codes::INVALID_NAME,
                format!("invalid property type name {:?}", def.name.as_str()),
                at(&["name"]),
            ));
        }
        if registry.contains(&def.name) || local.contains_key(&def.name) {
            diagnostics.push(error(
                codes::DUPLICATE_NAME,
                format!(
                    "duplicate or shadowed property type {:?}",
                    def.name.as_str()
                ),
                at(&["name"]),
            ));
        } else {
            local.insert(&def.name, index);
        }
    }
    for (index, def) in defs.iter().enumerate() {
        let position = index.to_string();
        let base = [position.as_str()];
        check_type_members(&base, &def.property_type, &mut diagnostics);
        if let PropertyType::Ref { name, .. } = &def.property_type
            && !registry.contains(name)
            && !local.contains_key(name)
        {
            diagnostics.push(error(
                codes::UNKNOWN_REF,
                format!(
                    "ref {:?} names no property type in catalog or registry",
                    name.as_str()
                ),
                span(index, &["type", "name"]),
            ));
        }
    }
    diagnostics
}

pub(crate) fn structured_metadata(
    ty: &PropertyType,
    catalog: &[PropertyTypeDef],
) -> (BTreeSet<PropertyTypeName>, BTreeSet<MarkingId>) {
    structured_metadata_with(ty, |name| catalog.iter().find(|def| def.name == *name))
}

#[derive(Clone)]
pub(crate) struct ResolvedType<'a> {
    pub(crate) resolution: TypeResolution<'a>,
    pub(crate) chain: Vec<&'a PropertyConstraints>,
    pub(crate) markings: Vec<&'a MarkingId>,
    pub(crate) names: Vec<&'a PropertyTypeName>,
    pub(crate) declared_additivity: Option<&'a PropertyAdditivity>,
    pub(crate) declared_unit_source: Option<&'a [PropertyId]>,
}

impl<'a> ResolvedType<'a> {
    pub(crate) fn additivity(&self) -> &'a PropertyAdditivity {
        const UNDECLARED: &PropertyAdditivity = &PropertyAdditivity::Undeclared {};
        match (self.declared_additivity, self.resolution) {
            (Some(declared), _) => declared,
            (None, TypeResolution::Base(base)) => base.additivity(),
            (None, TypeResolution::Registry | TypeResolution::Unresolved) => UNDECLARED,
        }
    }

    pub(crate) fn unit_source(&self) -> &'a [PropertyId] {
        if let Some(declared) = self.declared_unit_source {
            return declared;
        }
        if let TypeResolution::Base(PropertyType::Decimal { unit_source, .. }) = self.resolution {
            return unit_source;
        }
        &[]
    }
}

pub(crate) fn with_contract<'a>(
    base: &'a PropertyType,
    additivity: &PropertyAdditivity,
    unit_source: &[PropertyId],
) -> Cow<'a, PropertyType> {
    if let PropertyType::Integer { additivity: own } = base
        && own != additivity
    {
        return Cow::Owned(PropertyType::Integer {
            additivity: additivity.clone(),
        });
    }
    if let PropertyType::Decimal {
        additivity: own,
        unit_source: source,
        ..
    } = base
        && (own != additivity || source.as_slice() != unit_source)
    {
        let mut owned = base.clone();
        if let PropertyType::Decimal {
            additivity: slot,
            unit_source: source,
            ..
        } = &mut owned
        {
            slot.clone_from(additivity);
            unit_source.clone_into(source);
        }
        return Cow::Owned(owned);
    }
    Cow::Borrowed(base)
}

#[derive(Clone, Copy)]
pub(crate) enum TypeResolution<'a> {
    Base(&'a PropertyType),
    Registry,
    Unresolved,
}

pub(crate) fn resolve_type<'a>(
    property_type: &'a PropertyType,
    catalog: &'a [PropertyTypeDef],
    registry: &BTreeSet<PropertyTypeName>,
) -> ResolvedType<'a> {
    resolve_with(property_type, registry, |name| {
        catalog.iter().find(|def| def.name == *name)
    })
}

#[must_use]
pub fn resolved_property_type<'a>(
    property_type: &'a PropertyType,
    catalog: &'a [PropertyTypeDef],
) -> Option<&'a PropertyType> {
    let resolved = resolve_type(property_type, catalog, &BTreeSet::new());
    match resolved.resolution {
        TypeResolution::Base(base) => Some(base),
        TypeResolution::Registry | TypeResolution::Unresolved => None,
    }
}

pub(crate) fn check_type_members(
    base: &[&str],
    property_type: &PropertyType,
    out: &mut Vec<Diagnostic>,
) {
    match property_type {
        PropertyType::DecimalBinding { group } => {
            if !matches_grammar(&crate::object_types::MEMBER_ID_GRAMMAR, group) {
                out.push(error(
                    codes::UNIT_BINDING_REQUIRED,
                    "a Decimal binding requires a nonempty identifier group".to_owned(),
                    span_at(base, &["type", "group"]),
                ));
            }
        }
        PropertyType::Record { members } => {
            if members.is_empty() {
                out.push(error(
                    "property_type.validation.empty_record",
                    "record must declare members".to_owned(),
                    span_at(base, &["type", "members"]),
                ));
            }
            let mut seen = BTreeSet::new();
            for (index, member) in members.iter().enumerate() {
                let position = index.to_string();
                let mut pointer = base.to_vec();
                pointer.extend(["type", "members", &position]);
                if !matches_grammar(&NAME_GRAMMAR, member.id.as_str())
                    || member.id.as_str().contains('.')
                {
                    out.push(error(
                        "property_type.validation.invalid_member",
                        "record member must match [a-z][a-z0-9_]*".to_owned(),
                        span_at(&pointer, &["id"]),
                    ));
                }
                if !seen.insert(&member.id) {
                    out.push(error(
                        "property_type.validation.duplicate_member",
                        format!("duplicate record member {}", member.id.as_str()),
                        span_at(&pointer, &["id"]),
                    ));
                }
                check_type_members(&pointer, &member.property_type, out);
            }
        }
        PropertyType::Decimal { scale, .. } => {
            if scale.0 > u64::from(MAX_DECIMAL_SCALE) {
                out.push(error(
                    codes::INVALID_SCALE,
                    format!(
                        "decimal scale {} exceeds maximum {}",
                        scale.0, MAX_DECIMAL_SCALE
                    ),
                    span_at(base, &["type", "scale"]),
                ));
            }
        }
        PropertyType::Enum { values } => {
            if values.is_empty() {
                out.push(error(
                    codes::EMPTY_ENUM,
                    "enum declares no values".to_owned(),
                    span_at(base, &["type", "values"]),
                ));
            }
            let mut seen = BTreeSet::new();
            for (position, value) in values.iter().enumerate() {
                let position = position.to_string();
                let at = span_at(base, &["type", "values", &position, "value"]);
                if value.value.trim().is_empty() {
                    out.push(error(
                        codes::INVALID_ENUM_VALUE,
                        "enum value must be non-blank".to_owned(),
                        at,
                    ));
                } else if !seen.insert(value.value.as_str()) {
                    out.push(error(
                        codes::DUPLICATE_ENUM_VALUE,
                        format!("enum value {:?} is declared twice", value.value),
                        at,
                    ));
                }
            }
        }
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => {}
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Decimal<'a> {
    negative: bool,
    integer: &'a str,
    fraction: &'a str,
}

impl<'a> Decimal<'a> {
    pub(crate) fn parse_str(text: &'a str) -> Option<Self> {
        if !matches_grammar(&DECIMAL_GRAMMAR, text) {
            return None;
        }
        let (negative, unsigned) = text
            .strip_prefix('-')
            .map_or((false, text), |rest| (true, rest));
        let (integer, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let mut decimal = Self {
            negative,
            integer,
            fraction,
        };
        decimal.negative &= !decimal.is_zero();
        Some(decimal)
    }

    fn significant_fraction(&self) -> &'a str {
        self.fraction.trim_end_matches('0')
    }

    fn is_zero(&self) -> bool {
        self.integer == "0" && self.significant_fraction().is_empty()
    }

    fn cmp_magnitude(&self, other: &Self) -> std::cmp::Ordering {
        self.integer
            .len()
            .cmp(&other.integer.len())
            .then_with(|| self.integer.cmp(other.integer))
            .then_with(|| {
                self.significant_fraction()
                    .cmp(other.significant_fraction())
            })
    }
}

impl PartialOrd for Decimal<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self.negative, other.negative) {
            (false, true) => std::cmp::Ordering::Greater,
            (true, false) => std::cmp::Ordering::Less,
            (false, false) => self.cmp_magnitude(other),
            (true, true) => other.cmp_magnitude(self),
        }
    }
}

pub(crate) fn matches_grammar(grammar: &LazyLock<Option<regex_lite::Regex>>, text: &str) -> bool {
    grammar.as_ref().is_some_and(|regex| regex.is_match(text))
}

fn span(index: usize, segments: &[&str]) -> Span {
    let index = index.to_string();
    span_at(&[index.as_str()], segments)
}

pub(crate) fn span_at(base: &[&str], segments: &[&str]) -> Span {
    Span::from_segments(base.iter().chain(segments).copied())
}

pub(crate) fn error(code: &str, message: String, at: Span) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(at),
        artifact_id: None,
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}
