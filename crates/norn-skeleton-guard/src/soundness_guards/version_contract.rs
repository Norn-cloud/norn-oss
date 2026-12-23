pub(super) struct Pin {
    pub(super) key: &'static str,
    pub(super) path: &'static str,
    pub(super) sha256: &'static str,
    pub(super) required: &'static [&'static str],
}

pub(super) struct Evidence {
    pub(super) claim: &'static str,
    pub(super) theorem: &'static str,
    pub(super) definition: &'static str,
    pub(super) bits: u32,
    pub(super) boundary_cases: &'static [&'static str],
    pub(super) grade: &'static str,
    pub(super) revision: &'static str,
    pub(super) run: &'static str,
    pub(super) verifier: &'static str,
    pub(super) assumptions: &'static str,
    pub(super) negative_control: &'static str,
    pub(super) retirement: &'static str,
}

pub(super) const SYMBOL: &str = "checked_next_version";
pub(super) const POSTCONDITION: &str = "successor(version, r)";
pub(super) const SUCCESS: &str = "Some(next) => next as int == version as int + 1";
pub(super) const EXHAUSTION: &str = "None => version == u64::MAX";

pub(super) const PINS: [Pin; 6] = [
    Pin {
        key: "production",
        path: "crates/norn-kernel/src/version_check.rs",
        sha256: "23704bcf93aed5572c32ac8c82fee14f2e9d1d04032d045e6f326f72ff1270cc",
        required: &["version.checked_add(1)"],
    },
    Pin {
        key: "publicCaller",
        path: "crates/norn-kernel/src/cell_host.rs",
        sha256: "ece9ca7efabc14fcbb1acef64844f0b71641ad207d6c02e990a8d8cc59315592",
        required: &[
            "pub const fn checked_next(self) -> Option<Self>",
            "match crate::version_check::checked_next_version(self.0)",
            "Some(value) => Some(Self(value))",
            "None => None",
            "assert!(FactVersion(u64::MAX).checked_next().is_none())",
        ],
    },
    Pin {
        key: "formal",
        path: "verification/kernel-l1/VersionProof.lean",
        sha256: "eec4520d73f7c636cb03fa981bbe2cc0b285b036deb93f662eb934f6422828ff",
        required: &[
            "U64.checked_add",
            "nextVersion",
            "theorem version_correspondence",
            "#print axioms Norn.KernelL1.version_correspondence",
        ],
    },
    Pin {
        key: "reference",
        path: "verification/kernel-l1/Reference.lean",
        sha256: "573ed8fdb64dd21b1c5df16a4a54674fae5f5ed00e1aedac190a2698eb75b5ab",
        required: &[
            "def maxVersion : Nat",
            "def nextVersion (version : Nat) : Option Nat",
        ],
    },
    Pin {
        key: "audit",
        path: "verification/kernel-l1/Audit.lean",
        sha256: "03288561b474a5ba81c124eda40e6480b21d2ff2096c235b65c5b850627b858d",
        required: &["#print axioms Norn.KernelL1.overflow_refused"],
    },
    Pin {
        key: "leanToolchain",
        path: "verification/kernel-l1/lean-toolchain",
        sha256: "d5edba4e4b8faad9c1baeadb265716d20d03be4d1a2647dc5e35b0c0325bea7b",
        required: &["leanprover/lean4:v4.34.1"],
    },
];

pub(super) const EVIDENCE: Evidence = Evidence {
    claim: "checked_next_version implements an injective u64 successor with explicit exhaustion refusal",
    theorem: "version_correspondence",
    definition: "nextVersion",
    bits: 64,
    boundary_cases: &["0", "1", "MAX-2", "MAX-1", "MAX"],
    grade: "checked proof for the production Verus module at the recorded revision. Structural correspondence for the public caller. Lean extraction replay remains unconfirmed.",
    revision: "a5e4f0c06de92a1719a5436e4aa2372d62cb7553",
    run: "https://github.com/Norn-cloud/norn-oss/actions/runs/49046593497/job/150865375313",
    verifier: "Verus 0.2026.11.22.1ce6a59 with --no-cheating and verus::untrusted, four verified and zero errors in version_check.rs",
    assumptions: "Verus checked_add specification and solver. FactVersion delegates to the checked function and preserves both Option branches. The five public boundary assertions are compile-time samples, not a proof of extraction.",
    negative_control: "version_contract_rejects_drift checks detached or weakened postconditions, wrapping, and missing Verus selection independently of the source hash. Wrapping must also fail the compile-time MAX assertion.",
    retirement: "retain VersionProof.lean until an executable replacement checks the same theorem and failure semantics",
};
