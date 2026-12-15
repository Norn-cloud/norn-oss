//! Frozen v2 data contracts: pure data shared by the v2 checker, kernel and
//! certificate tracks.
//!
//! Nothing here validates or evaluates; every check over these types lives in
//! `norn-checker` or `norn-kernel`. Embedded rules use
//! [`self::core::RulePayloadV3`] with `ruleVersion: "3"` and a required
//! structured program. A text body alongside or instead of the program is
//! invalid. [`claims::ActionContractV2`] carries `actionVersion: "2"`.
//!
//! Dense ids ([`idx`]) are program-local and in-memory: canonical artifacts and
//! receipts keep names, and [`proof::OriginMap`] maps canonical paths back to
//! source out of band.
//!
//! - [`idx`]: dense `u32` ids and the checked [`idx::IdxVec`].
//! - [`ty`]: refined core types.
//! - [`self::core`]: the typed A-normal-form program, read paths and footprints.
//! - [`matching`]: match tables, patterns and coverage reports.
//! - [`label`]: symbolic information-flow labels and summaries.
//! - [`integrity`]: the Verus-checked trusted/untrusted integrity lattice.
//! - [`claims`]: durable resource claims and the v2 action contract.
//! - [`closure`]: local closed-world policies and three-valued truth.
//! - [`owa`]: open-world claim graphs and the unified [`owa::EpistemicEnvelope`].
//! - [`proof`]: certificates, outcomes, origins and diagnostic witnesses.
//! - [`view`]: Tier-2 relational views whose predicates are core programs.

pub mod claims;
pub mod closure;
pub mod connector_function;
pub mod core;
pub mod idx;
pub mod ingress;
pub mod integrity;
pub mod label;
pub mod matching;
pub mod owa;
pub mod proof;
pub mod row;
pub mod timer;
pub mod ty;
pub mod view;

pub use ingress::{ActionSpec, ActionSpecError, V2_EXTENSION_SLOT, V2ActionEnvelope};
