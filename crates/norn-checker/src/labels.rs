//! LABEL-LOCALE-1: localized labels are checked presentation metadata.
//!
//! Per catalog (`check_local`): the payload decodes into the strict
//! [`LabelCatalogRoot`]; every locale tag is well-formed BCP 47 and unique
//! ignoring case; every text is non-blank, in Unicode NFC as sent, and free
//! of bidi embedding, override and isolate controls (renderers isolate ids
//! themselves, and a stored control could reorder surrounding text); a
//! description or review entry names a locale that has a label; a target
//! appears once.
//!
//! Over an artifact set (`check_label_set`): every candidate target resolves
//! to a definition in the candidate set or the installed base, and no two
//! candidate catalogs label the same target in the same locale. A candidate
//! label replaces an installed one ([`norn_ir::labels`] states the precedence),
//! so a downstream pack overlays upstream labels without touching them.
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::labels::is_valid_locale_tag;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, Diagnostic as LegacyDiagnostic,
    DiagnosticSeverity, EntityRoot, GlossaryMode, JsonValue, LabelCatalogRoot, LabelEntry,
    LabelTarget, LocaleText, PluralForms, PropertyType,
};

use crate::envelope::invalid_diagnostic;
use crate::{Diagnostic, DiagnosticCode, Span};

const INVALID_PAYLOAD: &str = "labels.validation.invalid_payload";
const INVALID_LOCALE: &str = "labels.validation.invalid_locale";
const DUPLICATE_LOCALE: &str = "labels.validation.duplicate_locale";
const BLANK_TEXT: &str = "labels.validation.blank_text";
const BIDI_CONTROL: &str = "labels.validation.bidi_control";
const NOT_NFC: &str = "labels.validation.not_nfc";
const UNLABELLED_LOCALE: &str = "labels.validation.unlabelled_locale";
const DUPLICATE_TARGET: &str = "labels.validation.duplicate_target";
const UNKNOWN_TARGET: &str = "labels.admission.unknown_target";
const CONFLICTING_LABEL: &str = "labels.admission.conflicting_label";
const MISSING_LABEL: &str = "labels.lint.missing_label";

const MAX_ENTRIES: usize = 4096;
const MAX_ALIASES_PER_LOCALE: usize = 32;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_GLOSSARY_LOCKS: usize = 512;
const LIMIT_EXCEEDED: &str = "labels.validation.limit_exceeded";
const PLACEHOLDER_MISMATCH: &str = "lexicon.validation.placeholder_mismatch";
const AMBIGUOUS_ALIAS: &str = "lexicon.lint.ambiguous_alias";
const GLOSSARY_VIOLATION: &str = "lexicon.lint.glossary_violation";

/// Decode a labels payload into its strict root, refusing non-canonical forms.
pub(crate) fn decode(payload: &ArtifactPayload) -> Result<LabelCatalogRoot, String> {
    let mut wire = payload.to_json_value();
    if let JsonValue::Object(fields) = &mut wire
        && let Some(JsonValue::Array(locks)) = fields.get_mut("glossary")
    {
        for lock in locks {
            if let JsonValue::Object(fields) = lock {
                fields
                    .entry("caseSensitive".into())
                    .or_insert(JsonValue::Bool(false));
            }
        }
    }
    let bytes = norn_canonical::canonical_json_of(&wire).map_err(|error| error.to_string())?;
    let root: LabelCatalogRoot =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if norn_canonical::canonical_json_of(&root).map_err(|error| error.to_string())? != bytes {
        return Err("payload must use the declared object representation".into());
    }
    Ok(root)
}

