#![doc = " `Norn.lexicon`: layered (`base | industry | tenant`) localized label"]
#![doc = " catalogs (`LEXICON-1`) lowered directly to canonical [`norn_ir::LabelEntry`]"]
#![doc = " and [`norn_ir::GlossaryLock`] declarations, and emitted by `envelope.rs` as"]
#![doc = " `ArtifactKind::Labels` (`kind: \"labels\"`, `labelsVersion: \"0.1\"`)."]

use std::collections::BTreeMap;

use norn_ir::labels::{NumberedPluralForms, OtherPluralForms};
use norn_ir::v2::proof::OriginMap;
use norn_ir::{
    GlossaryLock, GlossaryMode, LabelEntry, LabelReview, LabelTarget, LocaleText, PluralForms,
};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Declared, is_version, name_error};
use super::model::{DomainDecl, LexiconDecl, LexiconLayer};
use super::syntax::{Record, Scope, is_dotted_id, is_member_id, is_object_type_name};
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const DEFAULT_VERSION: &str = "0.1.0";
const SPEC_MEMBERS: [&str; 10] = [
    "id",
    "title",
    "version",
    "layer",
    "requiredLocales",
    "reviewStatus",
    "needsReview",
    "entries",
    "uiStrings",
    "glossary",
];
const ENTRY_MEMBERS: [&str; 7] = [
    "target",
    "label",
    "description",
    "review",
    "reviewStatus",
    "aliases",
    "plural",
];
const UI_STRING_MEMBERS: [&str; 8] = [
    "namespace",
    "contentHash",
    "label",
    "description",
    "review",
    "reviewStatus",
    "aliases",
    "plural",
];
const PLURAL_MEMBERS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];
const GLOSSARY_MEMBERS: [&str; 3] = ["term", "mode", "caseSensitive"];

#[doc = " Lowers `Norn.lexicon(spec)` or `Norn.lexicon(domain, spec)` bound to `binding`."]
pub(super) fn lexicon(
    scope: &Scope,
    domain: Option<&DomainDecl>,
    binding: &str,
    spec: P<Node>,
    origins: &mut OriginMap,
) -> Result<Declared, CompileError> {
    origins
        .spans
        .insert(scope.origin_key(binding, ""), scope.span(spec));
    let record = scope.record(spec, &SPEC_MEMBERS, &["id"])?;
    let id = lexicon_id(scope, domain, record.require("id")?)?;
    let title = match record.get("title") {
        Some(node) => norn_canonical::nfc(scope.string(node)?),
        None => id.clone(),
    };
    let version = match record.get("version") {
        Some(node) => {
            let text = scope.string(node)?;
            if !is_version(text) {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    "expected a MAJOR.MINOR.PATCH version",
                    node,
                ));
            }
            text.to_owned()
        }
        None => domain.map_or_else(|| DEFAULT_VERSION.to_owned(), |d| d.version.clone()),
    };
    let layer = match record.get("layer") {
        Some(node) => parse_layer(scope, node)?,
        None => LexiconLayer::Base,
    };
    let required_locales = match record.get("requiredLocales") {
        Some(node) => string_list(scope, node)?,
        None => Vec::new(),
    };
    let default_review = match record.get("reviewStatus") {
        Some(node) => Some(parse_review(scope, node)?),
        None => None,
    };
    let needs_review = match record.get("needsReview") {
        Some(node) => string_list(scope, node)?,
        None => Vec::new(),
    };
    let mut entries = Vec::new();
    if let Some(node) = record.get("entries") {
        for item in scope.list(node)? {
            entries.push(parse_entry(scope, item, default_review, &needs_review)?);
        }
    }
    if let Some(node) = record.get("uiStrings") {
        for item in scope.list(node)? {
            entries.push(parse_ui_string(scope, item, default_review, &needs_review)?);
        }
    }
    let glossary = match record.get("glossary") {
        Some(node) => parse_glossary(scope, node)?,
        None => Vec::new(),
    };
    let decl = LexiconDecl {
        id: id.clone(),
        title,
        version,
        layer,
        entries,
        required_locales,
        glossary,
    };
    Ok(Declared {
        kind: DefinitionKind::Lexicon,
        id,
        payload: Payload::Lexicon(Box::new(decl)),
        cores: Vec::new(),
    })
}

