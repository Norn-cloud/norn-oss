//! Root-bounds and limit-profile aware admission, preparation, and metered
//! evaluation for [`Expression`].

use std::collections::BTreeMap;

use norn_ir::ResourceLimitProfile;

use crate::temporal::TzdbBundle;
use crate::{EvaluationAttempt, EvaluationBudget, ExprError, Expression, RootCostBounds, Value};

/// Builds the action expression root bounds matching action admission:
/// `slice` receives the profile's slice byte and record caps, while `input`,
/// flat input aliases, `aggregates`, `actor`, and `clock` receive the
/// envelope output byte cap.
#[must_use]
pub fn action_expression_root_bounds(
    environment: &crate::ZenTypeEnv,
    limits: &ResourceLimitProfile,
) -> BTreeMap<String, RootCostBounds> {
    environment
        .variables()
        .keys()
        .map(|root| {
            let bound = if root == "slice" {
                RootCostBounds {
                    max_canonical_bytes: limits.slice.max_canonical_bytes,
                    max_records: u64::from(limits.slice.max_records),
                }
            } else {
                RootCostBounds {
                    max_canonical_bytes: limits.envelope.max_output_bytes,
                    max_records: u64::MAX,
                }
            };
            (root.clone(), bound)
        })
        .collect()
}

/// Builds the owned-row expression root bounds: `slice` and `self` receive the
/// profile's slice byte cap, while `input` and flat aliases receive the
/// envelope output byte cap, with all roots capped at `slice.max_records`.
#[must_use]
pub fn owned_row_expression_root_bounds(
    environment: &crate::ZenTypeEnv,
    limits: &ResourceLimitProfile,
) -> BTreeMap<String, RootCostBounds> {
    environment
        .variables()
        .keys()
        .map(|root| {
            let max_canonical_bytes = if root == "slice" || root == crate::SELF_VARIABLE {
                limits.slice.max_canonical_bytes
            } else {
                limits.envelope.max_output_bytes
            };
            (
                root.clone(),
                RootCostBounds {
                    max_canonical_bytes,
                    max_records: u64::from(limits.slice.max_records),
                },
            )
        })
        .collect()
}

/// Builds the input-only action limit profile matching action admission:
/// retains fuel ceilings while clamping `slice.max_canonical_bytes` to
/// `envelope.max_output_bytes`.
#[must_use]
pub fn action_input_expression_limits(limits: &ResourceLimitProfile) -> ResourceLimitProfile {
    let mut bounded = limits.clone();
    bounded.slice.max_canonical_bytes = bounded
        .slice
        .max_canonical_bytes
        .min(bounded.envelope.max_output_bytes);
    bounded
}

/// How an admitted expression runs in one environment for one expected type,
/// limit profile, root-bounds map, and [`TzdbBundle`].
///
/// Only [`Expression::prepare_admitted`] and its bounded/tzdb variants make
/// one, so its choice of evaluator cannot be forged. It pins the expression
/// source, tzdb digest, limit-profile + root-bounds digest, environment
/// fingerprint, and expected result type so admission and runtime prepare the
/// exact same compiled/bounded plan (`VAL-EXACT-1`).
#[derive(Clone, Debug)]
pub struct PreparedAdmission {
    source: String,
    tzdb_sha256: String,
    limits_bounds_sha256: String,
    env_sha256: String,
    expected: crate::Type,
    kind: Prepared,
}

impl PreparedAdmission {
    /// Returns the SHA-256 digest of the [`TzdbBundle`] this admission was bound to.
    #[must_use]
    pub fn tzdb_sha256(&self) -> &str {
        &self.tzdb_sha256
    }

    /// Returns the SHA-256 digest of the [`ResourceLimitProfile`] and root bounds
    /// this admission was bound to.
    #[must_use]
    pub fn limits_bounds_sha256(&self) -> &str {
        &self.limits_bounds_sha256
    }

