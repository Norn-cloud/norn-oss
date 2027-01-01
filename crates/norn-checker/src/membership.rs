use std::collections::BTreeSet;

use norn_ir::{
    ArtifactEnvelope, ArtifactKind, MembershipRoot, PropertyId, PropertyType, V2_EXTENSION_SLOT,
};

use crate::Diagnostic;
use crate::carried_markings::{CarriedMarkings, MarkingContracts};
use crate::entity_instance::{EffectiveKind, EffectiveObjectType, EffectiveProperty};
use crate::entity_scopes::ScopedViews;

#[derive(Clone, Copy)]
enum Holds {
    Caller,
    Choice,
    Day,
}

impl Holds {
    const fn accepts(self, kind: &EffectiveKind) -> bool {
        matches!(
            (self, kind),
            (
                Self::Caller | Self::Choice,
                EffectiveKind::Base(PropertyType::Text { .. })
            ) | (Self::Choice, EffectiveKind::Base(PropertyType::Enum { .. }))
                | (Self::Day, EffectiveKind::Base(PropertyType::Date {}))
        )
    }

    const fn wanted(self) -> &'static str {
        match self {
            Self::Caller => "a stored text property without a marking",
            Self::Choice => "a stored text or enum property without a marking",
            Self::Day => "a stored date property without a marking",
        }
    }
}

fn is_blank(at: char) -> bool {
    at.is_whitespace() || at == '\u{feff}'
}

fn distinct(values: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    values.iter().all(|value| {
        !value.is_empty()
            && value.trim_matches(is_blank) == value
            && !value.chars().any(char::is_control)
            && seen.insert(value)
    })
}

fn declaration_faults(root: &MembershipRoot) -> Vec<(&'static str, &'static str)> {
    let mut faults = Vec::new();
    for (values, pointer) in [
        (&root.active, "/payload/active"),
        (&root.keepers.any_of, "/payload/keepers/anyOf"),
    ] {
        if values.is_empty() {
            faults.push((pointer, "the list is empty, so nobody could have access"));
        } else if !distinct(values) {
            faults.push((
                pointer,
                "a value is blank, padded or repeated, or has a control character",
            ));
        }
    }
    if !distinct(&root.without_record) {
        faults.push((
            "/payload/withoutRecord",
            "a caller is blank, padded or repeated, or has a control character",
        ));
    }
    if norn_core::temporal::validate_timezone(&root.timezone).is_err() {
        faults.push((
            "/payload/timezone",
            "the time zone is not in the pinned IANA database",
        ));
    }
    faults
}

fn unusable(property: &EffectiveProperty, carried: &CarriedMarkings) -> bool {
    property.is_computed()
        || !property.markings.is_empty()
        || !carried.whole.is_empty()
        || carried.property(property.id.as_str()).next().is_some()
}

fn property_faults(
    artifact: &ArtifactEnvelope,
    root: &MembershipRoot,
    (held, carried): (&EffectiveObjectType, &CarriedMarkings),
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut check = |id: &PropertyId, holds: Holds, values: &[String], pointer: &str| {
        let Some(property) = held.property(id.as_str()) else {
            out.push(Diagnostic::artifact_error(
                "membership.admission.unknown_property",
                format!(
                    "the membership declaration names a property its object type does not have: {} has no {:?}",
                    root.object_type.as_str(),
                    id.as_str()
                ),
                artifact,
                pointer,
            ));
            return;
        };
        if unusable(property, carried) || !holds.accepts(&property.kind) {
            out.push(Diagnostic::artifact_error(
                "membership.admission.property_kind",
                format!(
                    "a membership property has a kind the declaration cannot use: {:?} must be {}",
                    id.as_str(),
                    holds.wanted()
                ),
                artifact,
                pointer,
            ));
            return;
        }
        if let EffectiveKind::Base(PropertyType::Enum { values: declared }) = &property.kind {
            for value in values {
                if !declared.iter().any(|known| known.value == *value) {
                    out.push(Diagnostic::artifact_error(
                        "membership.admission.unknown_value",
                        format!(
                            "the membership declaration names a value its enum property does not declare: {:?} has no {value:?}",
                            id.as_str()
                        ),
                        artifact,
                        pointer,
                    ));
                }
            }
        }
    };
    check(&root.subject, Holds::Caller, &[], "/payload/subject");
    check(&root.status, Holds::Choice, &root.active, "/payload/status");
    check(
        &root.keepers.property,
        Holds::Choice,
        &root.keepers.any_of,
        "/payload/keepers/property",
    );
    if let Some(from) = &root.from {
        check(from, Holds::Day, &[], "/payload/from");
    }
    if let Some(until) = &root.until {
        check(until, Holds::Day, &[], "/payload/until");
    }
    out
}