fn lexicon_id(
    scope: &Scope,
    domain: Option<&DomainDecl>,
    node: P<Node>,
) -> Result<String, CompileError> {
    let raw = scope.string(node)?;
    let stripped = raw.strip_suffix(".labels").unwrap_or(raw);
    match domain {
        Some(domain) if !stripped.contains('.') => {
            if is_member_id(stripped) {
                Ok(format!("{}.{stripped}", domain.namespace))
            } else {
                Err(name_error(node, raw))
            }
        }
        Some(domain)
            if !stripped
                .strip_prefix(&domain.namespace)
                .is_some_and(|suffix| suffix.starts_with('.')) =>
        {
            Err(name_error(node, raw))
        }
        Some(_) | None => {
            if is_dotted_id(stripped, 2) {
                Ok(stripped.to_owned())
            } else {
                Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!("{raw:?} must be a dotted lexicon id such as \"sales.lexicon\""),
                    node,
                ))
            }
        }
    }
}

fn parse_layer(scope: &Scope, node: P<Node>) -> Result<LexiconLayer, CompileError> {
    match scope.string(node)? {
        "base" => Ok(LexiconLayer::Base),
        "industry" => Ok(LexiconLayer::Industry),
        "tenant" => Ok(LexiconLayer::Tenant),
        other => Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!("lexicon layer {other:?} must be base, industry or tenant"),
            node,
        )),
    }
}

fn parse_review(scope: &Scope, node: P<Node>) -> Result<LabelReview, CompileError> {
    match scope.string(node)? {
        "needs_review" => Ok(LabelReview::NeedsReview),
        "reviewed" => Ok(LabelReview::Reviewed),
        other => Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!("reviewStatus {other:?} must be needs_review or reviewed"),
            node,
        )),
    }
}

fn parse_entry(
    scope: &Scope,
    node: P<Node>,
    default_review: Option<LabelReview>,
    needs_review: &[String],
) -> Result<LabelEntry, CompileError> {
    let record = scope.record(node, &ENTRY_MEMBERS, &["target", "label"])?;
    let target = parse_target(scope, record.require("target")?)?;
    build_label_entry(scope, target, &record, default_review, needs_review)
}

fn parse_ui_string(
    scope: &Scope,
    node: P<Node>,
    default_review: Option<LabelReview>,
    needs_review: &[String],
) -> Result<LabelEntry, CompileError> {
    let record = scope.record(
        node,
        &UI_STRING_MEMBERS,
        &["namespace", "contentHash", "label"],
    )?;
    let target = LabelTarget::UiString {
        namespace: norn_canonical::nfc(scope.string(record.require("namespace")?)?),
        content_hash: norn_canonical::nfc(scope.string(record.require("contentHash")?)?),
    };
    build_label_entry(scope, target, &record, default_review, needs_review)
}

fn build_label_entry(
    scope: &Scope,
    target: LabelTarget,
    record: &Record,
    default_review: Option<LabelReview>,
    needs_review: &[String],
) -> Result<LabelEntry, CompileError> {
    let label = parse_locale_text(scope, record.require("label")?)?;
    let description = match record.get("description") {
        Some(node) => Some(parse_locale_text(scope, node)?),
        None => None,
    };
    let entry_review_status = match record.get("reviewStatus") {
        Some(node) => Some(parse_review(scope, node)?),
        None => default_review,
    };
    let mut review = BTreeMap::new();
    if entry_review_status == Some(LabelReview::NeedsReview) {
        for tag in label.0.keys() {
            review.insert(tag.clone(), LabelReview::NeedsReview);
        }
    }
    for tag in needs_review {
        if let Some(matched) = label.0.keys().find(|k| k.eq_ignore_ascii_case(tag)) {
            review.insert(matched.clone(), LabelReview::NeedsReview);
        }
    }
    if let Some(node) = record.get("review") {
        for (tag, value, _) in scope.entries(node)? {
            let status = parse_review(scope, value)?;
            let canonical = label
                .0
                .keys()
                .find(|key| key.eq_ignore_ascii_case(tag))
                .map_or(tag, String::as_str);
            review.insert(canonical.to_owned(), status);
        }
    }
    let aliases = match record.get("aliases") {
        Some(node) => parse_aliases(scope, node)?,
        None => BTreeMap::new(),
    };
    let plural = match record.get("plural") {
        Some(node) => parse_plural(scope, node)?,
        None => BTreeMap::new(),
    };
    Ok(LabelEntry {
        target,
        label,
        description,
        review,
        aliases,
        plural,
    })
}