/// Whether `c` is a bidi embedding, override or isolate control.
const fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Check one labels payload on its own (see the module docs).
pub(crate) fn check_local(
    payload: &ArtifactPayload,
    diagnostics: &mut Vec<LegacyDiagnostic>,
    artifact_id: Option<&str>,
) {
    let root = match decode(payload) {
        Ok(root) => root,
        Err(error) => {
            diagnostics.push(invalid_diagnostic(
                INVALID_PAYLOAD,
                error,
                "payload",
                artifact_id,
            ));
            return;
        }
    };
    let mut push = |code: &str, message: String, path: String| {
        diagnostics.push(invalid_diagnostic(code, message, path, artifact_id));
    };
    if !check_bound(
        root.entries.len(),
        MAX_ENTRIES,
        "payload.entries",
        &mut push,
    ) {
        return;
    }
    check_wire_text(payload, &mut push);
    check_tags(
        root.required_locales.iter(),
        "payload.requiredLocales",
        &mut push,
    );
    check_glossary(&root, &mut push);
    let mut targets = BTreeSet::new();
    for (index, entry) in root.entries.iter().enumerate() {
        let at = format!("payload.entries.{index}");
        if !targets.insert(&entry.target) {
            push(
                DUPLICATE_TARGET,
                format!("{} is labelled more than once", entry.target.key()),
                format!("{at}.target"),
            );
        }
        check_lexicon_entry(entry, &at, &mut push);
        if entry.label.0.is_empty() {
            push(
                BLANK_TEXT,
                "a label names at least one locale".into(),
                format!("{at}.label"),
            );
        }
        let labelled: BTreeSet<String> = entry
            .label
            .0
            .keys()
            .map(|tag| tag.to_ascii_lowercase())
            .collect();
        let texts = [
            ("label", Some(&entry.label)),
            ("description", entry.description.as_ref()),
        ];
        for (member, text) in texts {
            let Some(LocaleText(text)) = text else {
                continue;
            };
            check_tags(text.keys(), &format!("{at}.{member}"), &mut push);
            for (tag, value) in text {
                let path = format!("{at}.{member}.{tag}");
                check_text(value, &path, &mut push);
                if member == "description" && !labelled.contains(&tag.to_ascii_lowercase()) {
                    push(
                        UNLABELLED_LOCALE,
                        format!("a description for {tag} needs a label for {tag}"),
                        path,
                    );
                }
            }
        }
        check_tags(entry.review.keys(), &format!("{at}.review"), &mut push);
        for tag in entry.review.keys() {
            if !labelled.contains(&tag.to_ascii_lowercase()) {
                push(
                    UNLABELLED_LOCALE,
                    format!("a review state for {tag} needs a label for {tag}"),
                    format!("{at}.review.{tag}"),
                );
            }
        }
    }
}

/// Check NFC against the wire value before canonicalization normalizes text.
fn check_wire_text(payload: &ArtifactPayload, push: &mut impl FnMut(&str, String, String)) {
    let ArtifactPayload::Labels(labels) = payload else {
        return;
    };
    let entries = labels.entries.as_value().and_then(JsonValue::as_array);
    for (index, entry) in entries.into_iter().flatten().enumerate() {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        for member in ["label", "description", "aliases", "plural"] {
            let texts = entry.get(member).and_then(JsonValue::as_object);
            for (tag, text) in texts.into_iter().flatten() {
                if member == "aliases"
                    && text
                        .as_array()
                        .is_some_and(|aliases| aliases.len() > MAX_ALIASES_PER_LOCALE)
                {
                    continue;
                }
                let at = format!("payload.entries.{index}.{member}.{tag}");
                visit_text(text, at, &mut |value, path| {
                    if check_bound(value.len(), MAX_TEXT_BYTES, &path, push)
                        && norn_canonical::nfc(value) != value
                    {
                        push(
                            NOT_NFC,
                            format!(
                                "{member} for {tag} is not in Unicode NFC form; send the normalized text"
                            ),
                            path,
                        );
                    }
                });
            }
        }
    }
}

fn visit_text(text: &JsonValue, at: String, visit: &mut impl FnMut(&str, String)) {
    if let Some(value) = text.as_string() {
        visit(value, at);
    } else if let Some(values) = text.as_array() {
        for (index, value) in values.iter().enumerate() {
            if let Some(value) = value.as_string() {
                visit(value, format!("{at}.{index}"));
            }
        }
    } else if let Some(forms) = text.as_object() {
        for (form, value) in forms {
            if let Some(value) = value.as_string() {
                visit(value, format!("{at}.{form}"));
            }
        }
    }
}

fn check_bound(
    count: usize,
    max: usize,
    at: &str,
    push: &mut impl FnMut(&str, String, String),
) -> bool {
    if count <= max {
        return true;
    }
    push(
        LIMIT_EXCEEDED,
        format!("limit is {max}, got {count}"),
        at.into(),
    );
    false
}

fn check_text(value: &str, at: &str, push: &mut impl FnMut(&str, String, String)) {
    if value.trim().is_empty() {
        push(BLANK_TEXT, "text must not be blank".into(), at.into());
    }
    if value.chars().any(is_bidi_control) {
        push(
            BIDI_CONTROL,
            "text contains a bidi embedding, override or isolate control".into(),
            at.into(),
        );
    }
}

