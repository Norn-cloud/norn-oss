//! The checker diagnostic model: a stable [`DiagnosticCode`], a
//! [`DiagnosticSeverity`], a message, and a [`Span`] locating the finding.
//!
//! The validators moved from `norn-ir` in still emit the legacy
//! [`norn_ir::Diagnostic`] wire type (dotted `path`), because that type is
//! embedded in IR payloads and engine errors. [`Diagnostic::from_legacy`] maps
//! it onto this model without changing the code, severity, or message text; the
//! dotted path becomes an RFC 6901 JSON pointer. Every code is registered in
//! [`crate::codes`]; [`diagnostics_to_json`] is the stable JSON output.

use std::collections::BTreeMap;
use std::fmt;

use crate::codes::{self, CodeEntry, severity_str};

pub use norn_ir::{DiagnosticRemediation, DiagnosticSeverity};

/// A stable, machine-readable diagnostic code such as
/// `ir.validation.required_field`.
///
/// Codes are dotted `<area>.<category>.<detail>` identifiers. Emitted codes
/// are part of the checker contract and are never renamed; every one is
/// registered in [`crate::codes::REGISTRY`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DiagnosticCode(String);

impl DiagnosticCode {
    /// Wrap a code string.
    #[must_use]
    pub fn new(code: impl Into<String>) -> Self {
        Self(code.into())
    }

    /// The code as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0.as_str())
    }
}

impl PartialEq<str> for DiagnosticCode {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for DiagnosticCode {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// A byte range in an authoring source or within an IR expression string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceSpan {
    /// Inclusive start byte offset.
    pub start: usize,
    /// Exclusive end byte offset.
    pub end: usize,
}

/// Where a diagnostic applies: an RFC 6901 JSON pointer into the checked
/// document, plus the authoring-source span when the frontend supplied one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    /// RFC 6901 JSON pointer (`""` is the whole document).
    pub pointer: String,
    /// Authoring-source byte range, when known.
    pub source: Option<SourceSpan>,
    /// Authoring file path from artifact provenance, when known.
    pub source_path: Option<String>,
    /// Byte range within the expression string at the JSON pointer.
    pub expression: Option<SourceSpan>,
}

impl Span {
    /// A span that points at `pointer` with no source range.
    #[must_use]
    pub fn pointer(pointer: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            source: None,
            source_path: None,
            expression: None,
        }
    }

    /// A span whose pointer is built from exact path segments (object keys and
    /// array indices), each escaped per RFC 6901 (`~` → `~0`, `/` → `~1`). A
    /// key containing `.` stays one segment.
    #[must_use]
    pub fn from_segments<I>(segments: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let mut pointer = String::new();
        for segment in segments {
            pointer.push('/');
            pointer.push_str(&segment.as_ref().replace('~', "~0").replace('/', "~1"));
        }
        Self::pointer(pointer)
    }

    /// Convert a legacy dotted diagnostic path (`payload.resources[0].id`)
    /// into a JSON-pointer span (`/payload/resources/0/id`) without the
    /// document it points into.
    ///
    /// **Limitation:** legacy paths do not escape `.` inside object keys, and
    /// the legacy [`norn_ir::Diagnostic`] carries no segment list, so without
    /// the document every `.` is read as a separator and a key such as
    /// `foo.bar` becomes two segments. Prefer [`Span::from_legacy_path_in`]
    /// whenever the checked document is available; typed payload roots
    /// will emit segments directly.
    #[must_use]
    pub fn from_legacy_path(path: &str) -> Self {
        Self::from_segments(legacy_tokens(path).into_iter().map(LegacyToken::text))
    }

    /// Convert a legacy dotted diagnostic path into a JSON-pointer span by
    /// resolving it against `document`, the JSON the path was reported on.
    ///
    /// At each object the longest run of dot-separated path parts that names
    /// an existing key is taken as one segment, so a key such as `foo.bar` is
    /// one pointer segment. Once the path leaves the document (the reported
    /// member is missing, which is common for "is required" findings), the
    /// remaining parts fall back to one segment per `.`.
    #[must_use]
    pub fn from_legacy_path_in(path: &str, document: &serde_json::Value) -> Self {
        let tokens = legacy_tokens(path);
        let mut segments: Vec<String> = Vec::new();
        let mut node = Some(document);
        let mut rest = tokens.as_slice();
        while let Some((first, tail)) = rest.split_first() {
            if let LegacyToken::Index(index) = first {
                node = node
                    .and_then(serde_json::Value::as_array)
                    .zip(index.parse::<usize>().ok())
                    .and_then(|(items, position)| items.get(position));
                segments.push((*index).to_owned());
                rest = tail;
                continue;
            }
            let run: Vec<&str> = rest
                .iter()
                .map_while(|token| match token {
                    LegacyToken::Key(key) => Some(*key),
                    LegacyToken::Index(_) => None,
                })
                .collect();
            let resolved = node
                .and_then(serde_json::Value::as_object)
                .and_then(|object| {
                    (1..=run.len()).rev().find_map(|parts| {
                        let key = run.get(..parts)?.join(".");
                        object.get(&key).map(|child| (parts, key, child))
                    })
                });
            let (parts, key, child) = match resolved {
                Some((parts, key, child)) => (parts, key, Some(child)),
                None => (1, first.text().to_owned(), None),
            };
            segments.push(key);
            node = child;
            rest = rest.get(parts..).unwrap_or_default();
        }
        Self::from_segments(segments)
    }
}

