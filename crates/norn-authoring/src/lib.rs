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
    ExtractedUiString, ModuleImports, ProjectDependencies, extract_module_imports,
    extract_relative_module_specifiers, is_stack_dependency, is_ui_dependency,
    scan_project_dependencies, scan_t_call_sites,
};
pub use program::{AuthoringProgram, DiagnosticDoc, Profile, default_compiler_options};
pub use vfs::{BoundedVfs, VfsLimits, normalize_virtual_path};
