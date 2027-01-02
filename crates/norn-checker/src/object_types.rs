use std::collections::BTreeSet;
use std::sync::LazyLock;

use norn_ir::{
    DefaultValue, MEMBER_ID_PATTERN, MarkingId, ObjectTypeDef, Property, PropertyConstraints,
    PropertyTypeDef, PropertyTypeName, TimezonePolicy,
};

use crate::Diagnostic;
use crate::entity_model::{EntityContext, EntityModel, Roots};
use crate::property_types::{self, ResolvedType, resolve_type};

pub mod codes {
    pub const CONCEPT_CONFLICT: &str = "object_type.validation.concept_conflict";
    pub const INVALID_NAME: &str = "object_type.validation.invalid_name";
    pub const DUPLICATE_NAME: &str = "object_type.validation.duplicate_name";
    pub const INVALID_PROPERTY_ID: &str = "object_type.validation.invalid_property_id";
    pub const DUPLICATE_PROPERTY_ID: &str = "object_type.validation.duplicate_property_id";
    pub const INVALID_KEY_NAME: &str = "object_type.validation.invalid_key_name";
    pub const DUPLICATE_KEY_NAME: &str = "object_type.validation.duplicate_key_name";
    pub const EMPTY_KEY: &str = "object_type.validation.empty_key";
    pub const UNKNOWN_KEY_PROPERTY: &str = "object_type.validation.unknown_key_property";
    pub const DUPLICATE_KEY_COMPONENT: &str = "object_type.validation.duplicate_key_component";
    pub const INADMISSIBLE_KEY_KIND: &str = "object_type.validation.inadmissible_key_kind";
    pub const NULLABLE_KEY_COMPONENT: &str = "object_type.validation.nullable_key_component";
    pub const COMPUTED_KEY_COMPONENT: &str = "object_type.validation.computed_key_component";
    pub const REDUNDANT_KEY: &str = "object_type.validation.redundant_key";
    pub const INVALID_NAMING_SERIES: &str = "object_type.validation.invalid_naming_series";
    pub const EMPTY_IDENTITY_RULE: &str = "object_type.validation.empty_identity_rule";
    pub const NORMALIZATION_NOT_IN_KEY: &str = "object_type.validation.normalization_not_in_key";
    pub const DUPLICATE_NORMALIZATION: &str = "object_type.validation.duplicate_normalization";
    pub const EMPTY_NORMALIZATION: &str = "object_type.validation.empty_normalization";
    pub const NORMALIZATION_NOT_APPLICABLE: &str =
        "object_type.validation.normalization_not_applicable";
    pub const INVALID_MATCH_POLICY: &str = "object_type.validation.invalid_match_policy";
    pub const DEFAULT_TYPE_MISMATCH: &str = "object_type.validation.default_type_mismatch";
    pub const DEFAULT_OUT_OF_RANGE: &str = "object_type.validation.default_out_of_range";
    pub const DEFAULT_VIOLATES_CONSTRAINT: &str =
        "object_type.validation.default_violates_constraint";
    pub const DEFAULT_UNCHECKED: &str = "object_type.validation.default_unchecked";
    pub const COMPUTED_WITH_DEFAULT: &str = "object_type.validation.computed_with_default";
    pub const EMPTY_COMPUTED: &str = "object_type.validation.empty_computed";
    pub const INVALID_COMPUTED: &str = "object_type.validation.invalid_computed";
    pub const SHADOWS_BASE: &str = "object_type.validation.shadows_base";
    pub const INVALID_STATUS_DATE: &str = "object_type.validation.invalid_status_date";
    pub const UNKNOWN_REPLACEMENT: &str = "object_type.validation.unknown_replacement";
    pub const UNKNOWN_SUPERTYPE: &str = "object_type.validation.unknown_supertype";
    pub const INHERITANCE_CYCLE: &str = "object_type.validation.inheritance_cycle";
    pub const OVERRIDE_TYPE_MISMATCH: &str = "object_type.validation.override_type_mismatch";
    pub const OVERRIDE_WIDENS_NULLABILITY: &str =
        "object_type.validation.override_widens_nullability";
    pub const OVERRIDE_COMPUTED: &str = "object_type.validation.override_computed";
    pub const UNKNOWN_INTERFACE: &str = "object_type.validation.unknown_interface";
    pub const DUPLICATE_INTERFACE: &str = "object_type.validation.duplicate_interface";
    pub const MISSING_INTERFACE_LINK: &str = "object_type.validation.missing_interface_link";
    pub const MISSING_INTERFACE_PROPERTY: &str =
        "object_type.validation.missing_interface_property";
    pub const INTERFACE_PROPERTY_TYPE_MISMATCH: &str =
        "object_type.validation.interface_property_type_mismatch";
    pub const MISSING_INTERFACE_LINK: &str = "object_type.validation.missing_interface_link";
    pub const INTERFACE_LINK_TARGET_MISMATCH: &str =
        "object_type.validation.interface_link_target_mismatch";
    pub const INTERFACE_LINK_WIDENS_CARDINALITY: &str =
        "object_type.validation.interface_link_widens_cardinality";
    pub const ADDITIVITY_NOT_REFINED: &str = "object_type.validation.additivity_not_refined";
    pub const INTERFACE_PROPERTY_WIDENS_NULLABILITY: &str =
        "object_type.validation.interface_property_widens_nullability";
    pub const INTERFACE_REQUIREMENT_CONFLICT: &str =
        "object_type.validation.interface_requirement_conflict";
    pub const RESERVED_MEMBER_SEPARATOR: &str = "object_type.validation.reserved_member_separator";
    pub const UNNAMESPACED_MEMBER: &str = "object_type.validation.unnamespaced_member";
    pub const UNKNOWN_EXTENSION_TARGET: &str = "object_type.validation.unknown_extension_target";
    pub const EXTENSION_OF_LOCAL_TYPE: &str = "object_type.validation.extension_of_local_type";
    pub const UNKNOWN_LINK_TARGET: &str = "object_type.validation.unknown_link_target";
    pub const LINK_PROPERTY_NEEDS_DEFAULT: &str =
        "object_type.validation.link_property_needs_default";
    pub const INVALID_OWNED_COLLECTION: &str = "object_type.validation.invalid_owned_collection";
    pub const INVALID_INVARIANT_EXPRESSION: &str =
        "object_type.validation.invalid_invariant_expression";
    pub const EMPTY_INVARIANT_MESSAGE: &str = "object_type.validation.empty_invariant_message";
}

