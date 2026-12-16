#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
const MAX_SITE_SCALE: u8 = 18_u8;

pub const MAX_SCALED_SCALE: u8 = MAX_SITE_SCALE;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct RoundingSite<M> {
    pub scale: u8,
    pub rounding: M,
}

#[cfg(not(verus_keep_ghost))]
impl<M> RoundingSite<M> {
    #[must_use]
    pub const fn new(scale: u8, rounding: M) -> Self {
        Self { scale, rounding }
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum RoundingSiteRefusal {
    RoundingUndeclared,
    InvalidSiteScale,
}

#[cfg(not(verus_keep_ghost))]
impl RoundingSiteRefusal {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RoundingUndeclared => "rounding must be declared",
            Self::InvalidSiteScale => "invalid exact site scale",
        }
    }

    #[must_use]
    pub const fn message(self) -> &'static str {
        self.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl From<RoundingSiteRefusal> for &'static str {
    fn from(refusal: RoundingSiteRefusal) -> Self {
        refusal.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::fmt::Display for RoundingSiteRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::error::Error for RoundingSiteRefusal {}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ExactScaleOp {
    Add,
    Subtract,
    Multiply,
    Divide,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ExactScaleRefusal {
    ExactScaleOverflow,
    ExactScaleExceeded,
    NeedsRoundingSite,
}

#[cfg(not(verus_keep_ghost))]
impl ExactScaleRefusal {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExactScaleOverflow => "exact result scale overflow",
            Self::ExactScaleExceeded => "exact result scale exceeds 18",
            Self::NeedsRoundingSite => "operation requires a declared result scale and rounding",
        }
    }

    #[must_use]
    pub const fn message(self) -> &'static str {
        self.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl From<ExactScaleRefusal> for &'static str {
    fn from(refusal: ExactScaleRefusal) -> Self {
        refusal.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::fmt::Display for ExactScaleRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::error::Error for ExactScaleRefusal {}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn max_int(a: int, b: int) -> int {
        if a >= b { a } else { b }
    }

    pub open spec fn rounding_site_spec<M>(
        scale: u8,
        mode: Option<M>,
        inherited: Option<RoundingSite<M>>,
        exact: bool,
    ) -> Result<Option<RoundingSite<M>>, RoundingSiteRefusal> {
        match (mode, inherited) {
            (Some(explicit), _) => {
                if scale as int <= 18 {
                    Ok(Some(RoundingSite { scale, rounding: explicit }))
                } else {
                    Err(RoundingSiteRefusal::InvalidSiteScale)
                }
            }
            (None, Some(site)) => {
                if scale as int <= 18 {
                    Ok(Some(RoundingSite { scale, rounding: site.rounding }))
                } else {
                    Err(RoundingSiteRefusal::InvalidSiteScale)
                }
            }
            (None, None) => {
                if exact {
                    Err(RoundingSiteRefusal::RoundingUndeclared)
                } else {
                    Ok(None)
                }
            }
        }
    }

    pub open spec fn project_exact_scale(result: Result<u8, ExactScaleRefusal>) -> Option<int> {
        match result {
            Ok(scale) => Some(scale as int),
            Err(_) => None,
        }
    }

    pub open spec fn exact_result_scale_spec(op: ExactScaleOp, a: int, b: int) -> Option<int> {
        match op {
            ExactScaleOp::Add | ExactScaleOp::Subtract => {
                let s = max_int(a, b);
                if s <= 18 {
                    Some(s)
                } else {
                    None
                }
            }
            ExactScaleOp::Multiply => {
                if a + b <= 18 {
                    Some(a + b)
                } else {
                    None
                }
            }
            ExactScaleOp::Divide => None,
        }
    }

    pub open spec fn exact_result_scale_typed_spec(
        op: ExactScaleOp,
        a: u8,
        b: u8,
    ) -> Result<u8, ExactScaleRefusal> {
        match op {
            ExactScaleOp::Add | ExactScaleOp::Subtract => {
                let s = if a >= b { a } else { b };
                if s as int <= 18 {
                    Ok(s)
                } else {
                    Err(ExactScaleRefusal::ExactScaleExceeded)
                }
            }
            ExactScaleOp::Multiply => {
                if a as int + b as int > u8::MAX as int {
                    Err(ExactScaleRefusal::ExactScaleOverflow)
                } else if a as int + b as int <= 18 {
                    Ok((a as int + b as int) as u8)
                } else {
                    Err(ExactScaleRefusal::ExactScaleExceeded)
                }
            }
            ExactScaleOp::Divide => Err(ExactScaleRefusal::NeedsRoundingSite),
        }
    }

    pub proof fn rounding_site_explicit_overrides_inherited<M>(
        scale: u8,
        explicit: M,
        inherited: Option<RoundingSite<M>>,
        exact: bool,
    )
        ensures
            rounding_site_spec(scale, Some(explicit), inherited, exact) == if scale as int <= 18 {
                Ok(Some(RoundingSite { scale, rounding: explicit }))
            } else {
                Err(RoundingSiteRefusal::InvalidSiteScale)
            },
            rounding_site_spec(scale, Some(explicit), inherited, exact)
                == rounding_site_spec(scale, Some(explicit), None, false),
    {}

    pub proof fn rounding_site_inherits_mode_not_scale<M>(
        scale: u8,
        site: RoundingSite<M>,
        exact: bool,
    )
        ensures
            rounding_site_spec(scale, None, Some(site), exact) == if scale as int <= 18 {
                Ok(Some(RoundingSite { scale, rounding: site.rounding }))
            } else {
                Err(RoundingSiteRefusal::InvalidSiteScale)
            },
            rounding_site_spec(scale, None, Some(site), exact)
                == rounding_site_spec(scale, Some(site.rounding), None, false),
    {}

    pub proof fn rounding_site_absent_never_rounds<M>(scale: u8, exact: bool)
        ensures
            match rounding_site_spec::<M>(scale, None, None, exact) {
                Ok(Some(_)) => false,
                Ok(None) | Err(_) => true,
            },
            rounding_site_spec::<M>(scale, None, None, exact)
                != Err(RoundingSiteRefusal::InvalidSiteScale),
            (rounding_site_spec::<M>(scale, None, None, exact)
                == Err(RoundingSiteRefusal::RoundingUndeclared)) <==> exact,
            (rounding_site_spec::<M>(scale, None, None, exact) == Ok(None)) <==> !exact,
    {}

    pub proof fn rounding_site_refusal_precedence<M>(
        scale: u8,
        mode: Option<M>,
        inherited: Option<RoundingSite<M>>,
        exact: bool,
    )
        ensures
            (rounding_site_spec(scale, mode, inherited, exact)
                == Err(RoundingSiteRefusal::RoundingUndeclared))
                <==> (mode is None && inherited is None && exact),
            (rounding_site_spec(scale, mode, inherited, exact)
                == Err(RoundingSiteRefusal::InvalidSiteScale))
                <==> ((mode is Some || inherited is Some) && scale as int > 18),
            (rounding_site_spec(scale, mode, inherited, exact) == Ok(None))
                <==> (mode is None && inherited is None && !exact),
            match rounding_site_spec(scale, mode, inherited, exact) {
                Ok(Some(site)) => site.scale == scale && site.scale as int <= 18,
                Ok(None) | Err(_) => true,
            },
    {}

    pub proof fn exact_result_scale_typed_projects_to_spec(op: ExactScaleOp, a: u8, b: u8)
        ensures
            project_exact_scale(exact_result_scale_typed_spec(op, a, b))
                == exact_result_scale_spec(op, a as int, b as int),
    {}

    pub proof fn exact_result_scale_commutative(op: ExactScaleOp, a: u8, b: u8)
        ensures
            exact_result_scale_typed_spec(op, a, b) == exact_result_scale_typed_spec(op, b, a),
            exact_result_scale_spec(op, a as int, b as int)
                == exact_result_scale_spec(op, b as int, a as int),
    {}

    pub proof fn exact_result_scale_add_eq_subtract(a: u8, b: u8)
        ensures
            exact_result_scale_typed_spec(ExactScaleOp::Add, a, b)
                == exact_result_scale_typed_spec(ExactScaleOp::Subtract, a, b),
            exact_result_scale_spec(ExactScaleOp::Add, a as int, b as int)
                == exact_result_scale_spec(ExactScaleOp::Subtract, a as int, b as int),
    {}

    pub proof fn exact_result_scale_refusal_precedence(op: ExactScaleOp, a: u8, b: u8)
        ensures
            (exact_result_scale_typed_spec(op, a, b) == Err(ExactScaleRefusal::NeedsRoundingSite))
                <==> (op == ExactScaleOp::Divide),
            (exact_result_scale_typed_spec(op, a, b) == Err(ExactScaleRefusal::ExactScaleOverflow))
                <==> (op == ExactScaleOp::Multiply && a as int + b as int > u8::MAX as int),
            (exact_result_scale_typed_spec(op, a, b) == Err(ExactScaleRefusal::ExactScaleExceeded))
                <==> (((op == ExactScaleOp::Add || op == ExactScaleOp::Subtract)
                    && max_int(a as int, b as int) > 18)
                    || (op == ExactScaleOp::Multiply
                        && 18 < a as int + b as int
                        && a as int + b as int <= u8::MAX as int)),
            match exact_result_scale_typed_spec(op, a, b) {
                Ok(scale) => {
                    scale as int <= 18
                        && a <= scale
                        && b <= scale
                        && op != ExactScaleOp::Divide
                }
                Err(_) => true,
            },
    {}

    proof fn policy_boundary_witnesses()
        ensures
            rounding_site_spec(0_u8, Some(0_u8), None, false)
                == Ok(Some(RoundingSite { scale: 0_u8, rounding: 0_u8 })),
            rounding_site_spec(
                18_u8,
                Some(1_u8),
                Some(RoundingSite { scale: 2_u8, rounding: 0_u8 }),
                true,
            ) == Ok(Some(RoundingSite { scale: 18_u8, rounding: 1_u8 })),
            rounding_site_spec(
                18_u8,
                Some(2_u8),
                Some(RoundingSite { scale: 28_u8, rounding: 4_u8 }),
                false,
            ) == Ok(Some(RoundingSite { scale: 18_u8, rounding: 2_u8 })),
            rounding_site_spec(
                19_u8,
                Some(3_u8),
                Some(RoundingSite { scale: 2_u8, rounding: 0_u8 }),
                true,
            ) == Err(RoundingSiteRefusal::InvalidSiteScale),
            rounding_site_spec(u8::MAX, Some(4_u8), None, false)
                == Err(RoundingSiteRefusal::InvalidSiteScale),
            rounding_site_spec(
                18_u8,
                None,
                Some(RoundingSite { scale: 28_u8, rounding: 4_u8 }),
                true,
            ) == Ok(Some(RoundingSite { scale: 18_u8, rounding: 4_u8 })),
            rounding_site_spec(
                19_u8,
                None,
                Some(RoundingSite { scale: 2_u8, rounding: 0_u8 }),
                false,
            ) == Err(RoundingSiteRefusal::InvalidSiteScale),
            rounding_site_spec::<u8>(2_u8, None, None, false) == Ok(None),
            rounding_site_spec::<u8>(19_u8, None, None, false) == Ok(None),
            rounding_site_spec::<u8>(2_u8, None, None, true)
                == Err(RoundingSiteRefusal::RoundingUndeclared),
            rounding_site_spec::<u8>(19_u8, None, None, true)
                == Err(RoundingSiteRefusal::RoundingUndeclared),
            rounding_site_spec::<u8>(u8::MAX, None, None, true)
                == Err(RoundingSiteRefusal::RoundingUndeclared),
            exact_result_scale_typed_spec(ExactScaleOp::Add, 0_u8, 0_u8) == Ok(0_u8),
            exact_result_scale_typed_spec(ExactScaleOp::Add, 18_u8, 0_u8) == Ok(18_u8),
            exact_result_scale_typed_spec(ExactScaleOp::Add, 19_u8, 0_u8)
                == Err(ExactScaleRefusal::ExactScaleExceeded),
            exact_result_scale_typed_spec(ExactScaleOp::Subtract, 4_u8, 18_u8) == Ok(18_u8),
            exact_result_scale_typed_spec(ExactScaleOp::Subtract, 18_u8, 19_u8)
                == Err(ExactScaleRefusal::ExactScaleExceeded),
            exact_result_scale_typed_spec(ExactScaleOp::Multiply, 9_u8, 9_u8) == Ok(18_u8),
            exact_result_scale_typed_spec(ExactScaleOp::Multiply, 18_u8, 0_u8) == Ok(18_u8),
            exact_result_scale_typed_spec(ExactScaleOp::Multiply, 9_u8, 10_u8)
                == Err(ExactScaleRefusal::ExactScaleExceeded),
            exact_result_scale_typed_spec(ExactScaleOp::Multiply, 200_u8, 55_u8)
                == Err(ExactScaleRefusal::ExactScaleExceeded),
            exact_result_scale_typed_spec(ExactScaleOp::Multiply, 200_u8, 56_u8)
                == Err(ExactScaleRefusal::ExactScaleOverflow),
            exact_result_scale_typed_spec(ExactScaleOp::Multiply, u8::MAX, 1_u8)
                == Err(ExactScaleRefusal::ExactScaleOverflow),
            exact_result_scale_typed_spec(ExactScaleOp::Divide, 0_u8, 0_u8)
                == Err(ExactScaleRefusal::NeedsRoundingSite),
            exact_result_scale_typed_spec(ExactScaleOp::Divide, 19_u8, 19_u8)
                == Err(ExactScaleRefusal::NeedsRoundingSite),
            exact_result_scale_typed_spec(ExactScaleOp::Divide, u8::MAX, u8::MAX)
                == Err(ExactScaleRefusal::NeedsRoundingSite),
            exact_result_scale_spec(ExactScaleOp::Multiply, 200, 56) is None,
            exact_result_scale_spec(ExactScaleOp::Divide, 2, 2) is None,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("rounding_site_correct")]
    r == rounding_site_spec(scale, mode, inherited, exact),
    (r == Err(RoundingSiteRefusal::RoundingUndeclared))
        <==> (mode is None && inherited is None && exact),
    (r == Err(RoundingSiteRefusal::InvalidSiteScale))
        <==> ((mode is Some || inherited is Some) && scale as int > 18),
    (r == Ok(None))
        <==> (mode is None && inherited is None && !exact),
    match r {
        Ok(Some(site)) => site.scale == scale && site.scale as int <= 18,
        Ok(None) | Err(_) => true,
    },
))]
pub const fn rounding_site<M: Copy>(
    scale: u8,
    mode: Option<M>,
    inherited: Option<RoundingSite<M>>,
    exact: bool,
) -> Result<Option<RoundingSite<M>>, RoundingSiteRefusal> {
    let rounding = match (mode, inherited) {
        (Some(explicit), _) => explicit,
        (None, Some(site)) => site.rounding,
        (None, None) => {
            if exact {
                return Err(RoundingSiteRefusal::RoundingUndeclared);
            }
            return Ok(None);
        }
    };
    if scale > MAX_SITE_SCALE {
        return Err(RoundingSiteRefusal::InvalidSiteScale);
    }
    Ok(Some(RoundingSite { scale, rounding }))
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("exact_result_scale_correct")]
    r == exact_result_scale_typed_spec(op, a, b),
    project_exact_scale(r) == exact_result_scale_spec(op, a as int, b as int),
    (r == Err(ExactScaleRefusal::NeedsRoundingSite)) <==> (op == ExactScaleOp::Divide),
    (r == Err(ExactScaleRefusal::ExactScaleOverflow))
        <==> (op == ExactScaleOp::Multiply && a as int + b as int > u8::MAX as int),
    (r == Err(ExactScaleRefusal::ExactScaleExceeded))
        <==> (((op == ExactScaleOp::Add || op == ExactScaleOp::Subtract)
            && max_int(a as int, b as int) > 18)
            || (op == ExactScaleOp::Multiply
                && 18 < a as int + b as int
                && a as int + b as int <= u8::MAX as int)),
    match r {
        Ok(scale) => {
            scale as int <= 18 && a <= scale && b <= scale && op != ExactScaleOp::Divide
        }
        Err(_) => true,
    },
))]
pub const fn exact_result_scale(op: ExactScaleOp, a: u8, b: u8) -> Result<u8, ExactScaleRefusal> {
    let scale = match op {
        ExactScaleOp::Add | ExactScaleOp::Subtract => {
            if a >= b {
                a
            } else {
                b
            }
        }
        ExactScaleOp::Multiply => match a.checked_add(b) {
            Some(sum) => sum,
            None => return Err(ExactScaleRefusal::ExactScaleOverflow),
        },
        ExactScaleOp::Divide => return Err(ExactScaleRefusal::NeedsRoundingSite),
    };
    if scale <= MAX_SITE_SCALE {
        Ok(scale)
    } else {
        Err(ExactScaleRefusal::ExactScaleExceeded)
    }
}
