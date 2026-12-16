#![doc = " Localized labels: presentation metadata kept outside every identity digest"]
#![doc = " (LABEL-LOCALE-1)."]
#![doc = ""]
#![doc = " A `labels` artifact maps canonical definition ids (an object type, a"]
#![doc = " property, an enum value, an action, a rule, a law or a page) to"]
#![doc = " human-readable labels and descriptions per BCP 47 locale tag. Labels live in"]
#![doc = " their own artifact kind rather than in the definitions they describe, so"]
#![doc = " they cannot reach an object definition, a law, a rule, the cell model hash"]
#![doc = " or any digest computed from those: localizing never changes an artifact"]
#![doc = " hash, a model hash or evidence identity. A label catalog is itself a"]
#![doc = " governed artifact with its own hash and history."]
#![doc = ""]
#![doc = " Catalogs layer: a downstream pack (a tenant or locale pack) may add or"]
#![doc = " replace labels for upstream definitions without touching them. For one"]
#![doc = " target and locale, a candidate catalog's label replaces the installed"]
#![doc = " base's; two candidate catalogs in the same layer that label the same target and locale"]
#![doc = " are refused (`norn-checker`), never resolved by order."]
use crate::i18n::LocaleText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[doc = " The canonical definition a label describes, by its language-neutral id."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum LabelTarget {
    #[doc = " An object type or interface, by qualified name (`sales.Invoice`)."]
    ObjectType { object_type: String },
    #[doc = " A property of an object type or interface."]
    Property {
        object_type: String,
        property: String,
    },
    #[doc = " One declared value of an `enum` property (inline or through `ref`)."]
    EnumValue {
        object_type: String,
        property: String,
        value: String,
    },
    #[doc = " An action, by `actionId`."]
    Action { action_id: String },
    #[doc = " A rule, by `ruleId`."]
    Rule { rule_id: String },
    #[doc = " A law, by `id`."]
    Law { law_id: String },
    #[doc = " A page of a widget UX contract."]
    Page { widget_id: String, page_id: String },
    #[doc = " A UI string declared inline in this catalog."]
    UiString {
        namespace: String,
        content_hash: String,
    },
}

impl LabelTarget {
    #[doc = " A stable lookup key for the target, e.g. `property:sales.Invoice.total`"]
    #[doc = " or `enumValue:sales.Invoice.status=draft`. Property ids contain no `.`"]
    #[doc = " and the enum value comes last, so the key splits back unambiguously."]
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::ObjectType { object_type } => format!("objectType:{object_type}"),
            Self::Property {
                object_type,
                property,
            } => format!("property:{object_type}.{property}"),
            Self::EnumValue {
                object_type,
                property,
                value,
            } => format!("enumValue:{object_type}.{property}={value}"),
            Self::Action { action_id } => format!("action:{action_id}"),
            Self::Rule { rule_id } => format!("rule:{rule_id}"),
            Self::Law { law_id } => format!("law:{law_id}"),
            Self::Page { widget_id, page_id } => format!("page:{widget_id}/{page_id}"),
            Self::UiString {
                namespace,
                content_hash,
            } => format!("uiString:{namespace}/{content_hash}"),
        }
    }
}

#[doc = " Review state of one locale's label and description."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LabelReview {
    #[doc = " Proposed (for example machine-translated) and not yet reviewed by a"]
    #[doc = " person. Rendered, but listed for review."]
    NeedsReview,
    #[doc = " Reviewed by a person. The default when a locale has no review entry."]
    Reviewed,
}

#[doc = " Locale-specific cardinal plural forms."]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluralForms {
    #[doc = " Forms for the zero, one, and two plural categories."]
    #[serde(flatten)]
    pub numbered: NumberedPluralForms,
    #[doc = " Forms for the few, many, and other plural categories."]
    #[serde(flatten)]
    pub remaining: OtherPluralForms,
}

