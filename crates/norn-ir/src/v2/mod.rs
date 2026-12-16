#![doc = " Frozen v2 data contracts: pure data shared by the v2 checker, kernel and"]
#![doc = " certificate tracks."]
#![doc = ""]
#![doc = " Nothing here validates or evaluates; every check over these types lives in"]
#![doc = " `norn-checker` or `norn-kernel`. Embedded rules use"]
#![doc = " [`self::core::RulePayloadV3`] with `ruleVersion: \"3\"` and a required"]
#![doc = " structured program. A text body alongside or instead of the program is"]
#![doc = " invalid. [`claims::ActionContractV2`] carries `actionVersion: \"2\"`."]
#![doc = ""]
#![doc = " Dense ids ([`idx`]) are program-local and in-memory: canonical artifacts and"]
#![doc = " receipts keep names, and [`proof::OriginMap`] maps canonical paths back to"]
#![doc = " source out of band."]
#![doc = ""]
#![doc = " - [`idx`]: dense `u32` ids and the checked [`idx::IdxVec`]."]
#![doc = " - [`ty`]: refined core types."]
#![doc = " - [`self::core`]: the typed A-normal-form program, read paths and footprints."]
#![doc = " - [`matching`]: match tables, patterns and coverage reports."]
#![doc = " - [`label`]: symbolic information-flow labels and summaries."]
#![doc = " - [`integrity`]: the Verus-checked trusted/untrusted integrity lattice."]
#![doc = " - [`claims`]: durable resource claims and the v2 action contract."]
#![doc = " - [`closure`]: local closed-world policies and three-valued truth."]
#![doc = " - [`owa`]: open-world claim graphs and the unified [`owa::EpistemicEnvelope`]."]
#![doc = " - [`proof`]: certificates, outcomes, origins and diagnostic witnesses."]
#![doc = " - [`view`]: Tier-2 relational views whose predicates are core programs."]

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
