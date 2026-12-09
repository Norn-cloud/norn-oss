use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::catalog::Catalog;
use crate::{Fault, Result, string};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Label {
    pub level: u8,
    pub bits: u64,
    #[serde(default)]
    pub overflow: BTreeSet<String>,
    pub local_only: bool,
}

pub(crate) struct Clearance<'a> {
    pub label: &'a Label,
    pub order: &'a [String],
    pub catalog: &'a Catalog,
}

fn covers(parent: &str, child: &str) -> bool {
    parent == child
        || child
            .strip_prefix(parent)
            .is_some_and(|s| s.starts_with('.'))
}

impl Clearance<'_> {
    fn names<'a>(&'a self, label: &'a Label) -> Result<BTreeSet<&'a str>> {
        let mut names: BTreeSet<_> = label.overflow.iter().map(String::as_str).collect();
        for bit in 0..64 {
            if label.bits & (1_u64 << bit) != 0 {
                let name = self.order.get(bit).ok_or(Fault::Code("unknown-marking"))?;
                names.insert(name);
            }
        }
        Ok(names)
    }

    pub fn validate(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for name in self.order {
            if !self.catalog.markings.contains_key(name) || !seen.insert(name) {
                return Err(Fault::Code("unknown-marking"));
            }
        }
        for grant in self.names(self.label)? {
            if grant.split('.').any(str::is_empty)
                || !self.catalog.markings.keys().any(|id| covers(grant, id))
            {
                return Err(Fault::Code("unknown-marking"));
            }
        }
        Ok(())
    }

    fn marked(&self, name: &str, grants: &BTreeSet<&str>) -> Result<bool> {
        let marking = self
            .catalog
            .markings
            .get(name)
            .ok_or(Fault::Code("unknown-marking"))?;
        let level = match string(&marking["severity"])? {
            "low" => 1,
            "moderate" => 2,
            "high" => 3,
            "critical" => 4,
            _ => return Err(Fault::Code("unknown-marking")),
        };
        let category = string(&marking["category"])?;
        let local = covers("local_only", name) || covers("local_only", category);
        Ok(self.label.level >= level
            && (self.label.local_only || !local)
            && grants.iter().any(|g| covers(g, name)))
    }

    pub fn visible(&self, label: &Label, markings: &[String]) -> Result<bool> {
        let mut visible =
            self.label.level >= label.level && (!label.local_only || self.label.local_only);
        let grants = self.names(self.label)?;
        for name in self
            .names(label)?
            .into_iter()
            .chain(markings.iter().map(String::as_str))
        {
            visible &= self.marked(name, &grants)?;
        }
        Ok(visible)
    }
}
