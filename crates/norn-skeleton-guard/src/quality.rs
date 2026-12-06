//! Local source audit for state shape and ambient dependencies.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use proc_macro2::{Ident, Span};
use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};
use walkdir::WalkDir;

use crate::ratchet::{has_cfg_test, is_test_attr};
use crate::{GUARD_CRATE, ScanError, Violation, violation};

const BASELINE: &str = "crates/norn-skeleton-guard/quality-baseline.json";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Category {
    ExcessiveBools,
    FnBoolParams,
    OptionSoup,
    AmbientWorld,
    WildcardMatch,
}

impl Category {
    const ALL: [Self; 5] = [
        Self::ExcessiveBools,
        Self::FnBoolParams,
        Self::OptionSoup,
        Self::AmbientWorld,
        Self::WildcardMatch,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::ExcessiveBools => "excessive-bools",
            Self::FnBoolParams => "fn-bool-params",
            Self::OptionSoup => "option-soup",
            Self::AmbientWorld => "ambient-world",
            Self::WildcardMatch => "wildcard-match",
        }
    }
}

#[derive(Serialize)]
struct Hotspot {
    file: PathBuf,
    line: usize,
    column: usize,
    category: Category,
    symbol: String,
    detail: String,
    #[serde(skip)]
    weight: usize,
}

type Counts = BTreeMap<Category, usize>;
type CrateCounts = BTreeMap<String, Counts>;

fn empty_counts() -> Counts {
    Category::ALL
        .into_iter()
        .map(|category| (category, 0))
        .collect()
}

/// Counts and highest-ranked findings from a quality scan.
#[derive(Serialize)]
pub struct QualityReport {
    totals: Counts,
    crates: CrateCounts,
    hotspots: Vec<Hotspot>,
    omitted: usize,
}

impl QualityReport {
    /// Scan crate source without invoking Cargo or reading test directories.
    pub fn run(root: &Path, filter: Option<&str>, top: usize) -> Result<Self, String> {
        let crates_dir = root.join("crates");
        let mut report = Self {
            totals: empty_counts(),
            crates: BTreeMap::new(),
            hotspots: Vec::new(),
            omitted: 0,
        };
        let entries = std::fs::read_dir(&crates_dir)
            .map_err(|err| ScanError::Io(crates_dir, err).to_string())?;
        let mut jobs = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| err.to_string())?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let src = entry.path().join("src");
            if name == GUARD_CRATE || filter.is_some_and(|filter| filter != name) || !src.is_dir() {
                continue;
            }
            jobs.push((name.to_owned(), src));
        }
        let workers = std::thread::available_parallelism().map_or(1, |count| count.get().min(4));
        let chunk_size = jobs.len().div_ceil(workers).max(1);
        let scanned = std::thread::scope(|scope| {
            let scans: Vec<_> = jobs
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|(name, src)| {
                                scan_crate(root, src, name)
                                    .map(|hits| (name, hits))
                                    .map_err(|err| err.to_string())
                            })
                            .collect::<Result<Vec<_>, _>>()
                    })
                })
                .collect();
            let mut scanned = Vec::new();
            for scan in scans {
                scanned.extend(
                    scan.join()
                        .map_err(|_panic| "quality scan thread panicked")??,
                );
            }
            Ok::<_, String>(scanned)
        })?;
        for (name, hits) in scanned {
            let mut counts = empty_counts();
            for hotspot in hits {
                counts
                    .entry(hotspot.category)
                    .and_modify(|count| *count = count.saturating_add(1));
                report
                    .totals
                    .entry(hotspot.category)
                    .and_modify(|count| *count = count.saturating_add(1));
                report.hotspots.push(hotspot);
            }
            report.crates.insert(name.clone(), counts);
        }
        if let Some(name) = filter.filter(|_| report.crates.is_empty()) {
            return Err(format!("no scannable crate named {name}"));
        }
        report.hotspots.sort_by(|left, right| {
            (
                std::cmp::Reverse(left.weight),
                left.category,
                &left.file,
                left.line,
                left.column,
            )
                .cmp(&(
                    std::cmp::Reverse(right.weight),
                    right.category,
                    &right.file,
                    right.line,
                    right.column,
                ))
        });
        if top != 0 {
            report.omitted = report.hotspots.len().saturating_sub(top);
            report.hotspots.truncate(top);
        }
        Ok(report)
    }

    /// Write the summary table and ranked locations.
    pub fn render(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "crate                    excessive-bools fn-bool-params option-soup ambient-world wildcard-match"
        )?;
        for (name, counts) in std::iter::once(("total", &self.totals)).chain(
            self.crates
                .iter()
                .map(|(name, counts)| (name.as_str(), counts)),
        ) {
            write!(out, "{name:<24}")?;
            for category in Category::ALL {
                let width = category.label().len();
                let count = counts.get(&category).copied().unwrap_or_default();
                write!(out, " {count:>width$}")?;
            }
            writeln!(out)?;
        }
        for hit in &self.hotspots {
            writeln!(
                out,
                "{}:{}: [{}] {} ({})",
                hit.file.display(),
                hit.line,
                hit.category.label(),
                hit.symbol,
                hit.detail
            )?;
        }
        if self.omitted > 0 {
            writeln!(out, "... +{} more (--top 0 for all)", self.omitted)?;
        }
        Ok(())
    }
}

pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let report = QualityReport::run(root, None, 0)?;
    let ambient: Vec<_> = report
        .hotspots
        .iter()
        .filter(|hit| hit.category == Category::AmbientWorld)
        .map(|hit| {
            violation(
                "quality-ambient-world",
                format!(
                    "{}:{}: {} ({}); pass the dependency explicitly",
                    hit.file.display(),
                    hit.line,
                    hit.symbol,
                    hit.detail
                ),
            )
        })
        .collect();
    if !ambient.is_empty() {
        return Ok(ambient);
    }

    let baseline: CrateCounts =
        serde_json::from_str(&crate::workspace_policy::read(&root.join(BASELINE))?)
            .map_err(|err| format!("{BASELINE}: {err}"))?;
    let mut findings = Vec::new();
    let names = baseline.keys().chain(
        report
            .crates
            .keys()
            .filter(|name| !baseline.contains_key(*name)),
    );
    for name in names {
        let ceilings = baseline.get(name);
        if ceilings.is_some_and(|counts| counts.contains_key(&Category::AmbientWorld)) {
            findings.push(violation(
                "quality-ambient-world",
                format!("{name}: delete the forbidden ambient-world entry in {BASELINE}"),
            ));
        }
        if ceilings.is_some_and(BTreeMap::is_empty) {
            findings.push(violation(
                "quality-stale",
                format!("{name}: delete the empty crate entry in {BASELINE}"),
            ));
        }
        let measured = report.crates.get(name);
        for category in Category::ALL
            .into_iter()
            .filter(|c| *c != Category::AmbientWorld)
        {
            let count = measured
                .and_then(|counts| counts.get(&category))
                .copied()
                .unwrap_or_default();
            let ceiling = ceilings.and_then(|counts| counts.get(&category)).copied();
            let label = category.label();
            let limit = ceiling.unwrap_or_default();
            if count > limit {
                findings.push(violation(
                    "quality-exceeded",
                    format!(
                        "{name}: {label} measured {count}, ceiling {limit}; use `norn-guard quality --crate {name} --top 0` to locate and remove findings"
                    ),
                ));
            }
            if ceiling.is_some() && (limit == 0 || count < limit) {
                let fix = if count == 0 || limit == 0 {
                    "delete the entry".to_owned()
                } else {
                    format!("set the entry to {count}")
                };
                findings.push(violation(
                    "quality-stale",
                    format!(
                        "{name}: {label} measured {count}, ceiling {limit}; {fix} in {BASELINE}"
                    ),
                ));
            }
        }
    }
    Ok(findings)
}

