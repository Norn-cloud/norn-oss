//! First-party crate and workspace size reporting.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::complexity::ratio;
use crate::ScanError;
use crate::config::WorkspaceShape;
use crate::test_loc::cargo_package_name;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Outlier {
    BelowMinimum,
    AboveMaximum,
}

#[derive(Serialize)]
struct CrateShape {
    package: String,
    directory: String,
    non_test_loc: usize,
    outlier: Option<Outlier>,
}

#[derive(Serialize)]
pub(super) struct Shape {
    crates: Vec<CrateShape>,
    total_non_test_loc: usize,
    mean_loc_per_crate: Option<f64>,
    mean_outside_band: bool,
}

impl Shape {
    pub(super) fn measure(
        root: &Path,
        loc: &BTreeMap<PathBuf, usize>,
        limits: &WorkspaceShape,
    ) -> Result<Self, ScanError> {
        let mut by_directory = BTreeMap::<PathBuf, usize>::new();
        for (file, lines) in loc {
            if let Some(directory) = file
                .ancestors()
                .find(|ancestor| ancestor.parent() == Some(Path::new("crates")))
            {
                let total = by_directory.entry(directory.to_path_buf()).or_default();
                *total = total.saturating_add(*lines);
            }
        }
        let mut crates = Vec::new();
        let mut total_non_test_loc = 0_usize;
        let entries = walkdir::WalkDir::new(root.join("crates"))
            .min_depth(1)
            .max_depth(1)
            .sort_by_file_name();
        for entry in entries {
            let entry = entry.map_err(ScanError::Walk)?;
            if !entry.file_type().is_dir() || entry.file_name() == "target" {
                continue;
            }
            let Some(package) = cargo_package_name(entry.path())? else {
                continue;
            };
            let directory = Path::new("crates").join(entry.file_name());
            let non_test_loc = by_directory.get(&directory).copied().unwrap_or_default();
            let outlier = if non_test_loc < limits.min_crate_loc {
                Some(Outlier::BelowMinimum)
            } else if non_test_loc > limits.max_crate_loc {
                Some(Outlier::AboveMaximum)
            } else {
                None
            };
            total_non_test_loc = total_non_test_loc.saturating_add(non_test_loc);
            crates.push(CrateShape {
                package,
                directory: super::path_text(&directory),
                non_test_loc,
                outlier,
            });
        }
        let [lower, upper] = limits.loc_per_crate_band;
        let mean_loc_per_crate =
            (!crates.is_empty()).then(|| ratio(total_non_test_loc, crates.len()));
        let mean_outside_band = mean_loc_per_crate.is_some()
            && (total_non_test_loc < lower.saturating_mul(crates.len())
                || total_non_test_loc > upper.saturating_mul(crates.len()));
        Ok(Self {
            crates,
            total_non_test_loc,
            mean_loc_per_crate,
            mean_outside_band,
        })
    }

    pub(super) fn has_findings(&self) -> bool {
        self.mean_outside_band || self.crates.iter().any(|entry| entry.outlier.is_some())
    }

    pub(super) fn render(
        &self,
        out: &mut impl std::io::Write,
        budget: &mut super::OutputBudget,
    ) -> std::io::Result<()> {
        writeln!(
            out,
            "Workspace shape: {} crate(s), {} non-test LOC",
            self.crates.len(),
            self.total_non_test_loc
        )?;
        if let Some(mean) = self.mean_loc_per_crate {
            let status = if self.mean_outside_band {
                " (outside the configured band)"
            } else {
                ""
            };
            writeln!(out, "  Workspace mean: {mean:.1} LOC/crate{status}")?;
        }
        for entry in self.crates.iter().take(budget.take(self.crates.len())) {
            let status = match entry.outlier {
                Some(Outlier::BelowMinimum) => " (below minimum)",
                Some(Outlier::AboveMaximum) => " (above maximum)",
                None => "",
            };
            writeln!(
                out,
                "  {}  {} LOC{status}",
                entry.package, entry.non_test_loc
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_mixed_crate_sizes_and_includes_an_empty_crate()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        for package in ["empty", "small", "large"] {
            let directory = root.path().join("crates").join(package);
            std::fs::create_dir_all(&directory)?;
            std::fs::write(
                directory.join("Cargo.toml"),
                format!("[package]\nname = '{package}'"),
            )?;
        }
        let loc = BTreeMap::from([
            (PathBuf::from("crates/small/src/lib.rs"), 4),
            (PathBuf::from("crates/large/src/lib.rs"), 44),
        ]);
        let shape = Shape::measure(
            root.path(),
            &loc,
            &WorkspaceShape {
                min_crate_loc: 5,
                max_crate_loc: 40,
                loc_per_crate_band: [17, 26],
            },
        )?;
        assert_eq!(shape.total_non_test_loc, 48);
        assert!(shape.mean_outside_band);
        assert!(
            (shape.mean_loc_per_crate.ok_or("missing workspace mean")? - 16.0).abs() < f64::EPSILON
        );
        assert!(
            shape.crates.iter().any(|item| item.package == "empty"
                && matches!(item.outlier, Some(Outlier::BelowMinimum)))
        );
        assert!(
            shape.crates.iter().any(|item| item.package == "large"
                && matches!(item.outlier, Some(Outlier::AboveMaximum)))
        );
        Ok(())
    }
}
