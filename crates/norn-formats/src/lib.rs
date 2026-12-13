//! `norn-formats`: one reader per format family, from source bytes to
//! `SourceSchemaIR`, with a loss report for every source element; files only.
//!
//! Ring 1 — native driver and host perimeter; see `README.md` for the allowed
//! and forbidden dependencies. Every reader is a pure function from source
//! bytes and typed configuration to typed artifacts and diagnostics: no
//! network, no file system, no clock. Readers know formats, never standards:
//! a standard or system (UBL, ISO 20022, Peppol, a tax authority's schema) is
//! a declarative pack that pins its originals and maps them to the ontology.
//!
//! - [`contract`]: the shared [`SchemaImporter`] trait, its typed output, and
//!   the [`LossReport`] every reader fills from a source inventory.
//! - [`xsd`]: the XML Schema reader.
//! - [`owl`]: the OWL 2 reader (an RDF graph as canonical N-Triples →
//!   interfaces), over the bounded [`ntriples`] parser.
//! - [`manifest`]: a pack's source-reading manifest over its pinned
//!   originals.
//! - [`pack`]: the format-independent projection a pack's generated
//!   `Norn.sourceSchema` module carries.
//! - [`type_tables`]: deterministic type tables as `RuleIR` v2 decision
//!   tables evaluated through `norn_expr::decision`.
//! - [`codes`]: the reader diagnostic code registry.

#[cfg(test)]
fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};
    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled);
    Hegel::new(property)
        .settings(settings.suppress_health_check([HealthCheck::TooSlow]))
        .run();
}

pub mod codes;
pub mod contract;
pub mod manifest;
pub mod ntriples;
/// OWL 2 reader.
pub mod owl;
pub mod owl_align;
mod owl_lower;
mod owl_model;
pub mod pack;
pub mod type_tables;
/// XML Schema reader.
pub mod xsd;

mod xsd_profile;
mod xsd_projection;

pub use contract::{
    ArtifactLayer, Disposition, DropReason, Facet, ImportProvenance, LossEntry, LossReport,
    NornHome, SchemaImport, SchemaImporter, SourceElement,
};