fn check_lexicon_text(value: &str, at: &str, push: &mut impl FnMut(&str, String, String)) {
    check_text(value, at, push);
    if value
        .chars()
        .any(|c| matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}'))
    {
        push(
            BIDI_CONTROL,
            "text contains a bidi directional mark".into(),
            at.into(),
        );
    }
}

fn check_bounded_text(value: &str, at: &str, push: &mut impl FnMut(&str, String, String)) {
    check_bound(value.len(), MAX_TEXT_BYTES, at, push);
    check_lexicon_text(value, at, push);
}

fn check_glossary(root: &LabelCatalogRoot, push: &mut impl FnMut(&str, String, String)) {
    if !check_bound(
        root.glossary.len(),
        MAX_GLOSSARY_LOCKS,
        "payload.glossary",
        push,
    ) {
        return;
    }
    for (index, lock) in root.glossary.iter().enumerate() {
        let at = format!("payload.glossary.{index}");
        check_bounded_text(&lock.term, &format!("{at}.term"), push);
        if let GlossaryMode::Fixed { by_locale } = &lock.mode {
            let at = format!("{at}.mode.byLocale");
            check_tags(by_locale.keys(), &at, push);
            for (tag, value) in by_locale {
                check_bounded_text(value, &format!("{at}.{tag}"), push);
            }
        }
    }
}

fn plural_forms(forms: &PluralForms) -> impl Iterator<Item = (&'static str, &str)> {
    [
        ("zero", &forms.numbered.zero),
        ("one", &forms.numbered.one),
        ("two", &forms.numbered.two),
        ("few", &forms.remaining.few),
        ("many", &forms.remaining.many),
        ("other", &forms.remaining.other),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.as_deref().map(|value| (name, value)))
}

fn check_lexicon_entry(entry: &LabelEntry, at: &str, push: &mut impl FnMut(&str, String, String)) {
    check_tags(entry.aliases.keys(), &format!("{at}.aliases"), push);
    for (tag, aliases) in &entry.aliases {
        let path = format!("{at}.aliases.{tag}");
        if check_bound(aliases.len(), MAX_ALIASES_PER_LOCALE, &path, push) {
            for (index, alias) in aliases.iter().enumerate() {
                check_lexicon_text(alias, &format!("{path}.{index}"), push);
            }
        }
    }
    check_tags(entry.plural.keys(), &format!("{at}.plural"), push);
    for (tag, forms) in &entry.plural {
        let path = format!("{at}.plural.{tag}");
        if plural_forms(forms).next().is_none() {
            push(
                BLANK_TEXT,
                "plural needs at least one form".into(),
                path.clone(),
            );
        }
        for (name, value) in plural_forms(forms) {
            check_lexicon_text(value, &format!("{path}.{name}"), push);
        }
    }
    if let LabelTarget::UiString {
        namespace,
        content_hash,
    } = &entry.target
    {
        check_bounded_text(namespace, &format!("{at}.target.namespace"), push);
        check_bounded_text(content_hash, &format!("{at}.target.contentHash"), push);
        check_placeholders(entry, at, push);
    }
}

fn reference<T>(locales: &BTreeMap<String, T>) -> Option<(&String, &T)> {
    locales
        .iter()
        .find(|(tag, _)| tag.eq_ignore_ascii_case("en"))
        .or_else(|| locales.first_key_value())
}