fn parse_target(scope: &Scope, node: P<Node>) -> Result<LabelTarget, CompileError> {
    let raw_entries = scope.entries(node)?;
    let kind_node = raw_entries
        .iter()
        .find(|(name, _, _)| *name == "kind")
        .map(|(_, value, _)| *value)
        .ok_or_else(|| CompileError::new("NORN-V2-LITERAL", "missing member kind", node))?;
    match scope.string(kind_node)? {
        "objectType" => {
            let rec = scope.record(node, &["kind", "objectType"], &["kind", "objectType"])?;
            let ot_node = rec.require("objectType")?;
            let object_type = scope.string(ot_node)?;
            if !is_object_type_name(object_type) {
                return Err(name_error(ot_node, object_type));
            }
            Ok(LabelTarget::ObjectType {
                object_type: object_type.to_owned(),
            })
        }
        "property" => {
            let rec = scope.record(
                node,
                &["kind", "objectType", "property"],
                &["kind", "objectType", "property"],
            )?;
            let ot_node = rec.require("objectType")?;
            let object_type = scope.string(ot_node)?;
            if !is_object_type_name(object_type) {
                return Err(name_error(ot_node, object_type));
            }
            let property = scope.string(rec.require("property")?)?.to_owned();
            Ok(LabelTarget::Property {
                object_type: object_type.to_owned(),
                property,
            })
        }
        "enumValue" => {
            let rec = scope.record(
                node,
                &["kind", "objectType", "property", "value"],
                &["kind", "objectType", "property", "value"],
            )?;
            let ot_node = rec.require("objectType")?;
            let object_type = scope.string(ot_node)?;
            if !is_object_type_name(object_type) {
                return Err(name_error(ot_node, object_type));
            }
            Ok(LabelTarget::EnumValue {
                object_type: object_type.to_owned(),
                property: scope.string(rec.require("property")?)?.to_owned(),
                value: scope.string(rec.require("value")?)?.to_owned(),
            })
        }
        "action" => {
            let rec = scope.record(node, &["kind", "actionId"], &["kind", "actionId"])?;
            Ok(LabelTarget::Action {
                action_id: scope.string(rec.require("actionId")?)?.to_owned(),
            })
        }
        "rule" => {
            let rec = scope.record(node, &["kind", "ruleId"], &["kind", "ruleId"])?;
            Ok(LabelTarget::Rule {
                rule_id: scope.string(rec.require("ruleId")?)?.to_owned(),
            })
        }
        "law" => {
            let rec = scope.record(node, &["kind", "lawId"], &["kind", "lawId"])?;
            Ok(LabelTarget::Law {
                law_id: scope.string(rec.require("lawId")?)?.to_owned(),
            })
        }
        "page" => {
            let rec = scope.record(
                node,
                &["kind", "widgetId", "pageId"],
                &["kind", "widgetId", "pageId"],
            )?;
            Ok(LabelTarget::Page {
                widget_id: scope.string(rec.require("widgetId")?)?.to_owned(),
                page_id: scope.string(rec.require("pageId")?)?.to_owned(),
            })
        }
        "uiString" => {
            let rec = scope.record(
                node,
                &["kind", "namespace", "contentHash"],
                &["kind", "namespace", "contentHash"],
            )?;
            Ok(LabelTarget::UiString {
                namespace: norn_canonical::nfc(scope.string(rec.require("namespace")?)?),
                content_hash: norn_canonical::nfc(scope.string(rec.require("contentHash")?)?),
            })
        }
        other => Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!("unknown label target kind {other:?}"),
            kind_node,
        )),
    }
}

fn parse_locale_text(scope: &Scope, node: P<Node>) -> Result<LocaleText, CompileError> {
    let mut map = BTreeMap::new();
    for (tag, value, _) in scope.entries(node)? {
        map.insert(tag.to_owned(), norn_canonical::nfc(scope.string(value)?));
    }
    Ok(LocaleText(map))
}

fn parse_aliases(
    scope: &Scope,
    node: P<Node>,
) -> Result<BTreeMap<String, Vec<String>>, CompileError> {
    let mut map = BTreeMap::new();
    for (tag, value, _) in scope.entries(node)? {
        let mut items = Vec::new();
        for item in scope.list(value)? {
            items.push(norn_canonical::nfc(scope.string(item)?));
        }
        map.insert(tag.to_owned(), items);
    }
    Ok(map)
}