/// One part of a legacy dotted path: an object key between dots, or an
/// `[index]` suffix.
#[derive(Debug, Clone, Copy)]
enum LegacyToken<'a> {
    Key(&'a str),
    Index(&'a str),
}

impl<'a> LegacyToken<'a> {
    const fn text(self) -> &'a str {
        match self {
            Self::Key(text) | Self::Index(text) => text,
        }
    }
}

fn legacy_tokens(path: &str) -> Vec<LegacyToken<'_>> {
    let mut tokens = Vec::new();
    for dotted in path.split('.') {
        let (key, indices) = dotted.split_once('[').unwrap_or((dotted, ""));
        if !key.is_empty() {
            tokens.push(LegacyToken::Key(key));
        }
        tokens.extend(
            indices
                .split(['[', ']'])
                .filter(|index| !index.is_empty())
                .map(LegacyToken::Index),
        );
    }
    tokens
}

/// A structural check label, not a certified proof or an authorization decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StructuralEvidence {
    /// Identity of the fixed admitted AST rule producing this finding.
    pub rule_id: &'static str,
    /// Input completeness boundary; no claim about raw partial IR projections.
    pub basis: &'static str,
}

/// Suggested remediation class attached to a [`Diagnostic`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RemediationHint {
    /// No specific remediation hint.
    #[default]
    None,
    /// Suggested remediation class.
    Suggested(DiagnosticRemediation),
}

impl RemediationHint {
    /// Returns the hint as an optional reference to [`DiagnosticRemediation`].
    #[must_use]
    pub const fn as_option(&self) -> Option<&DiagnosticRemediation> {
        match self {
            Self::None => None,
            Self::Suggested(remediation) => Some(remediation),
        }
    }

    /// Converts the hint into an optional [`DiagnosticRemediation`].
    #[must_use]
    pub fn into_option(self) -> Option<DiagnosticRemediation> {
        match self {
            Self::None => None,
            Self::Suggested(remediation) => Some(remediation),
        }
    }
}

impl From<Option<DiagnosticRemediation>> for RemediationHint {
    fn from(value: Option<DiagnosticRemediation>) -> Self {
        match value {
            None => Self::None,
            Some(remediation) => Self::Suggested(remediation),
        }
    }
}

/// One checker finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable machine-readable code.
    pub code: DiagnosticCode,
    /// Severity; any [`DiagnosticSeverity::Error`] rejects the input.
    pub severity: DiagnosticSeverity,
    /// Human-readable message.
    pub message: String,
    /// Location of the finding, when the check can name one.
    pub span: Option<Span>,
    /// The artifact the finding belongs to, when checking an artifact set.
    pub artifact_id: Option<String>,
    /// Suggested remediation class.
    pub remediation: RemediationHint,
    /// A run that shows the finding, when the check found one (a composition's counterexample).
    pub witness: Option<DiagnosticWitness>,
}