fn placeholders(value: &str) -> BTreeSet<&str> {
    value
        .split('{')
        .skip(1)
        .filter_map(|part| {
            let (name, _) = part.split_once('}')?;
            let mut chars = name.chars();
            (chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .then_some(name)
        })
        .collect()
}

fn check_placeholders(entry: &LabelEntry, at: &str, push: &mut impl FnMut(&str, String, String)) {
    let Some((tag, label)) = reference(&entry.label.0) else {
        return;
    };
    if label.len() > MAX_TEXT_BYTES {
        return;
    }
    let expected = placeholders(label);
    let mut compare = |value: &str, path: String| {
        if value.len() <= MAX_TEXT_BYTES && placeholders(value) != expected {
            push(
                PLACEHOLDER_MISMATCH,
                format!("placeholder set must match the {tag} label: {expected:?}"),
                path,
            );
        }
    };
    for (tag, label) in &entry.label.0 {
        compare(label, format!("{at}.label.{tag}"));
    }
    for (tag, forms) in &entry.plural {
        for (name, value) in plural_forms(forms) {
            compare(value, format!("{at}.plural.{tag}.{name}"));
        }
    }
}

fn check_tags<'a>(
    tags: impl Iterator<Item = &'a String>,
    at: &str,
    push: &mut impl FnMut(&str, String, String),
) {
    let mut seen = BTreeSet::new();
    for tag in tags {
        if !is_valid_locale_tag(tag) {
            push(
                INVALID_LOCALE,
                format!("{tag:?} is not a BCP 47 language tag"),
                format!("{at}.{tag}"),
            );
        } else if !seen.insert(tag.to_ascii_lowercase()) {
            push(
                DUPLICATE_LOCALE,
                format!("{tag} appears twice, ignoring case"),
                format!("{at}.{tag}"),
            );
        }
    }
}

/// Every label target the definitions in `artifacts` declare: object types
/// and interfaces, their properties (including extension properties) and enum
/// values (inline or through a shared property type), actions, rules, laws and
/// widget pages. Artifacts that do not decode declare nothing; their own
/// checks report them.
#[must_use]
pub fn declared_targets<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> BTreeSet<LabelTarget> {
    let artifacts: Vec<_> = artifacts.into_iter().collect();
    let entity_roots: Vec<EntityRoot> = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
        .filter_map(|artifact| {
            serde_json::to_value(artifact.payload.to_json_value())
                .ok()
                .and_then(|value| serde_json::from_value(value).ok())
        })
        .collect();
    let mut targets = entity_targets(&entity_roots);
    for artifact in artifacts {
        definition_targets(artifact, &mut targets);
    }
    targets
}

/// The values of an `enum` property type; empty for every other kind.
fn enum_values(property_type: &PropertyType) -> Vec<&str> {
    if let PropertyType::Enum { values } = property_type {
        values.iter().map(|value| value.value.as_str()).collect()
    } else {
        Vec::new()
    }
}

/// Object types, interfaces, properties and enum values of entity roots.
fn entity_targets(entity_roots: &[EntityRoot]) -> BTreeSet<LabelTarget> {
    let shared_enums: BTreeMap<&str, Vec<&str>> = entity_roots
        .iter()
        .filter_map(|root| {
            if let EntityRoot::V2PropertyTypes(catalog) = root {
                Some(&catalog.property_types)
            } else {
                None
            }
        })
        .flatten()
        .map(|def| (def.name.0.as_str(), enum_values(&def.property_type)))
        .collect();
    let mut targets = BTreeSet::new();
    let mut property = |owner: &str, id: &str, values: Vec<&str>| {
        targets.insert(LabelTarget::Property {
            object_type: owner.into(),
            property: id.into(),
        });
        for value in values {
            targets.insert(LabelTarget::EnumValue {
                object_type: owner.into(),
                property: id.into(),
                value: value.into(),
            });
        }
    };
    let values_of = |property_type: &PropertyType| -> Vec<String> {
        let values = if let PropertyType::Ref { name, .. } = property_type {
            shared_enums
                .get(name.0.as_str())
                .cloned()
                .unwrap_or_default()
        } else {
            enum_values(property_type)
        };
        values.into_iter().map(str::to_owned).collect()
    };
    let mut named = BTreeSet::new();
    for root in entity_roots {
        match root {
            EntityRoot::V2(root) => {
                let def = &root.object_type;
                named.insert(def.name.0.clone());
                for prop in &def.properties {
                    let values = values_of(&prop.property_type);
                    property(
                        &def.name.0,
                        &prop.id.0,
                        values.iter().map(String::as_str).collect(),
                    );
                }
            }
            EntityRoot::V2Interface(root) => {
                let def = &root.interface;
                named.insert(def.name.0.clone());
                for prop in &def.properties {
                    let values = values_of(&prop.property_type);
                    property(
                        &def.name.0,
                        &prop.id.0,
                        values.iter().map(String::as_str).collect(),
                    );
                }
            }
            EntityRoot::V2Extension(root) => {
                let ext = &root.object_type_extension;
                for prop in &ext.properties {
                    let values = values_of(&prop.property_type);
                    property(
                        &ext.target.0,
                        &prop.id.0,
                        values.iter().map(String::as_str).collect(),
                    );
                }
            }
            EntityRoot::V1(root) => {
                named.insert(root.object_kind.clone());
                for (id, field) in &root.fields {
                    let values = if let norn_ir::EntityFieldV1::Enum { values, .. } = field {
                        values.iter().map(String::as_str).collect()
                    } else {
                        Vec::new()
                    };
                    property(&root.object_kind, id, values);
                }
            }
            EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => {}
        }
    }
    targets.extend(
        named
            .into_iter()
            .map(|object_type| LabelTarget::ObjectType { object_type }),
    );
    targets
}

