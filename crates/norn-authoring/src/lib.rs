//! Native Rust TypeScript v2 authoring compiler and formatter embedding `tsrs`.
//!
//! Provides:
//! - [`v2`]: the typed Core / `RuleIR` v3 / `ActionContract` v2 authoring compiler
//!   for `@norn/authoring/v2`.
//! - [`BoundedVfs`] and [`VfsLimits`]: a symlink-free, read-only, quota-bounded
//!   in-memory [`tsrs_vfs::FS`] serving bundled `lib.*.d.ts` files and
//!   caller-supplied TypeScript sources.
//! - [`AuthoringProgram`]: bounded `tsrs` compilation and source-file lookup.
//! - [`format_source`]: the canonical formatter for authored TypeScript, upholding
//!   `FMT-SEMANTIC-1` (never executes authored source and never deletes unused imports).
//! - [`extract_module_imports`], [`extract_relative_module_specifiers`], and
//!   [`scan_t_call_sites`]: `tsrs_parser`-backed static module and JSX extraction.

mod compiler;
mod error;
mod fmt;
mod imports;
mod program;
mod vfs;
mod workers;

pub use compiler::v2;
pub use compiler::{
    CanonicalError, CompilerLimits, EnvelopeOptions, Position, ProfileDiagnostic,
    RetainedDefinitionDoc, SourceLocation, canonical_json, compact_canonical_json,
    norn_canonical_hash, norn1_sha256, to_canonical_json,
};
pub use error::AuthoringError;
pub use fmt::{format_source, format_source as format_ts, norn_format_settings};
pub use imports::{
    ExtractedUiString, ModuleImports, extract_module_imports, extract_relative_module_specifiers,
    scan_t_call_sites,
};
pub use program::{AuthoringProgram, DiagnosticDoc, Profile, default_compiler_options};
pub use vfs::{BoundedVfs, VfsLimits, normalize_virtual_path};
