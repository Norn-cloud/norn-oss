//! Admission stages and their shared proposed-state projection.
mod edges;
mod law_links;
mod law_subjects;
mod overlay_core;
mod path_equations;
mod post_state;
mod pre;
mod stages;

pub(crate) use law_links::{CommitLinks, MAX_LINK_LAW_SUBJECTS};
pub(crate) use law_subjects::linked_subjects;
pub use path_equations::check_live_path_equation;
pub(crate) use post_state::{PostState, Projection};
pub use pre::{check_commit_identifiers, check_fact_key_identity};
pub(crate) use pre::{check_source_markers, recreates_observed_source};
pub(crate) use stages::{check_commit_local, check_commit_local_with_audit};
