//! MAP-EXPLAIN-1 / SEC-QUARANTINE-1 quarantine outcomes and allowlisted refusal explanations.

use crate::CellError;
use norn_ir::RuntimeValue;

/// What processing one captured source row did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingOutcome {
    /// Its canonical objects were committed now.
    Landed,
    /// It was already consumed (the same source event, captured before).
    AlreadyLanded,
    /// It stays in the inbox as quarantined evidence, for these reasons
    /// (mapping diagnostics, or the cell's refusal), each explained.
    Quarantined(Vec<QuarantineReason>),
}

/// Nonconforming source field diagnostic attached to a [`QuarantineReason`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuarantineFieldMismatch {
    /// The nonconforming source field name, when present.
    pub field: Option<String>,
    /// The value that field held, as canonical JSON text.
    pub value: Option<String>,
    /// The field's declared type, in words.
    pub expected: Option<String>,
}

/// MAP-EXPLAIN-1: why a captured row is quarantined, in structure a client
/// acts on without parsing a message: the stable code, the mapping rule
/// (map) that refused it and, when a source field does not conform to its
/// declared type, that field, the value it held and the declared type.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuarantineReason {
    /// The stable code (`mapping.runtime.*`, `core.boundary.*`).
    pub code: String,
    /// The map (mapping rule) that refused the row, when a map did.
    pub map: Option<String>,
    /// Nonconforming source field, value, and declared type, when present.
    pub field_mismatch: Option<QuarantineFieldMismatch>,
    /// The refusal in words.
    pub reason: String,
    /// SEC-QUARANTINE-1: the cell refusal's own text, bounded, for a trusted
    /// operator surface only (the dev `--load` report). It can name a stored
    /// subject's live type or values, so no route answers it.
    pub detail: Option<String>,
}

impl QuarantineReason {
    /// A reason with only a code and words (a cell refusal or finding).
    #[must_use]
    pub fn coded(code: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            map: None,
            field_mismatch: None,
            reason: reason.into(),
            detail: None,
        }
    }

    /// The nonconforming source field, when present.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        self.field_mismatch
            .as_ref()
            .and_then(|mismatch| mismatch.field.as_deref())
    }

    /// The value the nonconforming source field held, when present.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.field_mismatch
            .as_ref()
            .and_then(|mismatch| mismatch.value.as_deref())
    }

    /// The declared type expected for the nonconforming source field, when present.
    #[must_use]
    pub fn expected(&self) -> Option<&str> {
        self.field_mismatch
            .as_ref()
            .and_then(|mismatch| mismatch.expected.as_deref())
    }

    /// A commit the cell refused, as an allowlisted code and fixed words
    /// (SEC-QUARANTINE-1): never the refusal's own text.
    #[must_use]
    pub fn refused(error: &CellError) -> Self {
        let code = refusal_code(error);
        let words = refusal_words(&code);
        Self {
            detail: Some(crate::mapping_bundle::bounded_text(&error.to_string())),
            ..Self::coded(code, words)
        }
    }

    /// The reason a retained mapping diagnostic records (MAP-EXPLAIN-1
    /// fields when the bundle retained them; the code and message always).
    pub(super) fn of_diagnostic(diagnostic: &RuntimeValue) -> Self {
        let text = |key: &str| {
            diagnostic
                .get(key)
                .and_then(RuntimeValue::as_str)
                .map(crate::mapping_bundle::bounded_text)
        };
        let (field, value, expected) = (text("field"), text("value"), text("expected"));
        let field_mismatch = (field.is_some() || value.is_some() || expected.is_some()).then_some(
            QuarantineFieldMismatch {
                field,
                value,
                expected,
            },
        );
        Self {
            code: text("code").unwrap_or_else(|| "mapping.refused".to_owned()),
            map: text("map"),
            field_mismatch,
            reason: text("reason")
                .or_else(|| text("message"))
                .unwrap_or_default(),
            detail: None,
        }
    }
}

impl MappingOutcome {
    /// The stable codes of a quarantined row, sorted and unique; none otherwise.
    #[must_use]
    pub fn codes(&self) -> Vec<String> {
        let Self::Quarantined(reasons) = self else {
            return Vec::new();
        };
        let mut codes: Vec<String> = reasons.iter().map(|r| r.code.clone()).collect();
        codes.sort();
        codes.dedup();
        codes
    }
}

/// The generic reason of a mapping refusal whose error names no code.
const MAPPING_REFUSED: &str = "core.boundary.mapping_refused";

/// SEC-QUARANTINE-1: the codes and words a load may answer for a commit the
/// cell refused. A refusal's own text can name a stored subject's live type
/// or values, which a caller allowed only to sync sources may not read, so
/// the answer is this fixed allowlist, never the refusal's text; the
/// quarantined row keeps its evidence for an operator who can read it.
const KNOWN_REFUSALS: &[(&str, &str)] = &[
    (
        "core.boundary.bundle_mismatch",
        "the retained mapping evidence no longer matches its pinned definitions",
    ),
    (
        "core.boundary.import_finding",
        "the source event is disputed; review it before it maps",
    ),
    (
        "core.boundary.unsupported_mapping_profile",
        "this row is outside the mapping profile the cell applies",
    ),
    (
        MAPPING_REFUSED,
        "the cell refused the mapped change; an operator who can read the affected objects can review the quarantined row",
    ),
];

/// Extract the leading dotted refusal code from `error` (ASCII lowercase/digit/underscore
/// identifiers); otherwise [`MAPPING_REFUSED`]. Never the refusal's text.
fn refusal_code(error: &CellError) -> String {
    let text = error.to_string();
    let head = text.split([':', ' ']).next().unwrap_or_default();
    let grammar = head.len() <= 96
        && head.split('.').count() >= 2
        && head.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        });
    if grammar {
        head.to_owned()
    } else {
        MAPPING_REFUSED.to_owned()
    }
}

/// The allowlisted words for `code` (the generic words for any other code).
fn refusal_words(code: &str) -> &'static str {
    KNOWN_REFUSALS
        .iter()
        .find(|(known, _)| *known == code)
        .or_else(|| {
            KNOWN_REFUSALS
                .iter()
                .find(|(known, _)| *known == MAPPING_REFUSED)
        })
        .map_or("", |(_, words)| words)
}