fn stated_type(artifact: &ArtifactEnvelope) -> Option<String> {
    let stated = artifact
        .payload
        .as_object_map()
        .get("objectType")?
        .as_object()?;
    let name = stated.get("name").and_then(norn_ir::JsonValue::as_str);
    Some(name.unwrap_or_default().to_owned())
}

fn has_unread_types(
    root: &MembershipRoot,
    set: [&[ArtifactEnvelope]; 2],
    views: &ScopedViews<'_>,
) -> bool {
    let object_type = root.object_type.as_str();
    let every = views.every();
    let known: BTreeSet<&str> = every
        .iter()
        .flat_map(|view| view.catalog().object_type_names())
        .collect();
    let mut stated = set
        .into_iter()
        .flatten()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
        .filter_map(stated_type);
    stated.any(|name| !known.contains(name.as_str()))
        || every.iter().any(|view| {
            let catalog = view.catalog();
            catalog.object_type_named(object_type).is_some()
                && catalog.target_types(object_type).is_none()
        })
}

fn narrower_faults(
    artifact: &ArtifactEnvelope,
    root: &MembershipRoot,
    (views, contracts): (&ScopedViews<'_>, &MarkingContracts),
) -> Vec<Diagnostic> {
    let object_type = root.object_type.as_str();
    let mut faults = BTreeSet::new();
    for view in views.every() {
        let catalog = view.catalog();
        for name in catalog.target_types(object_type).unwrap_or_default() {
            let Some(Ok(held)) = catalog.object_type_named(&name) else {
                continue;
            };
            let carried = contracts.carried_by(&name);
            let unfit = root.properties().filter(|id| {
                held.property(id.as_str())
                    .is_some_and(|property| unusable(property, &carried))
            });
            faults.extend(unfit.map(|id| (name.clone(), id.as_str().to_owned())));
        }
    }
    faults
        .into_iter()
        .filter(|(name, _property)| name != object_type)
        .map(|(name, property)| {
            Diagnostic::artifact_error(
                "membership.admission.property_kind",
                format!(
                    "a membership property has a kind the declaration cannot use: {property:?} must be stored without a marking in {name} as well, because its records are records of {object_type}"
                ),
                artifact,
                "/payload/objectType",
            )
        })
        .collect()
}

fn review_evidence(artifact: &ArtifactEnvelope) -> Option<String> {
    let first = artifact.payload.as_object_map().get("extensions")?;
    [V2_EXTENSION_SLOT, "action", "review", "subjectType"]
        .into_iter()
        .try_fold(first, |held, name| held.as_object()?.get(name))?
        .as_str()
        .map(str::to_owned)
}

fn declared(set: &[ArtifactEnvelope]) -> impl Iterator<Item = (&ArtifactEnvelope, MembershipRoot)> {
    set.iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Membership)
        .filter_map(|artifact| {
            let root = crate::ir_json::decode_membership_root_ir(artifact.payload.as_object_map());
            Some((artifact, root.ok()?))
        })
}

fn reviewed(set: &[ArtifactEnvelope]) -> Vec<(&ArtifactEnvelope, String)> {
    set.iter()
        .filter_map(|artifact| Some((artifact, review_evidence(artifact)?)))
        .collect()
}