/// A shortest run or structured counterexample that shows a finding: the edge path the check
/// walked (and at each step which machine moved and by which transition), and/or structured
/// ontology/law counterexample fields. Hosts step through it; nothing is parsed from the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticWitness {
    /// The steps, from an initial state.
    pub steps: Vec<WitnessStep>,
    /// Structured counterexample witness for core-link completeness, core-law non-defeasibility,
    /// or core-law preservation findings.
    pub counterexample: Option<Box<CounterexampleWitness>>,
}

/// Structured counterexample data attached to [`DiagnosticWitness`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CounterexampleWitness {
    /// Missing, dangling, incompatible, or widened interface/core link contract.
    CoreLink {
        /// Specializing object type, interface, or action.
        child_concept: String,
        /// Parent interface, supertype, or unresolved target naming the contract.
        parent_interface: String,
        /// Link or role identifier that failed the contract.
        link_id: String,
        /// Expected link or role contract.
        expected_contract: String,
        /// Actual link or role contract observed (or `"missing"`).
        actual_contract: String,
    },
    /// Downstream attempt to weaken, shadow, except, or defeat a core constitutional law.
    CoreLawWeakening {
        /// Offending artifact identity.
        offending_artifact: String,
        /// Offending law or rule identity.
        offending_law_id: String,
        /// Protected inherited or `core.*` law identity.
        core_law_id: String,
        /// Concrete explanation of the prohibited weakening or defeat.
        reason: String,
    },
    /// Concrete counterexample showing an action, writer, rule, or lifecycle transition breaking
    /// an inherited `core.*` law or leaving a reachable state with zero law-satisfying exits.
    CoreLawViolation {
        /// Offending action identity (or `"<lifecycle>"` for direct lifecycle violations).
        action_id: String,
        /// Offending writer, derivation, rule artifact, or transition identity.
        writer_id: String,
        /// Concrete governed object type.
        subject_type: String,
        /// Violated `core.*` law or interface invariant identity.
        core_law_id: String,
        /// Concrete object state assignment witnessing the violation.
        state_assignment: BTreeMap<String, String>,
        /// Concrete action input assignment witnessing the violation.
        input_assignment: BTreeMap<String, String>,
        /// Concrete transition/writer trace leading to the violating state.
        trace: Vec<String>,
        /// Concise explanation of why this witness refutes preservation.
        detail: String,
    },
    LawSite {
        law_id: String,
        site: String,
        subject: String,
    },
    /// Separation-of-duties admission finding classified as an unspecified
    /// policy, conservative unproven path, or demonstrated violation witness.
    SeparationOfDuties {
        classification: String,
        role: String,
        action_id: String,
        object_type: String,
        lifecycle: String,
        transition_id: String,
        unguarded_prefix: Option<Vec<String>>,
        state_path: Vec<String>,
        sensitivity: String,
        reason: String,
    },
}

/// One step of a [`DiagnosticWitness`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessStep {
    /// The edge of the checked (composed) machine this step took.
    pub edge: usize,
    /// The sides that moved, each by its own transition: one, or both when they fire together.
    pub moves: Vec<WitnessMove>,
}

/// One side's move in a [`WitnessStep`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessMove {
    /// Which machine moved.
    pub side: WitnessSide,
    /// The transition id it took.
    pub label: String,
}

/// The machine a [`WitnessMove`] belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitnessSide {
    /// The page's interaction machine.
    Ui,
    /// The backend lifecycle.
    Backend,
}

