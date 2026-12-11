//! Production AST detection of ambient wall-clock and ambient RNG usage
//! for the `no-ambient-wall-clock` and `no-ambient-rng` Datalog laws.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, ExprPath, ItemExternCrate, ItemUse};

use crate::production_ast::{imports, name, production_members, production_node};

/// Ambient determinism findings for one production source file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct AmbientDeterminism {
    pub(super) wall_clock: bool,
    pub(super) rng: bool,
}

#[derive(Default)]
struct Detector {
    wall_clock: bool,
    rng: bool,
    clock_aliases: BTreeSet<String>,
    offset_aliases: BTreeSet<String>,
    random_state_aliases: BTreeSet<String>,
}

impl Detector {
    fn record_use(&mut self, path: &[String], alias: &str) {
        if matches!(path.first().map(String::as_str), Some("rand" | "getrandom"))
            || matches!(
                path.last().map(String::as_str),
                Some("thread_rng" | "OsRng")
            )
        {
            self.rng = true;
        }
        if let (Some(prev), Some(last)) = (
            path.len()
                .checked_sub(2)
                .and_then(|idx| path.get(idx))
                .map(String::as_str),
            path.last().map(String::as_str),
        ) {
            match (prev, last) {
                ("time", "SystemTime")
                | ("chrono", "Utc" | "Local")
                | ("jiff", "Timestamp" | "Zoned") => {
                    self.clock_aliases.insert(alias.to_owned());
                }
                ("time", "OffsetDateTime") => {
                    self.offset_aliases.insert(alias.to_owned());
                }
                ("hash_map", "RandomState") => {
                    self.random_state_aliases.insert(alias.to_owned());
                }
                _ => {}
            }
        }
    }

    fn check_expr_path(&mut self, path: &syn::Path) {
        let segs: Vec<String> = path
            .segments
            .iter()
            .map(|segment| name(&segment.ident))
            .collect();
        if matches!(segs.first().map(String::as_str), Some("rand" | "getrandom"))
            || matches!(
                segs.last().map(String::as_str),
                Some("thread_rng" | "OsRng")
            )
        {
            self.rng = true;
        }
        if let (Some(prev), Some(last)) = (
            segs.len()
                .checked_sub(2)
                .and_then(|idx| segs.get(idx))
                .map(String::as_str),
            segs.last().map(String::as_str),
        ) {
            if last == "now"
                && (matches!(prev, "SystemTime" | "Utc" | "Local" | "Timestamp" | "Zoned")
                    || self.clock_aliases.contains(prev))
            {
                self.wall_clock = true;
            }
            if matches!(last, "now_utc" | "now_local")
                && (prev == "OffsetDateTime" || self.offset_aliases.contains(prev))
            {
                self.wall_clock = true;
            }
            if matches!(last, "new" | "default")
                && (prev == "RandomState" || self.random_state_aliases.contains(prev))
            {
                self.rng = true;
            }
        }
    }
}

impl<'ast> Visit<'ast> for Detector {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        imports(&item.tree, &mut Vec::new(), &mut |path, alias| {
            self.record_use(path, alias);
        });
    }

    fn visit_item_extern_crate(&mut self, item: &'ast ItemExternCrate) {
        if matches!(name(&item.ident).as_str(), "rand" | "getrandom") {
            self.rng = true;
        }
    }

    fn visit_expr_path(&mut self, node: &'ast ExprPath) {
        if node.qself.is_none() {
            self.check_expr_path(&node.path);
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(func) = call.func.as_ref()
            && func.qself.is_none()
            && func.path.segments.len() == 1
            && func
                .path
                .segments
                .first()
                .is_some_and(|seg| name(&seg.ident) == "rng")
            && call.args.is_empty()
        {
            self.rng = true;
        }
        visit::visit_expr_call(self, call);
    }
}

/// Detect ambient wall-clock and ambient RNG usage in production code of `syntax`.
pub(super) fn detect(syntax: &syn::File) -> AmbientDeterminism {
    let mut detector = Detector::default();
    detector.visit_file(syntax);
    AmbientDeterminism {
        wall_clock: detector.wall_clock,
        rng: detector.rng,
    }
}