fn evidence_faults(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let overlap = |root: &MembershipRoot, subject: &str| {
        views.every().into_iter().any(|view| {
            let of = |name: &str| view.catalog().target_types(name).unwrap_or_default();
            !of(root.object_type.as_str()).is_disjoint(&of(subject))
        })
    };
    let fault = |at: &ArtifactEnvelope, subject: &str, pointer: &str| {
        Diagnostic::artifact_error(
            "membership.validation.invalid_declaration",
            format!(
                "a membership declaration cannot be applied: an action reviews {subject:?} as evidence, so its records cannot say who has access"
            ),
            at,
            pointer,
        )
    };
    let (own, installed) = (reviewed(artifacts), reviewed(base));
    let mut out = Vec::new();
    for (set, with_own) in [(artifacts, true), (base, false)] {
        for (at, root) in declared(set) {
            let subjects: BTreeSet<&str> = own
                .iter()
                .filter(|_review| with_own)
                .chain(&installed)
                .map(|(_action, subject)| subject.as_str())
                .filter(|subject| overlap(&root, subject))
                .collect();
            out.extend(
                subjects
                    .into_iter()
                    .map(|subject| fault(at, subject, "/payload/objectType")),
            );
        }
    }
    let place = format!("{}/action/review/subjectType", crate::v2_ext::SLOT);
    for (_declaration, root) in declared(base) {
        for (action, subject) in &own {
            if overlap(&root, subject) {
                out.push(fault(action, subject, &place));
            }
        }
    }
    out
}

pub(crate) fn check_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut declarations = base
        .iter()
        .chain(artifacts)
        .filter(|artifact| artifact.kind() == ArtifactKind::Membership);
    let first = declarations.next();
    for extra in declarations {
        out.push(Diagnostic::artifact_error(
            "membership.admission.several_declarations",
            format!(
                "a workspace has one membership declaration, and this set has more: {:?} is already one",
                first.map_or("", |artifact| artifact.artifact_id.as_str())
            ),
            extra,
            "/kind",
        ));
    }
    let (contracts, unread) = match MarkingContracts::of_artifacts(base.iter().chain(artifacts)) {
        Ok(contracts) => (contracts, None),
        Err(error) => (MarkingContracts::default(), Some(error)),
    };
    for (artifact, root) in declared(artifacts).chain(declared(base)) {
        let markings = unread
            .iter()
            .map(|error| format!("the markings of a definition can't be read: {error}"));
        let types = has_unread_types(&root, [artifacts, base], views).then(|| {
            "an object type can't be read, so its records can't be told from records of this type"
                .to_owned()
        });
        let unread = markings
            .chain(types)
            .map(|detail| ("/payload/objectType", detail));
        let faults = declaration_faults(&root).into_iter();
        for (pointer, detail) in faults
            .map(|(pointer, detail)| (pointer, detail.to_owned()))
            .chain(unread)
        {
            out.push(Diagnostic::artifact_error(
                "membership.validation.invalid_declaration",
                format!("a membership declaration cannot be applied: {detail}"),
                artifact,
                pointer,
            ));
        }
        match views
            .known(artifact)
            .catalog()
            .object_type_named(root.object_type.as_str())
        {
            Some(Ok(held)) => {
                let carried = contracts.carried_by(root.object_type.as_str());
                out.extend(property_faults(artifact, &root, (held, &carried)));
                out.extend(narrower_faults(artifact, &root, (views, &contracts)));
            }
            Some(Err(_)) => {}
            None => out.push(Diagnostic::artifact_error(
                "membership.admission.unknown_type",
                format!(
                    "the membership declaration names an object type that neither the set nor the installed base declares: {:?}",
                    root.object_type.as_str()
                ),
                artifact,
                "/payload/objectType",
            )),
        }
    }
    out.extend(evidence_faults(artifacts, base, views));
    out
}