/// The action, rule, law or widget-page targets one artifact declares.
fn definition_targets(artifact: &ArtifactEnvelope, targets: &mut BTreeSet<LabelTarget>) {
    let JsonPayload(payload) = JsonPayload::of(artifact);
    let text = |key: &str| payload.get(key).and_then(serde_json::Value::as_str);
    match artifact.kind() {
        ArtifactKind::Action => targets.extend(text("actionId").map(|id| LabelTarget::Action {
            action_id: id.into(),
        })),
        ArtifactKind::Rule => {
            targets.extend(text("ruleId").map(|id| LabelTarget::Rule { rule_id: id.into() }));
        }
        ArtifactKind::Law => {
            targets.extend(text("id").map(|id| LabelTarget::Law { law_id: id.into() }));
        }
        ArtifactKind::Widget => {
            let Some(widget_id) = text("widgetId") else {
                return;
            };
            let pages = payload
                .get("ux")
                .and_then(|ux| ux.get("pages"))
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|page| page.get("pageId").and_then(serde_json::Value::as_str));
            for page_id in pages {
                targets.insert(LabelTarget::Page {
                    widget_id: widget_id.into(),
                    page_id: page_id.into(),
                });
            }
        }
        ArtifactKind::Entity
        | ArtifactKind::Relation
        | ArtifactKind::Connector
        | ArtifactKind::Customization
        | ArtifactKind::Setting
        | ArtifactKind::BusinessPack
        | ArtifactKind::Policy
        | ArtifactKind::Derived
        | ArtifactKind::SourceSchema
        | ArtifactKind::Mapping
        | ArtifactKind::DefinedConcept
        | ArtifactKind::Labels
        | ArtifactKind::Model => {}
    }
}

struct JsonPayload(serde_json::Map<String, serde_json::Value>);

impl JsonPayload {
    fn of(artifact: &ArtifactEnvelope) -> Self {
        match serde_json::to_value(artifact.payload.to_json_value()) {
            Ok(serde_json::Value::Object(object)) => Self(object),
            _ => Self(serde_json::Map::new()),
        }
    }
}

/// Check the candidate label catalogs against the candidate definitions and
/// the installed base (see the module docs), read through the shared
/// registry-free `views` of the same set.
pub(crate) fn check_label_set<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    views: &crate::entity_scopes::ScopedViews<'a>,
) -> Vec<Diagnostic> {
    debug_assert!(views.serves(artifacts, base, &BTreeSet::new()));
    let decoded = |set: &'a [ArtifactEnvelope]| -> Vec<(&'a ArtifactEnvelope, LabelCatalogRoot)> {
        let mut catalogs: Vec<_> = set
            .iter()
            .filter(|artifact| artifact.kind() == ArtifactKind::Labels)
            .filter_map(|artifact| decode(&artifact.payload).ok().map(|root| (artifact, root)))
            .collect();
        catalogs.sort_by(|a, b| {
            (a.1.layer_rank(), &a.0.artifact_id, &a.0.version).cmp(&(
                b.1.layer_rank(),
                &b.0.artifact_id,
                &b.0.version,
            ))
        });
        catalogs
    };
    let catalogs = decoded(artifacts);
    let installed = decoded(base);
    let required = installed
        .iter()
        .chain(&catalogs)
        .any(|(_, root)| !root.required_locales.is_empty());
    if catalogs.is_empty() && !required {
        return Vec::new();
    }
    let declared = declared_targets(artifacts.iter());
    let mut findings = missing_labels(&declared, &installed, &catalogs);
    lint_lexicon(&installed, &catalogs, &mut findings);
    let mut owners: BTreeMap<(u8, &LabelTarget, String), &str> = BTreeMap::new();
    for (artifact, root) in &catalogs {
        let visible = declared_targets(views.known(artifact).pool().iter().copied());
        for (index, entry) in root.entries.iter().enumerate() {
            let key = entry.target.key();
            if !matches!(entry.target, LabelTarget::UiString { .. })
                && !visible.contains(&entry.target)
            {
                findings.push(finding(
                    UNKNOWN_TARGET,
                    format!(
                        "no visible definition in the artifact set or the installed base declares {key}"
                    ),
                    format!("/payload/entries/{index}/target"),
                    artifact,
                ));
            }
            for tag in entry.label.0.keys() {
                let slot = (root.layer_rank(), &entry.target, tag.to_ascii_lowercase());
                match owners.get(&slot) {
                    Some(owner) if *owner != artifact.artifact_id => findings.push(finding(
                        CONFLICTING_LABEL,
                        format!("{owner} already labels {key} in {tag}; one candidate layer labels a target once per locale"),
                        format!("/payload/entries/{index}/label/{}", escape_pointer(tag)),
                        artifact,
                    )),
                    Some(_) => {}
                    None => {
                        owners.insert(slot, &artifact.artifact_id);
                    }
                }
            }
        }
    }
    findings
}