#[doc = " Forms for the few, many, and other plural categories."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtherPluralForms {
    #[doc = " The `few` plural category."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub few: Option<String>,
    #[doc = " The `many` plural category."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub many: Option<String>,
    #[doc = " The `other` plural category."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

#[doc = " Forms for the zero, one, and two plural categories."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NumberedPluralForms {
    #[doc = " The `zero` plural category."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero: Option<String>,
    #[doc = " The `one` plural category."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one: Option<String>,
    #[doc = " The `two` plural category."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub two: Option<String>,
}

#[doc = " How a glossary term is rendered across locales."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum GlossaryMode {
    #[doc = " Keep the reference term in all translations."]
    DoNotTranslate,
    #[doc = " Use the specified translation in each listed locale."]
    Fixed {
        #[doc = " Locked translations by locale tag."]
        by_locale: BTreeMap<String, String>,
    },
}

#[doc = " A term whose rendering is locked."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GlossaryLock {
    #[doc = " The term in the reference label."]
    pub term: String,
    #[doc = " The rule applied to translations."]
    pub mode: GlossaryMode,
    #[doc = " Whether matching distinguishes letter case."]
    #[serde(default)]
    pub case_sensitive: bool,
}

#[doc = " Labels for one target."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LabelEntry {
    #[doc = " The labelled definition."]
    pub target: LabelTarget,
    #[doc = " Short human-readable name per BCP 47 tag; at least one, none blank."]
    pub label: LocaleText,
    #[doc = " Longer human-readable description per BCP 47 tag."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<LocaleText>,
    #[doc = " Review state per BCP 47 tag; a tag that is not listed is reviewed."]
    #[doc = " Every listed tag must have a label."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub review: BTreeMap<String, LabelReview>,
    #[doc = " Alternative names per locale."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aliases: BTreeMap<String, Vec<String>>,
    #[doc = " Cardinal plural forms per locale."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plural: BTreeMap<String, PluralForms>,
}

crate::members::ir_types! {
    #[doc = " The strict payload of a `labels` artifact."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct LabelCatalogRoot {
        #[doc = " The form selector; always `0.1`."]
        pub labels_version: crate::IrVersion01,
        #[doc = " One entry per target, each target at most once."]
        pub entries: Vec<LabelEntry>,
        #[doc = " The locales this layer serves (a tenant's or a locale pack's): every"]
        #[doc = " definition the artifact set and the installed base declare should"]
        #[doc = " have a label in each. Missing ones are listed by a warning"]
        #[doc = " (`labels.lint.missing_label`), never refused. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub required_locales: Vec<String>,
        #[doc = " Locked glossary terms contributed by this layer."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub glossary: Vec<GlossaryLock>,
        #[doc = " Reserved versioned extension slots, as on other artifact roots."]
        opt pub extensions: crate::JsonObject,
    }
}

impl LabelCatalogRoot {
    #[doc = " Precedence shared by label admission and presentation. Legacy catalogs are base."]
    #[must_use]
    pub fn layer_rank(&self) -> u8 {
        if let Some(ext) = &self.extensions
            && let Some(crate::JsonValue::Object(meta)) = ext.get("norn.v2/1.0.0")
            && let Some(crate::JsonValue::String(layer)) = meta.get("layer")
        {
            return match layer.as_str() {
                "tenant" => 2,
                "industry" => 1,
                _ => 0,
            };
        }
        0
    }
}

