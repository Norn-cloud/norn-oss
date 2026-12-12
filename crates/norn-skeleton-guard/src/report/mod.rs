//! Advisory Rust workspace quality reports for `norn-gate`.

mod clones;
mod complexity;
mod scan;
mod shape;
mod test_audit;

pub(crate) use scan::parsed_tests;
pub(crate) use test_audit::TestFunction;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

use crate::ci::cache::ScanStats;
use crate::config::{CloneMode, Config, TestMode};

/// Which reports to run. When no section is selected, all sections run.
#[derive(Clone, Copy, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each report can be enabled independently"
)]
pub struct Sections {
    /// Duplicate function bodies.
    pub clones: bool,
    /// Function and file limits.
    pub complexity: bool,
    /// Crate and workspace size.
    pub shape: bool,
    /// Structured test paradigms.
    pub tests: bool,
}

impl Sections {
    fn selected(self) -> Self {
        if self.clones || self.complexity || self.shape || self.tests {
            self
        } else {
            Self {
                clones: true,
                complexity: true,
                shape: true,
                tests: true,
            }
        }
    }
}

/// Inputs affecting report generation and enforcement.
pub struct Options<'a> {
    /// Selected reports.
    pub sections: Sections,
    /// Worktree-shared cache directory, if enabled.
    pub cache: Option<&'a Path>,
    /// Optional LCOV coverage file.
    pub lcov: Option<&'a Path>,
    /// Base Git ref used for the test ratchet.
    pub base: &'a str,
    /// Treat findings in every selected report as failures.
    pub strict: bool,
    /// Number of clone pairs to retain, or zero for all.
    pub top: usize,
}

#[derive(Serialize)]
struct Location {
    file: String,
    line: usize,
    function: String,
}

impl Location {
    fn new(path: &Path, function: &str, line: usize) -> Self {
        Self {
            file: path_text(path),
            line,
            function: function.to_owned(),
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}:{} {}", self.file, self.line, self.function)
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn function_order(a: &Location, b: &Location) -> Ordering {
    (&a.file, a.line, &a.function).cmp(&(&b.file, b.line, &b.function))
}

/// The selected reports along with the overall enforcement decision.
#[derive(Serialize)]
pub struct Report {
    ok: bool,
    elapsed_ms: u128,
    scan: ScanStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    clones: Option<clones::CloneReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    complexity: Option<complexity::Complexity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shape: Option<shape::Shape>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tests: Option<test_audit::TestAudit>,
}

impl Report {
    /// Scan first-party Rust source under `crates/` and run the selected reports.
    pub fn run(root: &Path, config: &Config, options: &Options<'_>) -> Result<Self, String> {
        let started = Instant::now();
        let sections = options.sections.selected();
        let coverage = if sections.complexity {
            options
                .lcov
                .map(|path| complexity::Coverage::load(root, path))
                .transpose()?
        } else {
            None
        };
        let mut scan =
            scan::Scan::run(root, options.cache, sections).map_err(|err| err.to_string())?;
        let mut complexity = sections.complexity.then(complexity::Complexity::default);
        let mut tests = sections.tests.then(test_audit::TestAudit::new);
        let mut candidates = Vec::new();
        let mut loc = BTreeMap::new();
        for (path, file) in &mut scan.files {
            if let Some(tests) = &mut tests {
                tests.record(path, std::mem::take(&mut file.tests), &config.tests);
            }
            if let Some(complexity) = &mut complexity
                && !config.limits.allow_non_doc_comments
            {
                for comment in &file.comments {
                    complexity.record_comment(path, comment.line, &comment.kind);
                }
            }
            if scan.test_only.contains(path) {
                continue;
            }
            if let Some(report) = &mut complexity {
                report.record_file(path, file.non_test_loc, &config.limits);
            }
            if sections.shape {
                loc.insert(path.clone(), file.non_test_loc);
            }
            for function in &mut file.production {
                if let Some(fingerprint) = function.fingerprint.take() {
                    candidates.push(clones::Candidate {
                        path,
                        name: &function.metrics.name,
                        line: function.metrics.line,
                        fingerprint,
                    });
                }
                if let Some(report) = &mut complexity {
                    report.record_function(
                        path,
                        &function.metrics,
                        &config.limits,
                        coverage.as_ref(),
                    );
                }
            }
        }
        if let Some(report) = &mut complexity {
            report.sort();
        }
        let clones = sections
            .clones
            .then(|| clones::CloneReport::compare(candidates, &config.clones, options.top));
        let shape = sections
            .shape
            .then(|| shape::Shape::measure(root, &loc, &config.workspace_shape))
            .transpose()
            .map_err(|err| err.to_string())?;
        if config.tests.mode == TestMode::Ratchet
            && let Some(audit) = &mut tests
        {
            audit.apply_ratchet(root, options.base, &config.tests)?;
        }
        let ok = !((options.strict || config.clones.mode == CloneMode::Deny)
            && clones
                .as_ref()
                .is_some_and(|report| report.matching_pairs != 0)
            || options.strict
                && complexity
                    .as_ref()
                    .is_some_and(complexity::Complexity::has_findings)
            || options.strict && shape.as_ref().is_some_and(shape::Shape::has_findings)
            || tests
                .as_ref()
                .is_some_and(|report| report.fails(options.strict, config.tests.mode)));
        Ok(Self {
            ok,
            elapsed_ms: started.elapsed().as_millis(),
            scan: scan.stats,
            clones,
            complexity,
            shape,
            tests,
        })
    }

    /// Whether the selected reports passed their enforcement policy.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.ok
    }

    /// Write the report for terminal use.
    pub fn render(&self, out: &mut impl Write, top: usize) -> io::Result<()> {
        let mut budget = OutputBudget::new(top);
        if let Some(report) = &self.clones {
            report.render(out, &mut budget)?;
        }
        if let Some(report) = &self.complexity {
            report.render(out, &mut budget)?;
        }
        if let Some(report) = &self.shape {
            report.render(out, &mut budget)?;
        }
        if let Some(report) = &self.tests {
            report.render(out, &mut budget)?;
        }
        budget.finish(out)?;
        writeln!(
            out,
            "norn-gate: {} ({} ms, files={} hits={} misses={})",
            if self.ok { "OK" } else { "FAILED" },
            self.elapsed_ms,
            self.scan.files_scanned,
            self.scan.cache_hits,
            self.scan.cache_misses
        )
    }
}

struct OutputBudget {
    remaining: usize,
    omitted: usize,
}

impl OutputBudget {
    fn new(top: usize) -> Self {
        Self {
            remaining: if top == 0 { usize::MAX } else { top },
            omitted: 0,
        }
    }

    fn take(&mut self, count: usize) -> usize {
        let shown = self.remaining.min(count);
        self.remaining = self.remaining.saturating_sub(shown);
        self.omitted = self.omitted.saturating_add(count.saturating_sub(shown));
        shown
    }

    fn finish(&self, out: &mut impl Write) -> io::Result<()> {
        if self.omitted != 0 {
            writeln!(out, "... +{} more (--top 0 for all)", self.omitted)?;
        }
        Ok(())
    }
}
