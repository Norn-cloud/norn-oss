mod common;

/// Deterministic brownfield ontology auto-matching and zero-config
/// cross-source Fellegi-Sunter entity resolution.
pub mod brownfield_match;
pub mod cedar;
/// Borrowed columnar views feeding the forecasting, conformal, survival and
/// lexicographic optimization engines without a JSON round trip.
#[cfg(feature = "data-science")]
pub mod columnar;
/// Ontology-native Ring-0 data science primitives (censoring/survival,
/// bitemporal forecasting + `MinT`, conformal calibration, statistical checker).
#[cfg(feature = "data-science")]
pub mod data_science;
/// Pure-Rust Ring-0 Fellegi-Sunter Entity Resolution with Arabic/multilingual
/// normalization, governed lineage clustering, and deterministic vector ANN.
pub mod entity_resolution;
/// Deterministic ontology compilers over governed snapshots and ledger records.
#[cfg(feature = "data-science")]
pub mod intelligence;
pub mod interop;
pub mod lifecycle;
pub mod lineage;
pub mod mcp;
/// Goal program adapters and lexicographic optimization projection.
pub mod optimization;
pub mod sqlite_ddl;
pub mod tool_manifest;

pub use brownfield_match::{
    AutoResolveReport, CanonicalPropertySpec, CanonicalTypeSpec, ColumnMappingProposal,
    DerivedField, FieldRole, MatchConfidence, OntologyMatchProposal, SourceColumnProfile,
    SourceTableProfile, auto_resolve_entities, match_tables_to_ontology, name_similarity,
    name_tokens,
};
pub use cedar::{
    CedarAttribute, CedarLoss, CedarPrincipalAttribute, CedarSchemaProjection, HOST_ATTRIBUTES,
    project_cedar_schema, project_cedar_schema_with_catalog,
    project_cedar_schema_with_catalog_and_principal_attributes,
    project_cedar_schema_with_principal_attributes, project_host_access_schema,
};
#[cfg(feature = "data-science")]
pub use columnar::{
    ColumnarDurationView, ColumnarError, ColumnarEventLogView, ColumnarForecast,
    ColumnarOptimizationInput, ColumnarSeriesView, CooperativePlan, CooperativePlanReceipt,
    EventColumns, ForecastBound, NumericColumn, PlanDecision, PlanStage, RelationColumns,
    forecast_from_columnar, plan_from_forecast_and_constraints, survival_from_columnar,
};
#[cfg(feature = "data-science")]
pub use data_science::{
    AciStepOutcome, AdaptiveConformalState, AnalysisReceipt, AnalysisVerdict, BaselineComparison,
    BitemporalSeriesPoint, CensoredObservation, CensoringError, CheckerError, ConformalError,
    ConformalInterval, DATA_SCIENCE_CHECKER_VERSION, DriftAlert, DriftDirection, EvidenceLevel,
    ExperimentAuditSpec, FindingSeverity, ForecastError, ForecastModelKind, HierarchySpec,
    LifecycleDurationRecord, ModelScore, ObservationBoundsSpec, PageHinkleyConfig,
    PageHinkleyDetector, ReconciledHierarchy, ReconciliationMethod, ResidualAnomalyFinding,
    SplitConformalCalibrator, StatisticalAuditInput, StatisticalAuditPolicy, StatisticalCheckCode,
    StatisticalFinding, SurvivalCurve, SurvivalPoint, TournamentConfig, TournamentResult,
    WeibullSurvivalFit, check_statistical_study, check_statistical_study_with_policy,
    chi_squared_survival_p_value, derive_lifecycle_observations, detect_changepoints,
    detect_residual_anomalies, fit_weibull_survival, kaplan_meier, kaplan_meier_with_confidence,
    reconcile_hierarchy, run_bitemporal_tournament, validate_asof_knowledge,
};
pub use entity_resolution::{
    BlockingKeySpec, BlockingRule, ComparisonLevel, ComparisonRule, DistanceMetric,
    EntityLineageStore, EntityRecord, EntityResolutionError, FellegiSunterConfig,
    FellegiSunterModel, FieldEvidence, FieldParameters, MatchProposal, MergeDecision, MergeRequest,
    ProposalStatus, ProposedCluster, QuantizationMode, RecordBlock, ResolvedCluster, SplitDecision,
    SplitRequest, VectorEntry, VectorIndex, VectorSearchHit, build_record_blocks,
    cluster_proposals, compute_blocking_keys, jaro_similarity, jaro_winkler_similarity,
    levenshtein_distance, normalize_arabic_char, normalize_text, normalized_levenshtein_similarity,
    phonetic_blocking_key, prefix_blocking_key, token_jaccard_similarity, tokenize_normalized,
};
pub use interop::{
    ExportScope, InteropError, dcat_catalog, openlineage_run_events, prov_document,
    skos_concept_scheme, stable_uuid,
};
pub use lifecycle::{
    LIFECYCLE_DIAGRAM_DIR, LifecycleDiagram, declared_lifecycle_diagrams, lifecycle_diagram,
    lifecycle_diagram_path, lifecycle_state_diagram,
};
pub use lineage::{
    BusinessType, BusinessView, CausalChain, LineageBinding, LineageEdge, LineageEdgeKind,
    LineageError, LineageNode, LineageNodeKind, TechnicalAsset, TechnicalView, TwoViews, ViewLink,
    explain, explain_latest, project_views,
};
pub use optimization::{
    ConflictEvidence, ConstraintSense, ContributionEffect, CvarAuxVariables, CvarCertificate,
    CvarConstraint, CvarError, DecisionEconomicsInput, DecisionEconomicsPolicy, DecisionVariable,
    EconomicsPolicyKind, EconomicsRefusal, GoalConflictFinding, GoalConflictKind,
    GoalConstraintDecl, GoalContributionDecl, GoalObjectiveDecl, GoalProgramInput,
    LexicographicOutcome, LexicographicProblem, LexicographicStage, LexicographicStageOutcome,
    LexicographicStageReceipt, LexicographicTier, LinearConstraint, LinearObjective, LinearProgram,
    MilpProblem, ObjectiveSense, OptimizationCompileError, OptimizationDirection,
    OptimizationProblemSpec, OptimizationReceipt, PriorityTier, SOLVER_VERSION,
    SafetyFloorOverride, ScenarioDraw, SolveError, SolveOutcome, SolveStatus, SolverConfig,
    VariableKind, compile_optimization_problem, evaluate_cvar_certificate, expected_saa_objective,
    lower_cvar_into_lexicographic, lower_cvar_into_lp, lower_cvar_into_milp,
    lower_spec_to_lexicographic, solve_lexicographic, solve_lp, solve_milp,
    solve_optimization_spec,
};
pub use sqlite_ddl::{
    LinkTable, ObjectTable, PropertyColumn, SqliteDdlError, SqliteDdlInput, SqliteSchema,
    SubtypeKeyTable, ValueEncoding, project_logical_sqlite_ddl, project_sqlite_ddl,
};

#[cfg(test)]
fn check_oracle<T, E>(
    domain: impl IntoIterator<Item = T>,
    law: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E> {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty oracle domain");
    cases.try_for_each(law)
}