impl CounterexampleWitness {
    fn to_json(&self) -> serde_json::Value {
        match self {
            Self::CoreLink {
                child_concept,
                parent_interface,
                link_id,
                expected_contract,
                actual_contract,
            } => serde_json::json!({
                "kind": "core_link",
                "childConcept": child_concept,
                "parentInterface": parent_interface,
                "linkId": link_id,
                "expectedContract": expected_contract,
                "actualContract": actual_contract,
            }),
            Self::CoreLawWeakening {
                offending_artifact,
                offending_law_id,
                core_law_id,
                reason,
            } => serde_json::json!({
                "kind": "core_law_weakening",
                "offendingArtifact": offending_artifact,
                "offendingLawId": offending_law_id,
                "coreLawId": core_law_id,
                "reason": reason,
            }),
            Self::CoreLawViolation {
                action_id,
                writer_id,
                subject_type,
                core_law_id,
                state_assignment,
                input_assignment,
                trace,
                detail,
            } => serde_json::json!({
                "kind": "core_law_violation",
                "actionId": action_id,
                "writerId": writer_id,
                "subjectType": subject_type,
                "coreLawId": core_law_id,
                "stateAssignment": state_assignment,
                "inputAssignment": input_assignment,
                "trace": trace,
                "detail": detail,
            }),
            Self::LawSite {
                law_id,
                site,
                subject,
            } => serde_json::json!({
                "kind": "law_site",
                "lawId": law_id,
                "site": site,
                "subject": subject,
            }),
            Self::SeparationOfDuties {
                classification,
                role,
                action_id,
                object_type,
                lifecycle,
                transition_id,
                unguarded_prefix,
                state_path,
                sensitivity,
                reason,
            } => serde_json::json!({
                "kind": "separation_of_duties",
                "classification": classification,
                "role": role,
                "actionId": action_id,
                "objectType": object_type,
                "lifecycle": lifecycle,
                "transitionId": transition_id,
                "unguardedPrefix": unguarded_prefix,
                "statePath": state_path,
                "sensitivity": sensitivity,
                "reason": reason,
            }),
        }
    }
}

impl DiagnosticWitness {
    /// Build a step-only witness (with no structured counterexample).
    #[must_use]
    pub const fn from_steps(steps: Vec<WitnessStep>) -> Self {
        Self {
            steps,
            counterexample: None,
        }
    }

    /// Build a core-link / specialization completeness witness.
    #[must_use]
    pub fn core_link(
        child_concept: impl Into<String>,
        parent_interface: impl Into<String>,
        link_id: impl Into<String>,
        expected_contract: impl Into<String>,
        actual_contract: impl Into<String>,
    ) -> Self {
        Self {
            steps: Vec::new(),
            counterexample: Some(Box::new(CounterexampleWitness::CoreLink {
                child_concept: child_concept.into(),
                parent_interface: parent_interface.into(),
                link_id: link_id.into(),
                expected_contract: expected_contract.into(),
                actual_contract: actual_contract.into(),
            })),
        }
    }