#[doc = " Whether `tag` is a well-formed BCP 47 language tag (RFC 5646 syntax, not"]
#[doc = " registry membership). The same rule the law and question wording use."]
#[must_use]
pub fn is_valid_locale_tag(tag: &str) -> bool {
    const IRREGULAR: &[&str] = &[
        "en-gb-oed",
        "i-ami",
        "i-bnn",
        "i-default",
        "i-enochian",
        "i-hak",
        "i-klingon",
        "i-lux",
        "i-mingo",
        "i-navajo",
        "i-pwn",
        "i-tao",
        "i-tay",
        "i-tsu",
        "sgn-be-fr",
        "sgn-be-nl",
        "sgn-ch-de",
    ];
    let lower = tag.to_ascii_lowercase();
    if IRREGULAR.contains(&lower.as_str()) {
        return true;
    }
    let mut parts = lower.split('-').peekable();
    let Some(language) = parts.next() else {
        return false;
    };
    let alnum =
        |s: &str| !s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_alphanumeric());
    let alpha = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    if language == "x" {
        return parts.peek().is_some() && parts.all(alnum);
    }
    if !(2..=8).contains(&language.len()) || !alpha(language) {
        return false;
    }
    if language.len() <= 3 {
        for _ in 0..3 {
            if parts.peek().is_some_and(|s| s.len() == 3 && alpha(s)) {
                parts.next();
            } else {
                break;
            }
        }
    }
    if parts.peek().is_some_and(|s| s.len() == 4 && alpha(s)) {
        parts.next();
    }
    if parts.peek().is_some_and(|s| {
        (s.len() == 2 && alpha(s)) || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
    }) {
        parts.next();
    }
    let mut variants = std::collections::BTreeSet::new();
    while parts.peek().is_some_and(|s| {
        alnum(s) && (s.len() >= 5 || (s.len() == 4 && s.starts_with(|c: char| c.is_ascii_digit())))
    }) {
        if !variants.insert(parts.next()) {
            return false;
        }
    }
    let mut extensions = std::collections::BTreeSet::new();
    while let Some(singleton) = parts.next() {
        if singleton == "x" {
            return parts.peek().is_some() && parts.all(alnum);
        }
        if singleton.len() != 1 || !alnum(singleton) || !extensions.insert(singleton) {
            return false;
        }
        let mut has_subtag = false;
        while parts.peek().is_some_and(|s| s.len() >= 2 && alnum(s)) {
            parts.next();
            has_subtag = true;
        }
        if !has_subtag {
            return false;
        }
    }
    true
}

#[doc = " One locale's resolved label for one target."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLabel {
    #[doc = " The label text."]
    pub label: String,
    #[doc = " The description, when the winning layer gives one for this locale."]
    pub description: Option<String>,
    #[doc = " The winning layer's review state for this locale."]
    pub review: LabelReview,
    #[doc = " The winning layer's aliases for this locale."]
    pub aliases: Vec<String>,
    #[doc = " The winning layer's plural forms for this locale."]
    pub plural: Option<PluralForms>,
}

#[doc = " Resolved labels: target → locale tag → label."]
pub type ResolvedLabels = BTreeMap<LabelTarget, BTreeMap<String, ResolvedLabel>>;

#[doc = " Resolve layered catalogs, lowest precedence first (the installed base,"]
#[doc = " then each downstream layer). For one target and locale (compared ignoring"]
#[doc = " case), the last layer that labels it supplies the label, description and"]
#[doc = " review state, aliases and plural forms together; a locale no later layer labels keeps its earlier"]
#[doc = " label, so layering never drops a locale. Within one layer, admission"]
#[doc = " refuses a target that is labelled twice in one locale."]
#[must_use]
pub fn resolve<'a>(layers: impl IntoIterator<Item = &'a LabelCatalogRoot>) -> ResolvedLabels {
    let mut resolved = ResolvedLabels::new();
    for layer in layers {
        for entry in &layer.entries {
            let locales = resolved.entry(entry.target.clone()).or_default();
            for (tag, label) in &entry.label.0 {
                locales.retain(|existing, _| !existing.eq_ignore_ascii_case(tag));
                let description = entry.description.as_ref().and_then(|text| {
                    text.0
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(tag))
                        .map(|(_, value)| value.clone())
                });
                let review = entry
                    .review
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(tag))
                    .map_or(LabelReview::Reviewed, |(_, review)| *review);
                locales.insert(
                    tag.clone(),
                    ResolvedLabel {
                        label: label.clone(),
                        description,
                        review,
                        aliases: lookup_locale(&entry.aliases, tag)
                            .cloned()
                            .unwrap_or_default(),
                        plural: lookup_locale(&entry.plural, tag).cloned(),
                    },
                );
            }
        }
    }
    resolved
}

