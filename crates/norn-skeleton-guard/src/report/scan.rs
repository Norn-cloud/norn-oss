//! Path-independent file summaries for the report cache.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};

use super::Sections;
use super::clones::Fingerprint;
use super::complexity::FunctionMetrics;
use super::test_audit::TestFunction;
use crate::ScanError;
use crate::ci::cache::{
    CommentHit, ModNode, ScanStats, cargo_test_target_files, extract_mod_tree, find_loc_test_files,
    resolve_mod_tree, scan_cached_files,
};
use crate::ci::source::scan_rust_comments;
use crate::loc_cap::measure_file_loc;
use crate::ratchet::{has_cfg_test, is_test_attr};

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct ProductionFunction {
    pub(super) metrics: FunctionMetrics,
    pub(super) fingerprint: Option<Fingerprint>,
}

struct Functions<'a> {
    source: &'a str,
    sections: Sections,
    test_context: bool,
    production: Vec<ProductionFunction>,
    tests: Vec<TestFunction>,
}

impl<'a> Functions<'a> {
    fn new(source: &'a str, sections: Sections) -> Self {
        Self {
            source,
            sections,
            test_context: false,
            production: Vec::new(),
            tests: Vec::new(),
        }
    }

    fn scoped(&mut self, is_test: bool, visit: impl FnOnce(&mut Self)) {
        let parent = self.test_context;
        self.test_context |= is_test;
        visit(self);
        self.test_context = parent;
    }

    fn record(
        &mut self,
        attrs: &[syn::Attribute],
        signature: &syn::Signature,
        body: &syn::Block,
    ) -> bool {
        let test = attrs.iter().any(is_test_attr);
        let test_only = test || has_cfg_test(attrs);
        if test && self.sections.tests {
            self.tests
                .push(TestFunction::measure(attrs, signature, body));
        }
        if !self.test_context && !test_only && (self.sections.complexity || self.sections.clones) {
            self.production.push(ProductionFunction {
                metrics: FunctionMetrics::measure(signature, body),
                fingerprint: self
                    .sections
                    .clones
                    .then(|| Fingerprint::from_body(self.source, body)),
            });
        }
        test_only
    }
}

impl<'ast> Visit<'ast> for Functions<'_> {
    fn visit_file(&mut self, file: &'ast syn::File) {
        self.scoped(has_cfg_test(&file.attrs), |this| {
            visit::visit_file(this, file);
        });
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.scoped(has_cfg_test(&item.attrs), |this| {
            visit::visit_item_mod(this, item);
        });
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        self.scoped(has_cfg_test(&item.attrs), |this| {
            visit::visit_item_impl(this, item);
        });
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let test = self.record(&item.attrs, &item.sig, &item.block);
        self.scoped(test, |this| visit::visit_item_fn(this, item));
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let test = self.record(&item.attrs, &item.sig, &item.block);
        self.scoped(test, |this| visit::visit_impl_item_fn(this, item));
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        self.scoped(has_cfg_test(&item.attrs), |this| {
            visit::visit_item_const(this, item);
        });
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        self.scoped(has_cfg_test(&item.attrs), |this| {
            visit::visit_item_static(this, item);
        });
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.scoped(has_cfg_test(&item.attrs), |this| {
            visit::visit_item_trait(this, item);
        });
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.scoped(has_cfg_test(&item.attrs), |this| {
            visit::visit_trait_item_fn(this, item);
        });
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if self.sections.tests {
            self.tests.extend(TestFunction::from_item_macro(&item.mac));
        }
        visit::visit_item_macro(self, item);
    }
}

#[cfg(test)]
pub(super) fn test_functions(source: &str) -> syn::Result<Vec<TestFunction>> {
    Ok(parsed_tests(source, &syn::parse_file(source)?))
}

pub(crate) fn parsed_tests(source: &str, file: &syn::File) -> Vec<TestFunction> {
    let mut visitor = Functions::new(
        source,
        Sections {
            tests: true,
            ..Sections::default()
        },
    );
    visitor.visit_file(file);
    visitor.tests
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct FileSummary {
    pub(super) non_test_loc: usize,
    pub(super) comments: Vec<CommentHit>,
    pub(super) production: Vec<ProductionFunction>,
    pub(super) tests: Vec<TestFunction>,
    mod_tree: Vec<ModNode>,
}

fn summarize(path: &Path, text: &str, sections: Sections) -> Result<FileSummary, ScanError> {
    let file = syn::parse_file(text).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?;
    let mut source = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(shebang) = &file.shebang {
        source = source.strip_prefix(shebang).unwrap_or(source);
    }
    let mut visitor = Functions::new(source, sections);
    if sections.clones || sections.complexity || sections.tests {
        visitor.visit_file(&file);
    }
    let (total, _, test_items) = if sections.shape || sections.complexity {
        measure_file_loc(text, &file)
    } else {
        (0, 0, 0)
    };
    let comments = if sections.complexity {
        scan_rust_comments(text)
            .into_iter()
            .map(|(line, kind)| CommentHit {
                line,
                kind: kind.to_owned(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let mod_tree = if sections.shape || sections.clones || sections.complexity {
        extract_mod_tree(&file).map_err(|err| ScanError::Parse(path.to_path_buf(), err))?
    } else {
        Vec::new()
    };
    Ok(FileSummary {
        non_test_loc: if has_cfg_test(&file.attrs) {
            0
        } else {
            total.saturating_sub(test_items)
        },
        comments,
        production: visitor.production,
        tests: visitor.tests,
        mod_tree,
    })
}

pub(super) struct Scan {
    pub(super) files: BTreeMap<PathBuf, FileSummary>,
    pub(super) test_only: BTreeSet<PathBuf>,
    pub(super) stats: ScanStats,
}

impl Scan {
    /// Share test facts with workspace checks, keeping policy and the Git base out of the cache.
    pub(super) fn run(
        root: &Path,
        cache: Option<&Path>,
        sections: Sections,
    ) -> Result<Self, ScanError> {
        if cache.is_some()
            && sections.tests
            && !(sections.shape || sections.clones || sections.complexity)
        {
            let (summaries, stats) = crate::ci::cache::scan_summaries(root, cache, None, None)?;
            let files = summaries
                .into_iter()
                .map(|(path, summary)| {
                    (
                        path,
                        FileSummary {
                            tests: summary.facts.tests,
                            ..FileSummary::default()
                        },
                    )
                })
                .collect();
            return Ok(Self {
                files,
                test_only: BTreeSet::new(),
                stats,
            });
        }
        let mode = format!(
            "{}-{}-{}-{}",
            sections.clones, sections.complexity, sections.shape, sections.tests
        );
        let cache = cache.map(|path| path.join("report-v5").join(mode));
        let (files, stats) = scan_cached_files(
            root,
            cache.as_deref(),
            |path, text| summarize(path, text, sections),
            |_| true,
        )?;
        let mut test_only = BTreeSet::new();
        if sections.shape || sections.clones || sections.complexity {
            let declarations = files
                .iter()
                .map(|(path, file)| (path.clone(), resolve_mod_tree(path, &file.mod_tree)))
                .collect();
            test_only = find_loc_test_files(&declarations);
            test_only.extend(cargo_test_target_files(root, &declarations)?);
        }
        Ok(Self {
            files,
            test_only,
            stats,
        })
    }
}
