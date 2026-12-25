use std::collections::BTreeMap;
use std::fmt;

use crate::codes::{self, CodeEntry, severity_str};

pub use norn_ir::{DiagnosticRemediation, DiagnosticSeverity};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DiagnosticCode(String);

impl DiagnosticCode {
    #[must_use]
    pub fn new(code: impl Into<String>) -> Self {
        Self(code.into())
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub pointer: String,
    pub source: Option<SourceSpan>,
    pub source_path: Option<String>,
    pub expression: Option<SourceSpan>,
}

impl Span {
    #[must_use]
    pub fn pointer(pointer: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            source: None,
            source_path: None,
            expression: None,
        }
    }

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

    #[must_use]
    pub fn from_legacy_path(path: &str) -> Self {
        Self::from_segments(legacy_tokens(path).into_iter().map(LegacyToken::text))
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StructuralEvidence {
    pub rule_id: &'static str,
    pub basis: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RemediationHint {
    #[default]
    None,
    Suggested(DiagnosticRemediation),
}

impl RemediationHint {
    #[must_use]
    pub const fn as_option(&self) -> Option<&DiagnosticRemediation> {
        match self {
            Self::None => None,
            Self::Suggested(remediation) => Some(remediation),
        }
    }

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: DiagnosticCode,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub span: Option<Span>,
    pub artifact_id: Option<String>,
    pub remediation: RemediationHint,
    pub witness: Option<DiagnosticWitness>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedIncomplete {
    pub law_id: Option<String>,
    pub reason: &'static str,
    pub maximum: Option<usize>,
    pub grounded_steps: usize,
    pub states_explored: usize,
    pub edges_explored: usize,
    pub max_depth_reached: usize,
    pub initial_index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticWitness {
    pub bounded: Option<BoundedIncomplete>,
    pub steps: Vec<WitnessStep>,
    pub counterexample: Option<Box<CounterexampleWitness>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CounterexampleWitness {
    CoreLink {
        child_concept: String,
        parent_interface: String,
        link_id: String,
        expected_contract: String,
        actual_contract: String,
    },
    LawUpgrade {
        law_id: String,
        verdict: &'static str,
        assignment: BTreeMap<String, String>,
    },
    CoreLawWeakening {
        offending_artifact: String,
        offending_law_id: String,
        core_law_id: String,
        reason: String,
    },
    CoreLawViolation {
        action_id: String,
        writer_id: String,
        subject_type: String,
        core_law_id: String,
        state_assignment: BTreeMap<String, String>,
        input_assignment: BTreeMap<String, String>,
        trace: Vec<String>,
        detail: String,
    },
    LawSite {
        law_id: String,
        site: String,
        subject: String,
    },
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessStep {
    pub edge: usize,
    pub moves: Vec<WitnessMove>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessMove {
    pub side: WitnessSide,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitnessSide {
    Ui,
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
            Self::LawUpgrade {
                law_id,
                verdict,
                assignment,
            } => serde_json::json!({
                "kind": "law_upgrade",
                "lawId": law_id,
                "verdict": verdict,
                "assignment": assignment,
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
    #[must_use]
    pub const fn from_steps(steps: Vec<WitnessStep>) -> Self {
        Self {
            bounded: None,
            steps,
            counterexample: None,
        }
    }

    #[must_use]
    pub fn core_link(
        child_concept: impl Into<String>,
        parent_interface: impl Into<String>,
        link_id: impl Into<String>,
        expected_contract: impl Into<String>,
        actual_contract: impl Into<String>,
    ) -> Self {
        Self {
            bounded: None,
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

    #[must_use]
    pub fn core_law_weakening(
        offending_artifact: impl Into<String>,
        offending_law_id: impl Into<String>,
        core_law_id: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            bounded: None,
            steps: Vec::new(),
            counterexample: Some(Box::new(CounterexampleWitness::CoreLawWeakening {
                offending_artifact: offending_artifact.into(),
                offending_law_id: offending_law_id.into(),
                core_law_id: core_law_id.into(),
                reason: reason.into(),
            })),
        }
    }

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
            bounded: None,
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
            bounded: None,
            steps: Vec::new(),
            counterexample: Some(Box::new(CounterexampleWitness::LawSite {
                law_id: law_id.into(),
                site: site.into(),
                subject: subject.into(),
            })),
        }
    }

    #[must_use]
    pub fn from_counterexample(counterexample: CounterexampleWitness) -> Self {
        Self {
            bounded: None,
            steps: Vec::new(),
            counterexample: Some(Box::new(counterexample)),
        }
    }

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
        if let Some(bound) = &self.bounded
            && let Some(object) = value.as_object_mut()
        {
            object.insert(
                "verdict".to_owned(),
                serde_json::json!({
                    "kind": "BoundedIncomplete",
                    "lawId": bound.law_id,
                    "reason": bound.reason,
                    "limit": bound.maximum.map(|_| bound.reason),
                    "maximum": bound.maximum,
                    "groundedSteps": bound.grounded_steps,
                    "statesExplored": bound.states_explored,
                    "edgesExplored": bound.edges_explored,
                    "maxDepthReached": bound.max_depth_reached,
                    "initialIndex": bound.initial_index,
                }),
            );
        }
        if let Some(counterexample) = &self.counterexample
            && let Some(object) = value.as_object_mut()
        {
            object.insert("counterexample".to_owned(), counterexample.to_json());
        }
        value
    }
}

impl Diagnostic {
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

    #[must_use]
    pub fn artifact_error(
        code: impl Into<String>,
        message: impl Into<String>,
        artifact: &norn_ir::ArtifactEnvelope,
        pointer: impl Into<String>,
    ) -> Self {
        Self::error_at(code, message, Span::pointer(pointer)).with_artifact(artifact)
    }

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

    #[must_use]
    pub fn with_artifact(mut self, artifact: &norn_ir::ArtifactEnvelope) -> Self {
        self.artifact_id = Some(artifact.artifact_id.clone());
        self
    }

    #[must_use]
    pub fn with_witness(mut self, witness: Option<DiagnosticWitness>) -> Self {
        self.witness = witness;
        self
    }

    #[must_use]
    pub fn is_error(&self) -> bool {
        self.severity == DiagnosticSeverity::Error
    }

    #[must_use]
    pub fn registration(&self) -> Option<&'static CodeEntry> {
        codes::lookup(self.code.as_str())
    }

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

    #[must_use]
    pub fn structural_evidence(&self) -> Option<StructuralEvidence> {
        (self.code.as_str() == crate::object_types::codes::INHERITANCE_CYCLE).then_some(
            StructuralEvidence {
                rule_id: crate::inheritance::CYCLE_RULE_ID,
                basis: "complete_registered_catalog",
            },
        )
    }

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

pub const DIAGNOSTICS_FORMAT: &str = "norn-checker/diagnostics@1";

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
