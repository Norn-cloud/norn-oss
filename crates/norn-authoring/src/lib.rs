#![doc = " Native Rust TypeScript v2 authoring compiler and formatter embedding `tsrs_parser`."]
#![doc = ""]
#![doc = " Provides:"]
#![doc = " - [`v2`]: the typed Core / `RuleIR` v3 / `ActionContract` v2 authoring compiler"]
#![doc = "   for `@norn/authoring/v2`."]
#![doc = " - [`BoundedVfs`] and [`VfsLimits`]: a symlink-free, read-only, quota-bounded"]
#![doc = "   in-memory virtual filesystem for caller-supplied TypeScript sources."]
#![doc = " - [`AuthoringProgram`]: bounded `tsrs_parser` parsing and source-file lookup."]
#![doc = " - [`format_source`]: the canonical formatter for authored TypeScript, upholding"]
#![doc = "   `FMT-SEMANTIC-1` (never executes authored source and never deletes unused imports)."]
#![doc = " - [`extract_module_imports`], [`extract_relative_module_specifiers`], and"]
#![doc = "   [`scan_t_call_sites`]: `tsrs_parser`-backed static module and JSX extraction."]

mod compiler;
mod error;
mod fmt;
mod imports;
mod program;
mod vfs;

pub use compiler::v2;
pub use compiler::{
    CanonicalError, CompilerLimits, EnvelopeOptions, Position, ProfileDiagnostic,
    RetainedDefinitionDoc, SourceLocation, canonical_json, compact_canonical_json,
    norn_canonical_hash, norn1_sha256, to_canonical_json,
};
pub use error::AuthoringError;
pub use fmt::{
    FormatCodeSettings, format_source, format_source as format_ts, norn_format_settings,
};
pub use imports::{
    ExtractedUiString, ModuleImports, extract_module_imports, extract_relative_module_specifiers,
    scan_t_call_sites,
};
pub use program::{AuthoringProgram, DiagnosticDoc, Profile, default_compiler_options};
pub use vfs::{BoundedVfs, VfsLimits, normalize_virtual_path};