pub(crate) static MEMBER_ID_GRAMMAR: LazyLock<Option<regex_lite::Regex>> =
    LazyLock::new(|| regex_lite::Regex::new(MEMBER_ID_PATTERN).ok());
pub(crate) static UUID_GRAMMAR: LazyLock<Option<regex_lite::Regex>> = LazyLock::new(|| {
    regex_lite::Regex::new(
        r"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$",
    )
    .ok()
});

#[must_use]
pub fn check_object_type_defs(
    defs: &[ObjectTypeDef],
    catalog: &[PropertyTypeDef],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let model = EntityModel {
        object_types: defs,
        ..EntityModel::EMPTY
    };
    let context = EntityContext {
        catalog,
        registry,
        base: EntityModel::EMPTY,
        tenant: None,
    };
    crate::entity_model::check(&model, &context, &Roots::BARE)
}

#[derive(Clone)]
pub(crate) struct Resolved<'a> {
    pub(crate) catalog: &'a [PropertyTypeDef],
    pub(crate) property: &'a Property,
    pub(crate) ty: ResolvedType<'a>,
    pub(crate) inherited: Vec<&'a PropertyConstraints>,
    pub(crate) markings: Vec<MarkingId>,
    pub(crate) default: Option<&'a DefaultValue>,
}

impl<'a> Resolved<'a> {
    pub(crate) fn new(
        property: &'a Property,
        catalog: &'a [PropertyTypeDef],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        let ty = resolve_type(&property.property_type, catalog, registry);
        let mut markings = property.markings.clone();
        markings.extend(ty.markings.iter().map(|m| (*m).clone()));
        markings.extend(property_types::structured_metadata(&property.property_type, catalog).1);
        markings.sort();
        markings.dedup();
        Self {
            catalog,
            property,
            ty,
            inherited: Vec::new(),
            markings,
            default: if property.is_read_only() {
                None
            } else {
                property.default.as_ref()
            },
        }
    }

    pub(crate) fn own_constraints(&self) -> impl Iterator<Item = &'a PropertyConstraints> {
        std::iter::once(&self.property.constraints).chain(self.ty.chain.iter().copied())
    }

    pub(crate) fn constraints(&self) -> Vec<&'a PropertyConstraints> {
        self.own_constraints()
            .chain(self.inherited.iter().copied())
            .collect()
    }

    pub(crate) fn nullable(&self) -> bool {
        self.own_constraints().any(|c| c.nullable)
    }
}

pub(crate) fn valid_timestamp(text: &str, _timezone: TimezonePolicy) -> bool {
    norn_expr::temporal::canonical_timestamp(text).is_ok()
}

pub(crate) fn valid_date(text: &str) -> bool {
    norn_expr::temporal::validate_date(text).is_ok()
}