fn normalized_alias(alias: &str) -> String {
    let folded: String = norn_canonical::nfc(alias)
        .to_lowercase()
        .chars()
        .filter_map(|c| {
            Some(match c {
                '\u{064b}'..='\u{065f}' | '\u{0670}' => return None,
                'أ' | 'إ' | 'آ' => 'ا',
                'ة' => 'ه',
                'ى' => 'ي',
                _ => c,
            })
        })
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn lint_lexicon(
    installed: &[(&ArtifactEnvelope, LabelCatalogRoot)],
    catalogs: &[(&ArtifactEnvelope, LabelCatalogRoot)],
    findings: &mut Vec<Diagnostic>,
) {
    let mut ordered: Vec<_> = installed
        .iter()
        .chain(catalogs)
        .map(|(artifact, root)| {
            (
                root.layer_rank(),
                &artifact.artifact_id,
                &artifact.version,
                root,
            )
        })
        .collect();
    ordered.sort_by(|left, right| (&left.0, left.1, left.2).cmp(&(&right.0, right.1, right.2)));
    let layers = || ordered.iter().map(|(_, _, _, root)| *root);
    if !layers().any(|root| {
        !root.glossary.is_empty() || root.entries.iter().any(|entry| !entry.aliases.is_empty())
    }) {
        return;
    }
    lint_aliases(layers(), findings);
    let glossary = norn_ir::labels::resolve_glossary(layers());
    if glossary.is_empty() {
        return;
    }
    for (target, locales) in norn_ir::labels::resolve(layers()) {
        let Some((reference_tag, reference_label)) = reference(&locales) else {
            continue;
        };
        for lock in &glossary {
            let contains = |text: &str, term: &str| {
                if lock.case_sensitive {
                    text.contains(term)
                } else {
                    text.to_lowercase().contains(&term.to_lowercase())
                }
            };
            if lock.term.trim().is_empty() || !contains(&reference_label.label, &lock.term) {
                continue;
            }
            for (tag, label) in locales.iter().filter(|(tag, _)| *tag != reference_tag) {
                let expected = match &lock.mode {
                    GlossaryMode::DoNotTranslate => Some(lock.term.as_str()),
                    GlossaryMode::Fixed { by_locale } => by_locale
                        .iter()
                        .find(|(locale, _)| locale.eq_ignore_ascii_case(tag))
                        .map(|(_, value)| value.as_str()),
                };
                if let Some(term) = expected
                    && !contains(&label.label, term)
                {
                    findings.push(lexicon_warning(
                        GLOSSARY_VIOLATION,
                        format!(
                            "{} label in {tag} is missing the locked translation {term:?}",
                            target.key()
                        ),
                    ));
                }
            }
        }
    }
}

fn lint_aliases<'a>(
    layers: impl Iterator<Item = &'a LabelCatalogRoot>,
    findings: &mut Vec<Diagnostic>,
) {
    let mut effective = BTreeMap::new();
    for entry in layers.flat_map(|layer| &layer.entries) {
        let locales = effective.entry(&entry.target).or_insert_with(BTreeMap::new);
        for tag in entry.label.0.keys() {
            locales.remove(&tag.to_ascii_lowercase());
        }
        for (tag, aliases) in &entry.aliases {
            locales.insert(tag.to_ascii_lowercase(), aliases);
        }
    }

    let mut owners = BTreeMap::new();
    for (target, locales) in effective {
        let scope = match target {
            LabelTarget::ObjectType { .. } => None,
            LabelTarget::Property { object_type, .. } => Some(object_type.as_str()),
            LabelTarget::EnumValue { .. }
            | LabelTarget::Action { .. }
            | LabelTarget::Rule { .. }
            | LabelTarget::Law { .. }
            | LabelTarget::Page { .. }
            | LabelTarget::UiString { .. } => continue,
        };
        for (tag, aliases) in locales {
            let normalized: BTreeSet<_> = aliases
                .iter()
                .map(|alias| normalized_alias(alias))
                .collect();
            for alias in normalized.into_iter().filter(|alias| !alias.is_empty()) {
                let slot = (scope, tag.clone(), alias);
                let first = *owners.entry(slot.clone()).or_insert(target);
                if first != target {
                    findings.push(lexicon_warning(
                        AMBIGUOUS_ALIAS,
                        format!(
                            "{} and {} share alias {:?} in {tag}",
                            first.key(),
                            target.key(),
                            slot.2
                        ),
                    ));
                }
            }
        }
    }
}

