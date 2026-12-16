#[doc = " The checker tier a code belongs to (2026-08-27 ruling, \"Tiers\")."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    #[doc = " Authoring syntax, names, advisory types, module resolution, limits."]
    T0,
    #[doc = " Builder construction (arguments, enums, ranges, local ids, ZEN parse)."]
    T1,
    #[doc = " Per-artifact IR validation."]
    T2,
    #[doc = " Artifact-set and graph semantics."]
    T3,
    #[doc = " BAC plan (compatibility diff, monotonicity, approvals)."]
    T4,
    #[doc = " Activation (re-run T2–T4 on exact bytes, verify plan and evidence)."]
    T5,
    #[doc = " Runtime/commit (input validation, scope, CAS, idempotency, receipts)."]
    T6,
    #[doc = " Gateway/edge."]
    T7,
}

impl Tier {
    #[doc = " The tier label (`\"T2\"`)."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::T0 => "T0",
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
            Self::T4 => "T4",
            Self::T5 => "T5",
            Self::T6 => "T6",
            Self::T7 => "T7",
        }
    }
}