fn scan_crate(root: &Path, src: &Path, name: &str) -> Result<Vec<Hotspot>, ScanError> {
    let mut hits = Vec::new();
    let mut test_modules = BTreeSet::new();
    let walker = WalkDir::new(src)
        .into_iter()
        .filter_entry(|entry| !entry.file_type().is_dir() || entry.file_name() != "tests");
    for entry in walker {
        let entry = entry.map_err(ScanError::Walk)?;
        let file = entry.path();
        if !entry.file_type().is_file() || file.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(file).map_err(|err| ScanError::Io(file.into(), err))?;
        let syntax = syn::parse_file(&text).map_err(|err| ScanError::Parse(file.into(), err))?;
        let file = file.strip_prefix(root).unwrap_or(file);
        let parent = file.parent().unwrap_or(file);
        let stem = file.file_stem().unwrap_or_default();
        let module_dir = if matches!(stem.to_str(), Some("lib" | "main" | "mod")) {
            parent.to_path_buf()
        } else {
            parent.join(stem)
        };
        if !has_cfg_test(&syntax.attrs) {
            Audit {
                file,
                module_dir,
                path_dir: parent.to_path_buf(),
                symbol: None,
                ambient: name == "norn-kernel",
                wildcard: matches!(name, "norn-kernel" | "norn-cell"),
                hits: &mut hits,
                test_modules: &mut test_modules,
            }
            .visit_file(&syntax);
        } else if module_dir != parent {
            test_modules.insert(module_dir);
        }
    }
    hits.retain(|hit| !hit.file.ancestors().any(|path| test_modules.contains(path)));
    Ok(hits)
}

struct Audit<'a> {
    file: &'a Path,
    module_dir: PathBuf,
    path_dir: PathBuf,
    symbol: Option<String>,
    ambient: bool,
    wildcard: bool,
    hits: &'a mut Vec<Hotspot>,
    test_modules: &'a mut BTreeSet<PathBuf>,
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only named and grouped types have a type segment"
)]
fn type_segment(ty: &syn::Type) -> Option<&syn::PathSegment> {
    match ty {
        syn::Type::Path(path) if path.qself.is_none() => path.path.segments.last(),
        syn::Type::Paren(ty) => type_segment(&ty.elem),
        syn::Type::Group(ty) => type_segment(&ty.elem),
        _ => None,
    }
}

fn is_bool(ty: &syn::Type) -> bool {
    type_segment(ty).is_some_and(|segment| segment.ident == "bool")
}

impl Audit<'_> {
    fn record(
        &mut self,
        category: Category,
        span: Span,
        fallback: &str,
        detail: String,
        weight: usize,
    ) {
        let start = span.start();
        self.hits.push(Hotspot {
            file: self.file.to_path_buf(),
            line: start.line,
            column: start.column,
            category,
            symbol: self.symbol.clone().unwrap_or_else(|| fallback.to_owned()),
            detail,
            weight,
        });
    }

    fn in_symbol(&mut self, ident: &Ident, visit: impl FnOnce(&mut Self)) {
        let previous = self.symbol.replace(ident.to_string());
        visit(self);
        self.symbol = previous;
    }

    fn check_path(&mut self, segments: &[&Ident]) {
        for (index, ident) in segments.iter().enumerate() {
            let previous = index.checked_sub(1).and_then(|i| segments.get(i));
            let detail = if *ident == "HashMap" {
                "HashMap"
            } else if *ident == "HashSet" {
                "HashSet"
            } else if *ident == "now" && previous.is_some_and(|part| **part == "SystemTime") {
                "SystemTime::now"
            } else if *ident == "now" && previous.is_some_and(|part| **part == "Instant") {
                "Instant::now"
            } else if *ident == "var" && previous.is_some_and(|part| **part == "env") {
                "std::env::var"
            } else {
                continue;
            };
            self.record(
                Category::AmbientWorld,
                ident.span(),
                detail,
                detail.to_owned(),
                1,
            );
        }
    }

    fn use_tree<'ast>(&mut self, node: &'ast syn::UseTree, prefix: &mut Vec<&'ast Ident>) {
        match node {
            syn::UseTree::Path(path) => {
                prefix.push(&path.ident);
                self.use_tree(&path.tree, prefix);
                prefix.pop();
            }
            syn::UseTree::Name(name) => {
                prefix.push(&name.ident);
                self.check_path(prefix);
                prefix.pop();
            }
            syn::UseTree::Rename(rename) => {
                prefix.push(&rename.ident);
                self.check_path(prefix);
                prefix.pop();
            }
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.use_tree(tree, prefix);
                }
            }
            syn::UseTree::Glob(_) => {}
        }
    }
}

