use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use tsrs_ast::{Node, SourceFile};
use tsrs_compiler::CheckerHandle;
use tsrs_core::P;
use tsrs_core::context::Context;

use crate::{AuthoringProgram, FileReport, ProfileChecker, ProfileDiagnostic, workers};

use super::resolve::{node_end, node_start, node_text, pos_of};
use super::sort_diagnostics;

pub(super) struct CheckedFile {
    pub(super) report: FileReport,
    pub(super) imports: Vec<(P<Node>, P<SourceFile>)>,
}

#[derive(Default)]
struct FileCheck {
    local: OnceLock<CheckedFile>,
    import_diagnostics: OnceLock<Vec<ProfileDiagnostic>>,
}

pub(crate) struct FileChecks(HashMap<P<SourceFile>, FileCheck>);

pub(crate) struct CheckedProgram<'a> {
    owner: &'a ProfileChecker,
    program: &'a AuthoringProgram,
    checks: Checks<'a>,
    context: Context,
}

enum Checks<'a> {
    Cached(&'a FileChecks),
    Local(FileChecks),
}

impl<'a> CheckedProgram<'a> {
    /// Uses the program's cache for its own profile and an invocation-local
    /// cache when the caller provides a different profile.
    pub(crate) fn new(owner: &'a ProfileChecker, program: &'a AuthoringProgram) -> Self {
        let make_checks = || {
            FileChecks(
                program
                    .raw_program()
                    .get_source_files()
                    .iter()
                    .copied()
                    .map(|sf| (sf, FileCheck::default()))
                    .collect(),
            )
        };
        let checks = if owner.profile() == program.profile() {
            Checks::Cached(program.file_checks.get_or_init(make_checks))
        } else {
            Checks::Local(make_checks())
        };
        Self {
            owner,
            program,
            checks,
            context: Context::default(),
        }
    }

    pub(crate) fn program(&self) -> &AuthoringProgram {
        self.program
    }

    pub(crate) fn checker(&self) -> &ProfileChecker {
        self.owner
    }

    /// Borrows the file's pooled checker with its accumulated type
    /// information from profile checking and previous lowering passes.
    pub(crate) fn borrow_checker(&self, sf: P<SourceFile>) -> CheckerHandle {
        self.program
            .raw_program()
            .get_type_checker_for_file_exclusive(&self.context, sf)
    }

    fn check(&self, sf: P<SourceFile>) -> &FileCheck {
        let checks = match &self.checks {
            Checks::Cached(checks) => *checks,
            Checks::Local(checks) => checks,
        };
        checks
            .0
            .get(&sf)
            .unwrap_or_else(|| unreachable!("check requested for a source outside the program"))
    }

    fn file(&self, sf: P<SourceFile>) -> &CheckedFile {
        self.check(sf).local.get_or_init(|| {
            let mut checker = self.borrow_checker(sf);
            self.owner.walk_source_file(
                &self.context,
                &mut checker,
                self.program.raw_program(),
                self.program.vfs(),
                self.program.effect_dist_prefix(),
                sf,
            )
        })
    }

    fn collect<R: Send>(
        &self,
        sources: &[P<SourceFile>],
        run: impl Fn(&P<SourceFile>) -> R + Sync,
    ) -> Vec<R> {
        let cold = sources
            .iter()
            .filter(|&&sf| self.check(sf).import_diagnostics.get().is_none())
            .count();
        workers::ordered_map(sources, workers::count(cold), run)
    }

    pub(crate) fn reports(&self, sources: &[P<SourceFile>]) -> Vec<FileReport> {
        self.collect(sources, |&sf| {
            let mut report = self.file(sf).report.clone();
            self.append_import_diagnostics(sf, &mut report.diagnostics);
            report
        })
    }

    pub(crate) fn diagnostics(&self, sources: &[P<SourceFile>]) -> Vec<Vec<ProfileDiagnostic>> {
        self.collect(sources, |&sf| {
            let mut diagnostics = self.file(sf).report.diagnostics.clone();
            self.append_import_diagnostics(sf, &mut diagnostics);
            diagnostics
        })
    }

    pub(crate) fn dependencies(&self, sf: P<SourceFile>) -> impl Iterator<Item = P<SourceFile>> {
        self.file(sf).imports.iter().map(|&(_, target)| target)
    }

    fn append_import_diagnostics(
        &self,
        root: P<SourceFile>,
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        let imports = self
            .check(root)
            .import_diagnostics
            .get_or_init(|| self.import_diagnostics(root, &self.file(root).imports));
        if !imports.is_empty() {
            diagnostics.extend(imports.iter().cloned());
            sort_diagnostics(diagnostics);
        }
    }

    fn import_diagnostics(
        &self,
        root: P<SourceFile>,
        imports: &[(P<Node>, P<SourceFile>)],
    ) -> Vec<ProfileDiagnostic> {
        let mut diagnostics = Vec::new();
        let fix = self
            .owner
            .profile
            .diagnostics
            .get("NORN-FLOW-IMPORT")
            .map_or("", |doc| doc.fix.as_str());
        for &(specifier, target) in imports {
            let mut seen = HashSet::from([root]);
            let Some(found) = self.first_failure(target, &mut seen) else {
                continue;
            };
            diagnostics.push(ProfileDiagnostic {
                code: "NORN-FLOW-IMPORT".to_owned(),
                start: pos_of(root, node_start(root, specifier)),
                end: pos_of(root, node_end(specifier)),
                construct: node_text(root, specifier),
                message: format!(
                    "imported module fails the profile: {found} — {fix} [{}]",
                    self.owner.profile.profile
                ),
            });
        }
        diagnostics
    }

    fn first_failure(
        &self,
        sf: P<SourceFile>,
        seen: &mut HashSet<P<SourceFile>>,
    ) -> Option<String> {
        if !seen.insert(sf) {
            return None;
        }
        let checked = self.file(sf);
        if let Some(diag) = checked.report.diagnostics.first() {
            return Some(format!(
                "{}:{}:{} {} ({})",
                checked.report.file, diag.start.line, diag.start.column, diag.code, diag.construct
            ));
        }
        checked
            .imports
            .iter()
            .find_map(|&(_, dep)| self.first_failure(dep, seen))
    }
}