fn lexicon_warning(code: &str, message: String) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Warning,
        message,
        span: None,
        artifact_id: None,
        remediation: crate::RemediationHint::Suggested(
            norn_ir::DiagnosticRemediation::FixDefinition,
        ),
    }
}

/// LABEL-COVERAGE-1: for every locale an installed or candidate catalog
/// requires, list the candidate pack definitions that have no label in it after
/// layering (installed catalogs first, then candidates). Installed base
/// definitions are not re-linted. One warning per locale, on the candidate
/// catalog that requires it (or the first candidate catalog, or no artifact
/// when the set has none), naming every unlabelled candidate target.
fn missing_labels(
    declared: &BTreeSet<LabelTarget>,
    installed: &[(&ArtifactEnvelope, LabelCatalogRoot)],
    candidates: &[(&ArtifactEnvelope, LabelCatalogRoot)],
) -> Vec<Diagnostic> {
    let mut required: BTreeMap<String, Option<&ArtifactEnvelope>> = BTreeMap::new();
    for (artifact, root, candidate) in installed
        .iter()
        .map(|(a, r)| (*a, r, false))
        .chain(candidates.iter().map(|(a, r)| (*a, r, true)))
    {
        for tag in root
            .required_locales
            .iter()
            .filter(|tag| is_valid_locale_tag(tag))
        {
            let owner = required.entry(tag.to_ascii_lowercase()).or_insert(None);
            if candidate && owner.is_none() {
                *owner = Some(artifact);
            }
        }
    }
    let resolved =
        norn_ir::labels::resolve(installed.iter().chain(candidates).map(|(_, root)| root));
    required
        .into_iter()
        .filter_map(|(tag, owner)| {
            let missing: BTreeSet<String> = declared
                .iter()
                .filter(|target| {
                    !resolved.get(target).is_some_and(|locales| {
                        locales.keys().any(|key| key.eq_ignore_ascii_case(&tag))
                    })
                })
                .map(LabelTarget::key)
                .collect();
            if missing.is_empty() {
                return None;
            }
            let owner = owner.or_else(|| candidates.first().map(|(artifact, _)| *artifact));
            Some(Diagnostic {
                witness: None,
                code: DiagnosticCode::new(MISSING_LABEL),
                severity: DiagnosticSeverity::Warning,
                message: format!(
                    "{} definitions have no {tag} label: {}",
                    missing.len(),
                    missing.into_iter().collect::<Vec<_>>().join(", ")
                ),
                span: owner.map(|_| Span::pointer("/payload/requiredLocales")),
                artifact_id: owner.map(|artifact| artifact.artifact_id.clone()),
                remediation: crate::RemediationHint::Suggested(
                    norn_ir::DiagnosticRemediation::FixDefinition,
                ),
            })
        })
        .collect()
}

fn escape_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn finding(
    code: &str,
    message: String,
    pointer: String,
    artifact: &ArtifactEnvelope,
) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(
            norn_ir::DiagnosticRemediation::FixDefinition,
        ),
    }
}