impl<'ast> Visit<'ast> for Audit<'_> {
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "unstructured or future syn items have no inspectable attributes"
    )]
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let attrs = match item {
            syn::Item::Const(node) => &node.attrs,
            syn::Item::Enum(node) => &node.attrs,
            syn::Item::ExternCrate(node) => &node.attrs,
            syn::Item::Fn(node) => &node.attrs,
            syn::Item::ForeignMod(node) => &node.attrs,
            syn::Item::Impl(node) => &node.attrs,
            syn::Item::Macro(node) => &node.attrs,
            syn::Item::Mod(node) => {
                self.visit_item_mod(node);
                return;
            }
            syn::Item::Static(node) => &node.attrs,
            syn::Item::Struct(node) => &node.attrs,
            syn::Item::Trait(node) => &node.attrs,
            syn::Item::TraitAlias(node) => &node.attrs,
            syn::Item::Type(node) => &node.attrs,
            syn::Item::Union(node) => &node.attrs,
            syn::Item::Use(node) => &node.attrs,
            _ => return,
        };
        if !has_cfg_test(attrs) && !attrs.iter().any(is_test_attr) {
            visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let module_dir = self.module_dir.join(node.ident.to_string());
        if has_cfg_test(&node.attrs) {
            if node.content.is_none() {
                let path = node.attrs.iter().find_map(|attr| {
                    let syn::Meta::NameValue(meta) = &attr.meta else {
                        return None;
                    };
                    let syn::Expr::Lit(value) = &meta.value else {
                        return None;
                    };
                    let syn::Lit::Str(value) = &value.lit else {
                        return None;
                    };
                    meta.path
                        .is_ident("path")
                        .then(|| self.path_dir.join(value.value()))
                });
                if let Some(path) = path {
                    self.test_modules.insert(path);
                } else {
                    self.test_modules.insert(module_dir.with_extension("rs"));
                    self.test_modules.insert(module_dir);
                }
            }
            return;
        }
        let previous_path = std::mem::replace(&mut self.path_dir, module_dir.clone());
        let previous = std::mem::replace(&mut self.module_dir, module_dir);
        visit::visit_item_mod(self, node);
        self.module_dir = previous;
        self.path_dir = previous_path;
    }

    fn visit_item_struct(&mut self, node: &'ast syn::ItemStruct) {
        self.in_symbol(&node.ident, |this| {
            let fields = node
                .fields
                .iter()
                .filter(|field| !has_cfg_test(&field.attrs));
            let bools = fields.clone().filter(|field| is_bool(&field.ty)).count();
            let options = fields
                .filter(|field| {
                    type_segment(&field.ty).is_some_and(|segment| {
                        segment.ident == "Option"
                            && matches!(segment.arguments, syn::PathArguments::AngleBracketed(_))
                    })
                })
                .count();
            if bools > 1 {
                this.record(
                    Category::ExcessiveBools,
                    node.ident.span(),
                    "",
                    format!("{bools} bool fields"),
                    bools,
                );
            }
            if options >= 4 {
                this.record(
                    Category::OptionSoup,
                    node.ident.span(),
                    "",
                    format!("{options} Option fields"),
                    options,
                );
            }
            visit::visit_item_struct(this, node);
        });
    }

    fn visit_field(&mut self, node: &'ast syn::Field) {
        if !has_cfg_test(&node.attrs) {
            visit::visit_field(self, node);
        }
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        self.in_symbol(&node.sig.ident, |this| visit::visit_item_fn(this, node));
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if !has_cfg_test(&node.attrs) {
            self.in_symbol(&node.sig.ident, |this| {
                visit::visit_impl_item_fn(this, node);
            });
        }
    }

    fn visit_trait_item_fn(&mut self, node: &'ast syn::TraitItemFn) {
        if !has_cfg_test(&node.attrs) {
            self.in_symbol(&node.sig.ident, |this| {
                visit::visit_trait_item_fn(this, node);
            });
        }
    }

    fn visit_foreign_item_fn(&mut self, node: &'ast syn::ForeignItemFn) {
        if !has_cfg_test(&node.attrs) {
            self.in_symbol(&node.sig.ident, |this| {
                visit::visit_foreign_item_fn(this, node);
            });
        }
    }

    fn visit_signature(&mut self, node: &'ast syn::Signature) {
        let bools = node.inputs.iter().filter(|arg| {
            matches!(arg, syn::FnArg::Typed(arg) if !has_cfg_test(&arg.attrs) && is_bool(&arg.ty))
        }).count();
        if bools > 1 {
            self.record(
                Category::FnBoolParams,
                node.ident.span(),
                "",
                format!("{bools} bool parameters"),
                bools,
            );
        }
        visit::visit_signature(self, node);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        if self.ambient {
            let segments: Vec<_> = node.segments.iter().map(|part| &part.ident).collect();
            self.check_path(&segments);
        }
        visit::visit_path(self, node);
    }

    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        if self.ambient {
            self.use_tree(&node.tree, &mut Vec::new());
        }
    }

    fn visit_arm(&mut self, node: &'ast syn::Arm) {
        if has_cfg_test(&node.attrs) {
            return;
        }
        if self.wildcard
            && node.guard.is_none()
            && let syn::Pat::Wild(wildcard) = &node.pat
        {
            self.record(
                Category::WildcardMatch,
                wildcard.underscore_token.span,
                "match",
                "_ =>".to_owned(),
                1,
            );
        }
        visit::visit_arm(self, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
        use std::{collections::{HashMap, HashSet as Set}, env::var};
        struct State(bool, bool, Option<u8>, Option<u8>, Option<u8>, Option<u8>);
        struct Small(bool, Option<u8>, Option<u8>, Option<u8>, #[cfg(test)] bool);
        fn dispatch(first: bool, second: core::primitive::bool) {
            let _ = SystemTime::now();
            let _: HashSet<u8> = HashSet::new();
            let _ = std::time::Instant::now;
            let _ = std::env::var(STRING);
            match first {
                _ if second => (),
                #[cfg(test)]
                _ => (),
                _ => (),
            }
        }
        trait Dispatch { fn run(&self, first: bool, second: bool); }
        impl State {
            fn apply(&self, first: bool, second: bool) {}
            #[cfg(test)] fn test(&self, first: bool, second: bool) {}
        }
        #[cfg(test)] mod inline { struct State(bool, bool); }
        #[cfg(test)] mod test_only;
        #[cfg(test)] #[path = "custom.rs"] mod custom_test;
    "#;

    #[test]
    fn detects_all_signals_in_scope() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        for name in ["norn-kernel", "norn-cell", "norn-ir", GUARD_CRATE] {
            let src = temp.path().join("crates").join(name).join("src");
            std::fs::create_dir_all(src.join("tests"))?;
            std::fs::write(src.join("lib.rs"), SOURCE)?;
            for file in ["tests/nested.rs", "test_only.rs", "custom.rs"] {
                std::fs::write(src.join(file), "struct Hidden(bool, bool);")?;
            }
        }
        let report = QualityReport::run(temp.path(), None, 0)?;
        assert_eq!(report.crates.len(), 3);
        assert_eq!(
            report.totals.values().copied().collect::<Vec<_>>(),
            [3, 9, 3, 8, 2]
        );
        let rules = |root| {
            check(root).map(|findings| {
                findings
                    .iter()
                    .map(|finding| finding.rule)
                    .collect::<Vec<_>>()
            })
        };
        let root = temp.path();
        assert_eq!(rules(root)?, ["quality-ambient-world"; 8]);

        std::fs::remove_dir_all(root.join("crates/norn-kernel"))?;
        let baseline = r#"{"gone":{"wildcard-match":1},"norn-cell":{"excessive-bools":1,"fn-bool-params":3,"option-soup":1,"wildcard-match":1},"norn-ir":{"fn-bool-params":3,"option-soup":2,"wildcard-match":0}}"#;
        std::fs::write(root.join(BASELINE), baseline)?;
        let expected = [
            "quality-stale",
            "quality-exceeded",
            "quality-stale",
            "quality-stale",
        ];
        assert_eq!(rules(root)?, expected);
        Ok(())
    }
}