fn lookup_locale<'a, T>(map: &'a BTreeMap<String, T>, tag: &str) -> Option<&'a T> {
    map.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(tag))
        .map(|(_, value)| value)
}

#[doc = " Union glossary terms in lexical order, with the last layer winning by term."]
#[must_use]
pub fn resolve_glossary<'a>(
    layers: impl IntoIterator<Item = &'a LabelCatalogRoot>,
) -> Vec<GlossaryLock> {
    let locks: BTreeMap<_, _> = layers
        .into_iter()
        .flat_map(|layer| &layer.glossary)
        .map(|lock| (lock.term.as_str(), lock))
        .collect();
    locks.into_values().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::PrintableGenerator;
    use hegel::TestCase;
    use hegel::generators::{self as gs, Generator};
    const LOCALES: [&str; 6] = ["en", "EN", "ar", "ar-EG", "AR-eg", "fr"];
    fn target(tc: &TestCase) -> LabelTarget {
        let object_type = || tc.draw(gs::from_regex("[a-z]{1,3}\\.[A-Z][a-z]{0,3}"));
        match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => LabelTarget::ObjectType {
                object_type: object_type(),
            },
            1 => LabelTarget::Property {
                object_type: object_type(),
                property: tc.draw(gs::from_regex("[a-z]{1,4}")),
            },
            _ => LabelTarget::Action {
                action_id: tc.draw(gs::from_regex("[a-z.]{1,6}")),
            },
        }
    }
    fn locale() -> impl PrintableGenerator<String> {
        gs::sampled_from(&LOCALES[..]).map(String::from)
    }
    fn layer(tc: &TestCase) -> LabelCatalogRoot {
        let count = tc.draw(gs::integers::<usize>().max_value(5));
        let entries = (0..count)
            .map(|_| LabelEntry {
                target: target(tc),
                label: LocaleText(
                    tc.draw(
                        gs::btree_maps(locale(), gs::from_regex("[a-zء-ي]{1,6}"))
                            .min_size(1)
                            .max_size(3),
                    ),
                ),
                description: None,
                review: tc
                    .draw(gs::btree_maps(locale(), gs::just(LabelReview::NeedsReview)).max_size(1)),
                aliases: BTreeMap::new(),
                plural: BTreeMap::new(),
            })
            .collect();
        LabelCatalogRoot {
            labels_version: crate::IrVersion01::V0_1,
            entries,
            required_locales: Vec::new(),
            glossary: Vec::new(),
            extensions: None,
        }
    }
    #[test]
    fn later_layers_win_per_locale_and_no_locale_is_lost() {
        crate::assert_hegel(256, |tc| {
            let count = tc.draw(gs::integers::<usize>().max_value(3));
            let layers: Vec<LabelCatalogRoot> = (0..count).map(|_| layer(&tc)).collect();
            let resolved = resolve(&layers);
            let mut expected = BTreeMap::new();
            for entry in layers.iter().flat_map(|layer| &layer.entries) {
                for (tag, label) in &entry.label.0 {
                    expected.insert((&entry.target, tag.to_ascii_lowercase()), label);
                }
            }
            for ((target, tag), label) in expected {
                let mut locales = resolved.get(target).into_iter().flatten();
                let won = locales.find(|(k, _)| k.eq_ignore_ascii_case(&tag));
                assert_eq!(
                    won.map(|(_, won)| &won.label),
                    Some(label),
                    "{target:?} {tag}"
                );
            }
            for locales in resolved.values() {
                let mut seen = std::collections::BTreeSet::new();
                assert!(locales.keys().all(|k| seen.insert(k.to_ascii_lowercase())));
            }
        });
    }
}
