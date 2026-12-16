use std::collections::BTreeMap;

use tsrs_ast::{ExternalModuleIndicatorOptions, SourceFile, SourceFileParseOptions};
use tsrs_core::arena::Region;
use tsrs_core::{
    CompilerOptions, ModuleKind, ModuleResolutionKind, P, ScriptTarget, Tristate,
    ensure_script_kind_from_file_name, tspath,
};
use tsrs_parser::parse_source_file_owned;

use crate::imports::extract_module_imports_from_sf;
use crate::{AuthoringError, BoundedVfs, ModuleImports, normalize_virtual_path};

#[doc = " Summary and remediation guidance for a `NORN-*` authoring diagnostic code."]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticDoc {
    #[doc = " Short description of the diagnostic."]
    pub summary: String,
    #[doc = " Remediation hint shown to authors."]
    pub fix: String,
}

#[doc = " Authoring profile metadata for `@norn/authoring/v2`."]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    #[doc = " Profile identifier (`@norn/authoring/v2`)."]
    pub profile: String,
    #[doc = " Diagnostic documentation table indexed by `NORN-*` code."]
    pub diagnostics: BTreeMap<String, DiagnosticDoc>,
}

impl Profile {
    #[doc = " Loads the `@norn/authoring/v2` profile metadata."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Infallible in v2; returns [`AuthoringError`] for API compatibility."]
    pub fn load() -> Result<Self, AuthoringError> {
        Ok(Self {
            profile: "@norn/authoring/v2".to_owned(),
            diagnostics: BTreeMap::new(),
        })
    }
}

#[doc = " Returns the pinned `tsrs` [`CompilerOptions`] describing the v2 authoring syntax target."]
#[must_use]
pub fn default_compiler_options() -> CompilerOptions {
    CompilerOptions {
        strict: Tristate::True,
        target: ScriptTarget::ES2022,
        module: ModuleKind::ES_NEXT,
        module_resolution: ModuleResolutionKind::BUNDLER,
        lib: None,
        no_lib: Tristate::True,
        types: Some(Vec::new()),
        skip_lib_check: Tristate::True,
        no_emit: Tristate::True,
        allow_importing_ts_extensions: Tristate::True,
        single_threaded: Tristate::True,
        ..CompilerOptions::default()
    }
}

#[doc = " Parsed TypeScript authoring program backed directly by `tsrs_parser` and [`BoundedVfs`]."]
#[doc = ""]
#[doc = " All parsed [`SourceFile`] ASTs live in `_region` (dropped after `files`) with no"]
#[doc = " TypeScript stdlib (`lib.*.d.ts`) or semantic type-checker overhead."]
pub struct AuthoringProgram {
    files: BTreeMap<String, P<SourceFile>>,
    region: Region,
}

impl AuthoringProgram {
    #[doc = " Creates an empty program with a dedicated `tsrs` arena region for incremental"]
    #[doc = " single-pass file parsing."]
    #[must_use]
    pub fn empty() -> Self {
        Self {
            files: BTreeMap::new(),
            region: Region::new_scratch(64_usize.saturating_mul(1_024)),
        }
    }

    #[doc = " Parses one file directly into this program's arena region and returns its"]
    #[doc = " normalized virtual path and extracted static module imports in a single parse."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`AuthoringError::InvalidPath`] if `file_name` is not a valid virtual path."]
    pub fn parse_file_extract_imports(
        &mut self,
        file_name: &str,
        source: String,
    ) -> Result<(String, ModuleImports), AuthoringError> {
        let normalized = normalize_virtual_path(file_name)?;
        let source_file = parse_into_region(&self.region, &normalized, source);
        let imports = extract_module_imports_from_sf(source_file);
        self.files.insert(normalized.clone(), source_file);
        Ok((normalized, imports))
    }

    #[doc = " Parses one file directly into this program's arena region."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`AuthoringError::InvalidPath`] if `file_name` is not a valid virtual path."]
    pub fn parse_file(
        &mut self,
        file_name: &str,
        source: String,
    ) -> Result<String, AuthoringError> {
        let normalized = normalize_virtual_path(file_name)?;
        let source_file = parse_into_region(&self.region, &normalized, source);
        self.files.insert(normalized.clone(), source_file);
        Ok(normalized)
    }

    #[doc = " Returns whether `file_name` has already been parsed into this program."]
    #[must_use]
    pub fn contains_file(&self, file_name: &str) -> bool {
        normalize_virtual_path(file_name).is_ok_and(|norm| self.files.contains_key(&norm))
    }

    #[doc = " Builds a new parsed program over `vfs` with the given `root_files`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`AuthoringError::VfsQuotaExceeded`] if `vfs` has breached its"]
    #[doc = " resource limits, or [`AuthoringError::InvalidPath`] if any root file"]
    #[doc = " path is invalid."]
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

        for &root in root_files {
            let _ = normalize_virtual_path(root)?;
        }

        let vfs_files = vfs.into_files();
        let initial_bytes = vfs_files
            .values()
            .map(String::len)
            .sum::<usize>()
            .saturating_mul(4)
            .max(64_usize.saturating_mul(1_024));
        let region = Region::new_scratch(initial_bytes);
        let mut files = BTreeMap::new();
        {
            let _scope = region.enter();
            for (normalized, content) in vfs_files {
                let sf = parse_in_active_region(&normalized, content);
                files.insert(normalized, sf);
            }
        }

        Ok(Self { files, region })
    }

    #[doc = " Extracts static relative imports from an already-parsed file in this program."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`AuthoringError::InvalidPath`] or [`AuthoringError::SourceFileNotFound`]."]
    pub fn extract_imports(&self, file_name: &str) -> Result<ModuleImports, AuthoringError> {
        let sf = self.source_file(file_name)?;
        Ok(extract_module_imports_from_sf(sf))
    }

    pub(crate) fn source_file(&self, file_name: &str) -> Result<P<SourceFile>, AuthoringError> {
        let normalized = normalize_virtual_path(file_name)?;
        self.files
            .get(&normalized)
            .copied()
            .ok_or(AuthoringError::SourceFileNotFound(normalized))
    }
}

fn parse_into_region(region: &Region, normalized: &str, source: String) -> P<SourceFile> {
    let _scope = region.enter();
    parse_in_active_region(normalized, source)
}

fn parse_in_active_region(normalized: &str, source: String) -> P<SourceFile> {
    let path = tspath::to_path(normalized, "/", true);
    let opts = SourceFileParseOptions {
        file_name: normalized.to_owned(),
        path,
        external_module_indicator_options: ExternalModuleIndicatorOptions::default(),
    };
    let script_kind = ensure_script_kind_from_file_name(normalized);
    parse_source_file_owned(opts, source, script_kind)
}
