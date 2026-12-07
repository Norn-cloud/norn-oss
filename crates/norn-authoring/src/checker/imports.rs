use tsrs_ast::{Kind, Node, SourceFile, get_source_file_of_node};
use tsrs_core::P;

use crate::INTRINSICS_VIRTUAL_PATH;

use super::FileWalk;
use super::resolve::{display_file_path, node_end, node_start};

impl FileWalk<'_> {
    /// Import allowlist (`allowedImports`): the pinned `effect` package and its
    /// subpaths, the Norn intrinsics module, and relative TypeScript source
    /// modules. Side-effect-only imports are rejected.
    pub(super) fn module_import(&mut self, stmt: P<Node>) {
        let (specifier, is_side_effect_import) = if stmt.kind() == Kind::ImportDeclaration {
            let import = stmt.as_import_declaration();
            (
                Some(import.module_specifier),
                import.import_clause.is_none(),
            )
        } else {
            let export = stmt.as_export_declaration();
            (export.module_specifier, false)
        };
        let Some(specifier) = specifier else {
            return;
        };
        if specifier.kind() != Kind::StringLiteral {
            self.report(
                specifier,
                "NORN-FLOW-MODULE",
                "module specifiers must be string literals",
            );
            return;
        }
        let name = specifier.text();
        let relative = name.starts_with("./") || name.starts_with("../");
        let target = if relative || !is_side_effect_import {
            self.checker
                .get_symbol_at_location_exported(specifier)
                .and_then(|sym| sym.declarations().first().copied())
                .and_then(get_source_file_of_node)
        } else {
            None
        };
        if relative
            && let Some(target) = target
            && !target.is_declaration_file()
            && !self.program.is_source_file_from_external_library(target)
            && !target.file_name().contains("/node_modules/")
            && !target.file_name().contains("\\node_modules\\")
        {
            self.local_imports.push((specifier, target));
        }
        if is_side_effect_import {
            self.report(
                stmt,
                "NORN-FLOW-MODULE",
                &format!("side-effect-only import of \"{name}\" is not admitted"),
            );
            return;
        }

        if self.is_listed_import(name) {
            self.check_listed_import(specifier, name, target);
            return;
        }
        if relative {
            self.check_relative_import(specifier, name, target);
            return;
        }
        let intrinsics = &self.owner.profile.intrinsics_module;
        self.report(
            specifier,
            "NORN-FLOW-MODULE",
            &format!(
                "\"{name}\" is outside the import allowlist (effect, effect/*, {intrinsics}, local modules)"
            ),
        );
    }

    /// Returns source byte spans of string-literal module specifiers in `self.sf`
    /// that name an external package outside the import allowlist (not listed,
    /// not relative). Those imports are always rejected with `NORN-FLOW-MODULE`,
    /// so missing-module `TS2307`/`TS7016` diagnostics on their specifier span
    /// are suppressed to avoid spurious `NORN-FLOW-TYPE` noise.
    pub(super) fn disallowed_package_specifier_spans(&self) -> Vec<(u32, u32)> {
        let mut spans = Vec::new();
        for &stmt in self.sf.statements.nodes() {
            let specifier = if stmt.kind() == Kind::ImportDeclaration {
                Some(stmt.as_import_declaration().module_specifier)
            } else if stmt.kind() == Kind::ExportDeclaration {
                stmt.as_export_declaration().module_specifier
            } else {
                None
            };
            let Some(specifier) = specifier else {
                continue;
            };
            if specifier.kind() != Kind::StringLiteral {
                continue;
            }
            let name = specifier.text();
            if self.is_listed_import(name) || name.starts_with("./") || name.starts_with("../") {
                continue;
            }
            spans.push((node_start(self.sf, specifier), node_end(specifier)));
        }
        spans
    }

    fn is_listed_import(&self, name: &str) -> bool {
        name == self.owner.profile.intrinsics_module
            || self
                .owner
                .profile
                .allowed_imports
                .packages
                .iter()
                .any(|pkg| {
                    pkg.strip_suffix("/*").map_or(name == pkg, |prefix| {
                        name.starts_with(prefix)
                            && name
                                .as_bytes()
                                .get(prefix.len())
                                .is_some_and(|&byte| byte == b'/')
                    })
                })
    }

    fn check_listed_import(
        &mut self,
        specifier: P<Node>,
        name: &str,
        target: Option<P<SourceFile>>,
    ) {
        let Some(target_sf) = target else {
            return;
        };
        let file = target_sf.file_name();
        let pinned_ok = if name == self.owner.profile.intrinsics_module {
            file == INTRINSICS_VIRTUAL_PATH && self.vfs.is_pinned_file(file)
        } else if let Some(&(_, path, _)) = crate::vfs::AUTHORING_MODULES
            .iter()
            .find(|(module, _, _)| *module == name)
        {
            file == path && self.vfs.is_pinned_file(path)
        } else {
            self.vfs.is_pinned_file(file)
                && self
                    .effect_dist_prefix
                    .is_some_and(|prefix| file.starts_with(prefix))
        };
        if !pinned_ok {
            self.report(
                specifier,
                "NORN-FLOW-MODULE",
                &format!(
                    "\"{name}\" resolves to {}, not the pinned module",
                    display_file_path(file)
                ),
            );
        }
    }

    fn check_relative_import(
        &mut self,
        specifier: P<Node>,
        name: &str,
        target: Option<P<SourceFile>>,
    ) {
        let Some(target_sf) = target else {
            return;
        };
        let file = target_sf.file_name();
        let in_node_modules = file.split(['/', '\\']).any(|seg| seg == "node_modules");
        let is_ts_source = file.as_bytes().ends_with(b".ts") || file.as_bytes().ends_with(b".mts");
        if target_sf.is_declaration_file()
            || self.program.is_source_file_from_external_library(target_sf)
            || in_node_modules
            || !is_ts_source
        {
            self.report(
                specifier,
                "NORN-FLOW-MODULE",
                &format!("\"{name}\" is not a TypeScript source module the profile can check"),
            );
        }
    }
}