    /// Returns the SHA-256 fingerprint of the [`ZenTypeEnv`](crate::ZenTypeEnv)
    /// this admission was bound to.
    #[must_use]
    pub fn env_sha256(&self) -> &str {
        &self.env_sha256
    }

    /// Returns the expected result [`Type`](crate::Type) this admission was bound to.
    #[must_use]
    pub const fn expected(&self) -> &crate::Type {
        &self.expected
    }
}

#[derive(Clone, Debug)]
enum Prepared {
    /// The plain metered evaluator.
    Plain,
    /// The exact profile, with the lowered expression it runs.
    Exact(Box<Expression>),
    /// The typed check or lowering refused; every evaluation returns this
    /// error and charges nothing.
    Refused(ExprError),
}

fn limits_bounds_digest(
    limits: &ResourceLimitProfile,
    root_bounds: Option<&BTreeMap<String, RootCostBounds>>,
) -> Result<String, ExprError> {
    let bounds_entries: Option<Vec<(&str, u64, u64)>> = root_bounds.map(|bounds| {
        bounds
            .iter()
            .map(|(root, bound)| (root.as_str(), bound.max_canonical_bytes, bound.max_records))
            .collect()
    });
    let limits_sha256 = limits
        .content_sha256()
        .map_err(|error| ExprError::Compile {
            message: format!("failed to fingerprint limit profile: {error}"),
        })?;
    norn_ir::canonical::domain_hash_hex(
        b"norn.expression-prepared-bounds/1\0",
        &(limits_sha256, bounds_entries),
    )
    .map_err(|error| ExprError::Compile {
        message: format!("failed to fingerprint admission bounds: {error}"),
    })
}

fn env_digest(env: &crate::ZenTypeEnv) -> Result<String, ExprError> {
    env.content_sha256().map_err(|error| ExprError::Compile {
        message: format!("failed to fingerprint type environment: {error}"),
    })
}

impl Expression {
    /// `VAL-ROUND`: check the shared type grammar and the declared exact-site profile.
    ///
    /// # Errors
    /// Returns structural/type findings or refusals from the exact arithmetic profile.
    pub fn check_typed(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
    ) -> Result<crate::CheckedExpression, Vec<crate::Diagnostic>> {
        self.check_typed_with(env, expected, &ResourceLimitProfile::norn_limits_v1())
    }

    /// `VAL-ROUND`: check the shared type grammar and the declared exact-site profile
    /// against an explicit resource limit profile, falling back to the plain profile
    /// when no exact decimal read, exact destination, or explicit three-argument
    /// `round(..., scale, mode)` site is present.
    ///
    /// # Errors
    /// Returns structural/type findings or refusals from the exact arithmetic profile.
    pub fn check_typed_with(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
    ) -> Result<crate::CheckedExpression, Vec<crate::Diagnostic>> {
        crate::check::check_typed_expression_in(
            self,
            env,
            expected,
            limits,
            None,
            TzdbBundle::default_bundle(),
        )
    }