    /// Build a core-law weakening / constitutional-defeat witness.
    #[must_use]
    pub fn core_law_weakening(
        offending_artifact: impl Into<String>,
        offending_law_id: impl Into<String>,
        core_law_id: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            steps: Vec::new(),
            counterexample: Some(Box::new(CounterexampleWitness::CoreLawWeakening {
                offending_artifact: offending_artifact.into(),
                offending_law_id: offending_law_id.into(),
                core_law_id: core_law_id.into(),
                reason: reason.into(),
            })),
        }
    }

    /// Build a core-law preservation counterexample witness with optional backend steps.
    #[must_use]
    #[allow(
        clippy::too_many_arguments,
        reason = "structured counterexample witness fields are named explicitly"
    )]
    pub fn core_law_violation(
        steps: Vec<WitnessStep>,
        action_id: impl Into<String>,
        writer_id: impl Into<String>,
        subject_type: impl Into<String>,
        core_law_id: impl Into<String>,
        state_assignment: BTreeMap<String, String>,
        input_assignment: BTreeMap<String, String>,
        trace: Vec<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            steps,
            counterexample: Some(Box::new(CounterexampleWitness::CoreLawViolation {
                action_id: action_id.into(),
                writer_id: writer_id.into(),
                subject_type: subject_type.into(),
                core_law_id: core_law_id.into(),
                state_assignment,
                input_assignment,
                trace,
                detail: detail.into(),
            })),
        }
    }

    #[must_use]
    pub fn law_site(
        law_id: impl Into<String>,
        site: impl Into<String>,
        subject: impl Into<String>,
    ) -> Self {
        Self {
            steps: Vec::new(),
            counterexample: Some(Box::new(CounterexampleWitness::LawSite {
                law_id: law_id.into(),
                site: site.into(),
                subject: subject.into(),
            })),
        }
    }

    /// Build a witness wrapping one structured [`CounterexampleWitness`].
    #[must_use]
    pub fn from_counterexample(counterexample: CounterexampleWitness) -> Self {
        Self {
            steps: Vec::new(),
            counterexample: Some(Box::new(counterexample)),
        }
    }

    /// Wire JSON representation of this counterexample witness.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({
            "steps": self.steps.iter().map(|step| serde_json::json!({
                "edge": step.edge,
                "moves": step.moves.iter().map(|step| serde_json::json!({
                    "side": match step.side {
                        WitnessSide::Ui => "ui",
                        WitnessSide::Backend => "backend",
                    },
                    "label": step.label,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        if let Some(counterexample) = &self.counterexample
            && let Some(object) = value.as_object_mut()
        {
            object.insert("counterexample".to_owned(), counterexample.to_json());
        }
        value
    }
}

impl Diagnostic {
    /// Map a legacy [`norn_ir::Diagnostic`] onto the checker model. Code,
    /// severity, message, artifact id, and remediation are carried over
    /// unchanged; the dotted path becomes a JSON-pointer [`Span`] via
    /// [`Span::from_legacy_path`] (see its dotted-key limitation; prefer
    /// [`Diagnostic::from_legacy_in`] when the document is available).
    #[must_use]
    pub fn from_legacy(legacy: norn_ir::Diagnostic) -> Self {
        Self {
            code: DiagnosticCode(legacy.code),
            severity: legacy.severity,
            message: legacy.message,
            span: legacy.path.as_deref().map(Span::from_legacy_path),
            artifact_id: legacy.artifact_id,
            remediation: RemediationHint::from(legacy.remediation),
            witness: None,
        }
    }

    /// [`Diagnostic::from_legacy`], resolving the dotted path against the
    /// JSON `document` it was reported on so keys containing `.` stay one
    /// pointer segment (see [`Span::from_legacy_path_in`]).
    #[must_use]
    pub fn from_legacy_in(legacy: norn_ir::Diagnostic, document: &serde_json::Value) -> Self {
        let span = legacy
            .path
            .as_deref()
            .map(|path| Span::from_legacy_path_in(path, document));
        Self {
            span,
            ..Self::from_legacy(legacy)
        }
    }

    /// Construct an error diagnostic with [`DiagnosticRemediation::FixDefinition`]
    /// anchored at `pointer` on `artifact`.
    #[must_use]
    pub fn artifact_error(
        code: impl Into<String>,
        message: impl Into<String>,
        artifact: &norn_ir::ArtifactEnvelope,
        pointer: impl Into<String>,
    ) -> Self {
        Self::error_at(code, message, Span::pointer(pointer)).with_artifact(artifact)
    }

    /// Construct an error diagnostic with [`DiagnosticRemediation::FixDefinition`]
    /// at `span` without an artifact id.
    #[must_use]
    pub fn error_at(code: impl Into<String>, message: impl Into<String>, span: Span) -> Self {
        Self {
            code: DiagnosticCode::new(code),
            severity: DiagnosticSeverity::Error,
            message: message.into(),
            span: Some(span),
            artifact_id: None,
            remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            witness: None,
        }
    }

    /// Attach an artifact's id to this diagnostic.
    #[must_use]
    pub fn with_artifact(mut self, artifact: &norn_ir::ArtifactEnvelope) -> Self {
        self.artifact_id = Some(artifact.artifact_id.clone());
        self
    }

    /// Attach a structured witness to this diagnostic.
    #[must_use]
    pub fn with_witness(mut self, witness: Option<DiagnosticWitness>) -> Self {
        self.witness = witness;
        self
    }

    /// Whether this finding rejects the checked input.
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.severity == DiagnosticSeverity::Error
    }

    /// The registry entry for this finding's code (`None` only for a code
    /// the registry does not know, which the registry tests forbid).
    #[must_use]
    pub fn registration(&self) -> Option<&'static CodeEntry> {
        codes::lookup(self.code.as_str())
    }

    /// DIAG-PROJECTION-2: advice is projection metadata, never historical receipt input.
    #[must_use]
    pub fn to_json_v2(&self) -> serde_json::Value {
        let mut value = self.to_json();
        if let Some(fields) = value.as_object_mut() {
            let additions: [(&str, serde_json::Value); 5] = [
                ("format", "norn/diagnostic@2".into()),
                (
                    "phase",
                    self.registration().map(|entry| entry.tier.as_str()).into(),
                ),
                ("retryable", false.into()),
                (
                    "fix",
                    self.registration().and_then(|entry| entry.fix).into(),
                ),
                (
                    "no_fix",
                    self.registration().and_then(|entry| entry.no_fix).into(),
                ),
            ];
            fields.extend(
                additions
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value)),
            );
        }
        value
    }

    /// Structural rule label available to common checker/editor/CLI consumers.
    /// No derivation-height, proof-certificate or permission claim is implied.
    #[must_use]
    pub fn structural_evidence(&self) -> Option<StructuralEvidence> {
        (self.code.as_str() == crate::object_types::codes::INHERITANCE_CYCLE).then_some(
            StructuralEvidence {
                rule_id: crate::inheritance::CYCLE_RULE_ID,
                basis: "complete_registered_catalog",
            },
        )
    }

    /// This finding as one stable JSON object (see [`diagnostics_to_json`]).
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let span = self.span.as_ref().map_or(serde_json::Value::Null, |span| {
            let source = span.source.map_or(
                serde_json::Value::Null,
                |source| serde_json::json!({ "start": source.start, "end": source.end }),
            );
            let mut value = serde_json::json!({ "pointer": span.pointer, "source": source });
            if let Some(fields) = value.as_object_mut() {
                if let Some(path) = &span.source_path {
                    fields.insert("sourcePath".to_owned(), serde_json::json!(path));
                }
                if let Some(expression) = span.expression {
                    fields.insert(
                        "expression".to_owned(),
                        serde_json::json!({
                            "start": expression.start, "end": expression.end
                        }),
                    );
                }
            }
            value
        });
        let remediation = self
            .remediation
            .as_option()
            .and_then(|remediation| serde_json::to_value(remediation).ok())
            .unwrap_or(serde_json::Value::Null);
        let mut output = serde_json::json!({
            "code": self.code.as_str(),
            "tier": self.registration().map(|entry| entry.tier.as_str()),
            "severity": severity_str(&self.severity),
            "message": self.message,
            "span": span,
            "artifactId": self.artifact_id,
            "remediation": remediation,
        });
        if let Some(witness) = &self.witness
            && let Some(object) = output.as_object_mut()
        {
            object.insert("witness".to_owned(), witness.to_json());
        }
        if let Some(evidence) = self.structural_evidence()
            && let Some(object) = output.as_object_mut()
        {
            object.insert(
                "evidence".to_owned(),
                serde_json::json!({
                    "kind": "structural",
                    "ruleId": evidence.rule_id,
                    "basis": evidence.basis,
                }),
            );
        }
        output
    }
}

