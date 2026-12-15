use std::collections::BTreeMap;
use std::sync::Arc;

use tsrs_ast::SourceFile;
use tsrs_compiler::{Program, ProgramOptions, ProgramRegions, new_compiler_host, new_program};
use tsrs_core::arena::Region;
use tsrs_core::tspath::ComparePathsOptions;
use tsrs_core::{CompilerOptions, ModuleKind, ModuleResolutionKind, P, ScriptTarget, Tristate};
use tsrs_tsoptions::new_parsed_command_line;
use tsrs_vfs::{FS, bundled};

use crate::{AuthoringError, BoundedVfs, normalize_virtual_path};

/// Summary and remediation guidance for a `NORN-*` authoring diagnostic code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticDoc {
    /// Short description of the diagnostic.
    pub summary: String,
    /// Remediation hint shown to authors.
    pub fix: String,
}

/// Authoring profile metadata for `@norn/authoring/v2`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// Profile identifier (`@norn/authoring/v2`).
    pub profile: String,
    /// Diagnostic documentation table indexed by `NORN-*` code.
    pub diagnostics: BTreeMap<String, DiagnosticDoc>,
}

impl Profile {
    /// Loads the `@norn/authoring/v2` profile metadata.
    ///
    /// # Errors
    ///
    /// Infallible in v2; returns [`AuthoringError`] for API compatibility.
    pub fn load() -> Result<Self, AuthoringError> {
        Ok(Self {
            profile: "@norn/authoring/v2".to_owned(),
            diagnostics: BTreeMap::new(),
        })
    }
}

/// Returns the pinned `tsrs` [`CompilerOptions`] every authoring program is parsed under.
#[must_use]
pub fn default_compiler_options() -> CompilerOptions {
    CompilerOptions {
        strict: Tristate::True,
        target: ScriptTarget::ES2022,
        module: ModuleKind::ES_NEXT,
        module_resolution: ModuleResolutionKind::BUNDLER,
        lib: Some(vec!["lib.esnext.d.ts".to_owned()]),
        types: Some(Vec::new()),
        skip_lib_check: Tristate::True,
        no_emit: Tristate::True,
        allow_importing_ts_extensions: Tristate::True,
        single_threaded: Tristate::True,
        ..CompilerOptions::default()
    }
}

/// Parsed TypeScript authoring program backed by `tsrs` and [`BoundedVfs`].
///
/// The parsed source files and command line are allocated inside dedicated
/// `tsrs` arena regions (`_regions` and `_config_region`) and released when the
/// program is dropped.
pub struct AuthoringProgram {
    program: &'static Program,
    _regions: Arc<ProgramRegions>,
    _config_region: Region,
}

impl AuthoringProgram {
    /// Builds a new `tsrs` program over `vfs` with the given `root_files`.
    ///
    /// # Errors
    ///
    /// Returns [`AuthoringError::VfsQuotaExceeded`] if `vfs` has breached its
    /// resource limits, or [`AuthoringError::InvalidPath`] if any root file
    /// path is invalid.
    pub fn new(
        vfs: BoundedVfs,
        root_files: &[&str],
        _profile: Profile,
    ) -> Result<Self, AuthoringError> {
        if vfs.quota_breached() {
            return Err(AuthoringError::VfsQuotaExceeded(
                "cannot compile with a quota-breached BoundedVfs".to_owned(),
            ));
        }

        let mut roots = Vec::with_capacity(root_files.len());
        for &root in root_files {
            roots.push(normalize_virtual_path(root)?);
        }

        let worker_count = crate::workers::count(root_files.len());
        let vfs_arc = Arc::new(vfs);
        let vfs_for_host = Arc::clone(&vfs_arc);
        let fs_dyn: Arc<dyn FS> = vfs_for_host;
        let host = new_compiler_host("/", fs_dyn, &bundled::lib_path(), None, None, None);

        let config_region = Region::new_scratch(64_usize.saturating_mul(1_024));
        let parsed_command_line = {
            let _scope = config_region.enter();
            let mut options = default_compiler_options();
            options.checkers = Some(i64::try_from(worker_count).unwrap_or(1));
            let options_ptr = P::new(options);
            let compare_paths = ComparePathsOptions {
                use_case_sensitive_file_names: true,
                current_directory: "/".to_owned(),
            };
            P::new(new_parsed_command_line(
                options_ptr,
                roots,
                Vec::new(),
                compare_paths,
            ))
        };

        let regions = Arc::new(ProgramRegions::default());
        let mut program_options = ProgramOptions::new(parsed_command_line, host);
        program_options.single_threaded = if worker_count == 1 {
            Tristate::True
        } else {
            Tristate::False
        };
        program_options.checker_regions = true;
        program_options.regions = Some(Arc::clone(&regions));

        let program = new_program(program_options);

        if vfs_arc.quota_breached() {
            return Err(AuthoringError::VfsQuotaExceeded(
                "virtual filesystem quota breached during program construction".to_owned(),
            ));
        }

        Ok(Self {
            program,
            _regions: regions,
            _config_region: config_region,
        })
    }

    pub(crate) fn source_file(&self, file_name: &str) -> Result<P<SourceFile>, AuthoringError> {
        let normalized = normalize_virtual_path(file_name)?;
        self.program
            .get_source_file(&normalized)
            .ok_or(AuthoringError::SourceFileNotFound(normalized))
    }
}