fn parse_plural(
    scope: &Scope,
    node: P<Node>,
) -> Result<BTreeMap<String, PluralForms>, CompileError> {
    let mut map = BTreeMap::new();
    for (tag, value, _) in scope.entries(node)? {
        let record = scope.record(value, &PLURAL_MEMBERS, &[])?;
        let opt = |key: &str| -> Result<Option<String>, CompileError> {
            match record.get(key) {
                Some(form) => Ok(Some(norn_canonical::nfc(scope.string(form)?))),
                None => Ok(None),
            }
        };
        map.insert(
            tag.to_owned(),
            PluralForms {
                numbered: NumberedPluralForms {
                    zero: opt("zero")?,
                    one: opt("one")?,
                    two: opt("two")?,
                },
                remaining: OtherPluralForms {
                    few: opt("few")?,
                    many: opt("many")?,
                    other: opt("other")?,
                },
            },
        );
    }
    Ok(map)
}

fn parse_glossary(scope: &Scope, node: P<Node>) -> Result<Vec<GlossaryLock>, CompileError> {
    scope
        .list(node)?
        .into_iter()
        .map(|item| parse_glossary_lock(scope, item))
        .collect()
}

fn parse_glossary_lock(scope: &Scope, item: P<Node>) -> Result<GlossaryLock, CompileError> {
    let record = scope.record(item, &GLOSSARY_MEMBERS, &["term", "mode"])?;
    let term = norn_canonical::nfc(scope.string(record.require("term")?)?);
    let case_sensitive = match record.get("caseSensitive") {
        Some(flag) => scope.boolean(flag)?,
        None => false,
    };
    let mode_node = record.require("mode")?;
    let mode_entries = scope.entries(mode_node)?;
    let kind_node = mode_entries
        .iter()
        .find(|(name, _, _)| *name == "kind")
        .map(|(_, value, _)| *value)
        .ok_or_else(|| CompileError::new("NORN-V2-LITERAL", "missing member kind", mode_node))?;
    let mode = match scope.string(kind_node)? {
        "do_not_translate" | "DoNotTranslate" => {
            let _record = scope.record(mode_node, &["kind"], &["kind"])?;
            GlossaryMode::DoNotTranslate
        }
        "fixed" | "Fixed" => {
            let rec = scope.record(mode_node, &["kind", "byLocale"], &["kind", "byLocale"])?;
            let by_locale = parse_locale_text(scope, rec.require("byLocale")?)?.0;
            GlossaryMode::Fixed { by_locale }
        }
        other => {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("glossary mode {other:?} must be do_not_translate or fixed"),
                kind_node,
            ));
        }
    };
    Ok(GlossaryLock {
        term,
        mode,
        case_sensitive,
    })
}

fn string_list(scope: &Scope, node: P<Node>) -> Result<Vec<String>, CompileError> {
    scope
        .list(node)?
        .into_iter()
        .map(|item| scope.string(item).map(str::to_owned))
        .collect()
}

#[doc = " Lowers a compiled [`LexiconDecl`] into a canonical `labels` (`labelsVersion: \"0.1\"`)"]
#[doc = " JSON payload carrying layer precedence in the `norn.v2/1.0.0` extension slot."]
pub(super) fn lexicon_payload(lexicon: &LexiconDecl) -> Result<serde_json::Value, String> {
    let mut layer_meta = norn_ir::JsonObject::new();
    layer_meta.insert(
        "layer".to_owned(),
        norn_ir::JsonValue::String(lexicon.layer.as_str().to_owned()),
    );
    let mut extensions = norn_ir::JsonObject::new();
    extensions.insert(
        super::EXTENSION_KEY.to_owned(),
        norn_ir::JsonValue::Object(layer_meta),
    );
    let root = norn_ir::LabelCatalogRoot {
        labels_version: norn_ir::IrVersion01::V0_1,
        entries: lexicon.entries.clone(),
        required_locales: lexicon.required_locales.clone(),
        glossary: lexicon.glossary.clone(),
        extensions: Some(extensions),
    };
    serde_json::to_value(&root).map_err(|err| err.to_string())
}