/// Format tag of the [`diagnostics_to_json`] document.
pub const DIAGNOSTICS_FORMAT: &str = "norn-checker/diagnostics@1";

/// The stable JSON output for a set of findings — the document `norn check
/// --format json` prints once the CLI lands (`norn-cli`):
///
/// ```json
/// { "format": "norn-checker/diagnostics@1", "checkerVersion": "0.1.0",
///   "diagnostics": [{ "code": "…", "tier": "T2", "severity": "error",
///     "message": "…", "span": { "pointer": "/irVersion", "source": null },
///     "artifactId": "…", "remediation": "upgrade_ir" }] }
/// ```
///
/// The optional `evidence` key labels fixed structural-rule findings. Existing
/// keys are always present (`null` when absent); diagnostics keep the
/// order the checker produced them in.
#[must_use]
pub fn diagnostics_to_json(diagnostics: &[Diagnostic]) -> serde_json::Value {
    serde_json::json!({
        "format": DIAGNOSTICS_FORMAT,
        "checkerVersion": env!("CARGO_PKG_VERSION"),
        "diagnostics": diagnostics.iter().map(Diagnostic::to_json).collect::<Vec<_>>(),
    })
}

impl From<norn_ir::Diagnostic> for Diagnostic {
    fn from(legacy: norn_ir::Diagnostic) -> Self {
        Self::from_legacy(legacy)
    }
}