    /// `VAL-ROUND`: [`Self::check_typed`] against an explicit versioned [`TzdbBundle`].
    ///
    /// # Errors
    /// Returns structural/type findings or refusals from the exact arithmetic profile.
    pub fn check_typed_in(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> Result<crate::CheckedExpression, Vec<crate::Diagnostic>> {
        crate::check::check_typed_expression_in(
            self,
            env,
            expected,
            &ResourceLimitProfile::norn_limits_v1(),
            None,
            tzdb,
        )
    }

    /// `VAL-ROUND`: check the shared type grammar and declared exact-site profile
    /// against explicit limit profile and per-root cost bounds.
    ///
    /// # Errors
    /// Returns structural/type findings or refusals from the exact arithmetic profile.
    pub fn check_typed_with_bounds(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: &BTreeMap<String, RootCostBounds>,
    ) -> Result<crate::CheckedExpression, Vec<crate::Diagnostic>> {
        self.check_typed_with_bounds_in(
            env,
            expected,
            limits,
            root_bounds,
            TzdbBundle::default_bundle(),
        )
    }

    /// `VAL-ROUND`: [`Self::check_typed_with_bounds`] against an explicit versioned
    /// [`TzdbBundle`].
    ///
    /// # Errors
    /// Returns structural/type findings or refusals from the exact arithmetic profile.
    pub fn check_typed_with_bounds_in(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: &BTreeMap<String, RootCostBounds>,
        tzdb: &TzdbBundle,
    ) -> Result<crate::CheckedExpression, Vec<crate::Diagnostic>> {
        crate::check::check_typed_expression_in(
            self,
            env,
            expected,
            limits,
            Some(root_bounds),
            tzdb,
        )
    }

    /// `VAL-EXACT-1`: the compile [`Self::evaluate_admitted_metered`] runs before
    /// evaluating, as an admission check. An expression this accepts compiles
    /// at every evaluation; one it refuses would refuse every evaluation.
    ///
    /// # Errors
    /// The exact profile's findings, when the expression needs that profile.
    pub fn check_admitted(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
    ) -> Result<(), Vec<crate::Diagnostic>> {
        self.check_admitted_in(env, expected, TzdbBundle::default_bundle())
    }

    /// `VAL-EXACT-1`: [`Self::check_admitted`] against an explicit versioned [`TzdbBundle`].
    ///
    /// # Errors
    /// The exact profile's findings, when the expression needs that profile.
    pub fn check_admitted_in(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> Result<(), Vec<crate::Diagnostic>> {
        let limits = ResourceLimitProfile::norn_limits_v1();
        if crate::check::requires_exact_profile(self, env, expected, &limits) {
            self.check_typed_in(env, expected, tzdb).map(|_| ())
        } else {
            Ok(())
        }
    }

    /// `VAL-EXACT-1`: the compile [`Self::evaluate_admitted_metered_with_bounds`]
    /// runs before evaluating, under explicit limit profile and per-root bounds.
    ///
    /// # Errors
    /// The exact profile's findings, when the expression needs that profile.
    pub fn check_admitted_with_bounds(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: &BTreeMap<String, RootCostBounds>,
    ) -> Result<(), Vec<crate::Diagnostic>> {
        self.check_admitted_with_bounds_in(
            env,
            expected,
            limits,
            root_bounds,
            TzdbBundle::default_bundle(),
        )
    }

    /// `VAL-EXACT-1`: [`Self::check_admitted_with_bounds`] against an explicit
    /// versioned [`TzdbBundle`].
    ///
    /// # Errors
    /// The exact profile's findings, when the expression needs that profile.
    pub fn check_admitted_with_bounds_in(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: &BTreeMap<String, RootCostBounds>,
        tzdb: &TzdbBundle,
    ) -> Result<(), Vec<crate::Diagnostic>> {
        if crate::check::requires_exact_profile(self, env, expected, limits) {
            self.check_typed_with_bounds_in(env, expected, limits, root_bounds, tzdb)
                .map(|_| ())
        } else {
            Ok(())
        }
    }

    /// `VAL-EXACT-1`: execute an admitted consumer while retaining legacy non-exact behavior.
    /// Admission owns static type/cost checks; every runtime path retains the same meter.
    /// Exact reads, destinations and explicit round sites still use the strict typed binding.
    #[must_use]
    pub fn evaluate_admitted_metered(
        &self,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
    ) -> EvaluationAttempt {
        self.evaluate_admitted_metered_in(
            context,
            budget,
            env,
            expected,
            TzdbBundle::default_bundle(),
        )
    }

    /// `VAL-EXACT-1`: [`Self::evaluate_admitted_metered`] with an explicit versioned
    /// [`TzdbBundle`].
    #[must_use]
    pub fn evaluate_admitted_metered_in(
        &self,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> EvaluationAttempt {
        let limits = ResourceLimitProfile::norn_limits_v1();
        self.run_prepared(
            &self.admission_kind(env, expected, &limits, None, tzdb),
            context,
            budget,
            env,
            expected,
            tzdb,
        )
    }

    /// `VAL-EXACT-1`: execute an admitted consumer with explicit limit profile
    /// and per-root cost bounds so exact-profile preparation matches admission.
    #[must_use]
    pub fn evaluate_admitted_metered_with_bounds(
        &self,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: &BTreeMap<String, RootCostBounds>,
    ) -> EvaluationAttempt {
        self.evaluate_admitted_metered_with_bounds_in(
            context,
            budget,
            env,
            expected,
            (limits, root_bounds),
            TzdbBundle::default_bundle(),
        )
    }

    /// `VAL-EXACT-1`: [`Self::evaluate_admitted_metered_with_bounds`] with an
    /// explicit versioned [`TzdbBundle`].
    #[must_use]
    pub fn evaluate_admitted_metered_with_bounds_in(
        &self,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        (limits, root_bounds): (&ResourceLimitProfile, &BTreeMap<String, RootCostBounds>),
        tzdb: &TzdbBundle,
    ) -> EvaluationAttempt {
        self.run_prepared(
            &self.admission_kind(env, expected, limits, Some(root_bounds), tzdb),
            context,
            budget,
            env,
            expected,
            tzdb,
        )
    }

    /// Decide once how [`Self::evaluate_admitted_metered`] runs this expression
    /// in `env` for `expected`: the exact-profile test, the typed check and the
    /// lowering depend only on those inputs, not on the evaluated values.
    #[must_use]
    pub fn prepare_admitted(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
    ) -> PreparedAdmission {
        self.prepare_admitted_in(env, expected, TzdbBundle::default_bundle())
    }

    /// [`Self::prepare_admitted`] against an explicit versioned [`TzdbBundle`].
    #[must_use]
    pub fn prepare_admitted_in(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> PreparedAdmission {
        let limits = ResourceLimitProfile::norn_limits_v1();
        self.build_prepared(env, expected, &limits, None, tzdb)
    }

    /// Decide once how [`Self::evaluate_admitted_metered_with_bounds`] runs this
    /// expression in `env` for `expected`, `limits`, and `root_bounds`.
    #[must_use]
    pub fn prepare_admitted_with_bounds(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: &BTreeMap<String, RootCostBounds>,
    ) -> PreparedAdmission {
        self.prepare_admitted_with_bounds_in(
            env,
            expected,
            limits,
            root_bounds,
            TzdbBundle::default_bundle(),
        )
    }

    /// [`Self::prepare_admitted_with_bounds`] against an explicit versioned
    /// [`TzdbBundle`].
    #[must_use]
    pub fn prepare_admitted_with_bounds_in(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: &BTreeMap<String, RootCostBounds>,
        tzdb: &TzdbBundle,
    ) -> PreparedAdmission {
        self.build_prepared(env, expected, limits, Some(root_bounds), tzdb)
    }

    fn build_prepared(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: Option<&BTreeMap<String, RootCostBounds>>,
        tzdb: &TzdbBundle,
    ) -> PreparedAdmission {
        let limits_bounds_sha256 = limits_bounds_digest(limits, root_bounds);
        let env_sha256 = env_digest(env);
        let (limits_bounds_sha256, env_sha256, kind) = match (limits_bounds_sha256, env_sha256) {
            (Ok(limits_bounds_sha256), Ok(env_sha256)) => (
                limits_bounds_sha256,
                env_sha256,
                self.admission_kind(env, expected, limits, root_bounds, tzdb),
            ),
            (Err(error), Ok(_) | Err(_)) | (Ok(_), Err(error)) => {
                (String::new(), String::new(), Prepared::Refused(error))
            }
        };
        PreparedAdmission {
            source: self.source().to_owned(),
            tzdb_sha256: tzdb.sha256().to_owned(),
            limits_bounds_sha256,
            env_sha256,
            expected: expected.clone(),
            kind,
        }
    }

    fn admission_kind(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: Option<&BTreeMap<String, RootCostBounds>>,
        tzdb: &TzdbBundle,
    ) -> Prepared {
        if crate::check::requires_exact_profile(self, env, expected, limits) {
            self.prepare_typed(env, expected, limits, root_bounds, tzdb)
        } else {
            Prepared::Plain
        }
    }

    /// Evaluate with a [`PreparedAdmission`] this expression produced for the
    /// same `env` and `expected`. Equal to [`Self::evaluate_admitted_metered`]
    /// or [`Self::evaluate_typed_metered`], whichever prepared it.
    #[must_use]
    pub fn evaluate_prepared(
        &self,
        prepared: &PreparedAdmission,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
    ) -> EvaluationAttempt {
        self.evaluate_prepared_in(
            prepared,
            context,
            budget,
            env,
            expected,
            TzdbBundle::default_bundle(),
        )
    }

    /// [`Self::evaluate_prepared`] with an explicit versioned [`TzdbBundle`].
    #[must_use]
    pub fn evaluate_prepared_in(
        &self,
        prepared: &PreparedAdmission,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> EvaluationAttempt {
        if let Some(mismatch) = self.verify_prepared_header(prepared, env, expected, tzdb) {
            return mismatch;
        }
        self.run_prepared(&prepared.kind, context, budget, env, expected, tzdb)
    }

    /// Evaluate with a [`PreparedAdmission`] and additionally verify that it
    /// was bound to the exact `limits` and `root_bounds`.
    #[must_use]
    pub fn evaluate_prepared_with_bounds(
        &self,
        prepared: &PreparedAdmission,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        bounds: (&ResourceLimitProfile, &BTreeMap<String, RootCostBounds>),
    ) -> EvaluationAttempt {
        self.evaluate_prepared_with_bounds_in(
            prepared,
            context,
            budget,
            (env, expected),
            bounds,
            TzdbBundle::default_bundle(),
        )
    }

    /// [`Self::evaluate_prepared_with_bounds`] with an explicit versioned
    /// [`TzdbBundle`].
    #[must_use]
    pub fn evaluate_prepared_with_bounds_in(
        &self,
        prepared: &PreparedAdmission,
        context: &Value,
        budget: EvaluationBudget,
        (env, expected): (&crate::ZenTypeEnv, &crate::Type),
        (limits, root_bounds): (&ResourceLimitProfile, &BTreeMap<String, RootCostBounds>),
        tzdb: &TzdbBundle,
    ) -> EvaluationAttempt {
        if let Some(mismatch) = self.verify_prepared_header(prepared, env, expected, tzdb) {
            return mismatch;
        }
        let expected_bounds_sha = match limits_bounds_digest(limits, Some(root_bounds)) {
            Ok(digest) => digest,
            Err(error) => {
                return EvaluationAttempt {
                    result: Err(error),
                    units_used: 0,
                };
            }
        };
        if prepared.limits_bounds_sha256 != expected_bounds_sha {
            return EvaluationAttempt {
                result: Err(ExprError::Compile {
                    message: format!(
                        "the prepared admission bounds digest `{}` does not match `{expected_bounds_sha}`",
                        prepared.limits_bounds_sha256
                    ),
                }),
                units_used: 0,
            };
        }
        self.run_prepared(&prepared.kind, context, budget, env, expected, tzdb)
    }

    fn verify_prepared_header(
        &self,
        prepared: &PreparedAdmission,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> Option<EvaluationAttempt> {
        if prepared.source != self.source() {
            return Some(EvaluationAttempt {
                result: Err(ExprError::Compile {
                    message: format!(
                        "the prepared admission is for `{}`, not `{}`",
                        prepared.source,
                        self.source()
                    ),
                }),
                units_used: 0,
            });
        }
        if prepared.tzdb_sha256 != tzdb.sha256() {
            return Some(EvaluationAttempt {
                result: Err(ExprError::TzdbMismatch {
                    admitted: prepared.tzdb_sha256.clone(),
                    evaluated: tzdb.sha256().to_owned(),
                }),
                units_used: 0,
            });
        }
        if prepared.expected != *expected {
            return Some(EvaluationAttempt {
                result: Err(ExprError::Compile {
                    message: format!(
                        "the prepared admission expected type `{}` does not match `{expected}`",
                        prepared.expected
                    ),
                }),
                units_used: 0,
            });
        }
        if !prepared.env_sha256.is_empty() {
            match env_digest(env) {
                Ok(evaluated_env_sha) if evaluated_env_sha == prepared.env_sha256 => {}
                Ok(evaluated_env_sha) => {
                    return Some(EvaluationAttempt {
                        result: Err(ExprError::Compile {
                            message: format!(
                                "the prepared admission environment digest `{}` does not match `{evaluated_env_sha}`",
                                prepared.env_sha256
                            ),
                        }),
                        units_used: 0,
                    });
                }
                Err(error) => {
                    return Some(EvaluationAttempt {
                        result: Err(error),
                        units_used: 0,
                    });
                }
            }
        }
        None
    }

    fn run_prepared(
        &self,
        kind: &Prepared,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> EvaluationAttempt {
        match kind {
            Prepared::Plain => self.evaluate_metered_in(context, budget, tzdb),
            Prepared::Refused(error) => EvaluationAttempt {
                result: Err(error.clone()),
                units_used: 0,
            },
            Prepared::Exact(lowered) => {
                let mut attempt = lowered.evaluate_exact_site(context, budget, None, false, tzdb);
                if let Ok(evaluation) = &mut attempt.result
                    && let Err(error) =
                        crate::expression::materialize(expected, env, &mut evaluation.value)
                {
                    attempt.result = Err(error);
                }
                attempt
            }
        }
    }

    fn prepare_typed(
        &self,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        limits: &ResourceLimitProfile,
        root_bounds: Option<&BTreeMap<String, RootCostBounds>>,
        tzdb: &TzdbBundle,
    ) -> Prepared {
        let checked = match crate::check::check_typed_expression_in(
            self,
            env,
            expected,
            limits,
            root_bounds,
            tzdb,
        ) {
            Ok(checked) => checked,
            Err(found) => {
                return Prepared::Refused(ExprError::Compile {
                    message: found
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; "),
                });
            }
        };
        if checked.uses_exact_arithmetic() {
            match Self::compile(checked.runtime_source()) {
                Ok(lowered) => Prepared::Exact(Box::new(lowered)),
                Err(error) => Prepared::Refused(error),
            }
        } else {
            Prepared::Plain
        }
    }

    /// `VAL-EXACT-1` / `VAL-ROUND`: bind admission and execution to the same source
    /// and declared environment; plain Number retains its existing evaluator.
    #[must_use]
    pub fn evaluate_typed_metered(
        &self,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
    ) -> EvaluationAttempt {
        self.evaluate_typed_metered_in(context, budget, env, expected, TzdbBundle::default_bundle())
    }

    /// `VAL-EXACT-1` / `VAL-ROUND`: [`Self::evaluate_typed_metered`] with an
    /// explicit versioned [`TzdbBundle`].
    #[must_use]
    pub fn evaluate_typed_metered_in(
        &self,
        context: &Value,
        budget: EvaluationBudget,
        env: &crate::ZenTypeEnv,
        expected: &crate::Type,
        tzdb: &TzdbBundle,
    ) -> EvaluationAttempt {
        let limits = ResourceLimitProfile::norn_limits_v1();
        self.run_prepared(
            &self.prepare_typed(env, expected, &limits, None, tzdb),
            context,
            budget,
            env,
            expected,
            tzdb,
        )
    }
}
