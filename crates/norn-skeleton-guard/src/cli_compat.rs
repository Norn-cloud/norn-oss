use crate::retirements::Retirements;
use crate::{Violation, violation};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const PATH: &str = "crates/norn-cli/cli.contract.json";

#[derive(Deserialize)]
pub(crate) struct Command {
    format: Option<String>,
    args: BTreeMap<String, Argument>,
    pub(crate) subcommands: BTreeMap<String, Command>,
}

#[derive(Deserialize)]
struct Argument {
    long: Option<String>,
    short: Option<String>,
    aliases: BTreeSet<String>,
    #[serde(flatten)]
    shape: Shape,
    multiple: bool,
    required: bool,
    default: Vec<String>,
    values: BTreeSet<String>,
}

#[derive(Deserialize, PartialEq)]
struct Shape {
    positional: bool,
    takes_value: bool,
}

impl Argument {
    fn accepts(&self, old: &Self) -> bool {
        let accepts_long =
            |name: &String| self.long.as_ref() == Some(name) || self.aliases.contains(name);
        old.long.as_ref().is_none_or(accepts_long)
            && old.aliases.iter().all(accepts_long)
            && (old.short.is_none() || self.short == old.short)
            && self.shape == old.shape
            && (!old.multiple || self.multiple)
            && (old.required || !self.required)
            && self.default == old.default
            && (self.values.is_empty()
                || (!old.values.is_empty() && old.values.is_subset(&self.values)))
    }
}

impl Command {
    pub(crate) fn is_v1_to_v2_transition(&self, old: &Self) -> bool {
        old.format.as_deref() == Some("norn-cli-contract/1")
            && self.format.as_deref() == Some("norn-cli-contract/2")
    }

    pub(crate) fn compare(
        &self,
        old: &Self,
        path: &str,
        retired: &Retirements,
        out: &mut Vec<Violation>,
    ) {
        let mut reject = |detail: String| {
            out.push(violation(
                "cli-contract",
                format!("{PATH}: {path}: {detail}"),
            ));
        };
        if self.format != old.format {
            reject("changed snapshot format".to_owned());
        }
        for (name, arg) in &old.args {
            if !self.args.get(name).is_some_and(|new| new.accepts(arg)) {
                reject(format!("removed or narrowed argument {name}"));
            }
        }
        for (name, arg) in &self.args {
            if arg.required && !old.args.contains_key(name) {
                reject(format!("new required argument {name}"));
            }
        }
        for (name, cmd) in &old.subcommands {
            let child = format!("{path} {name}");
            if let Some(new) = self.subcommands.get(name) {
                new.compare(cmd, &child, retired, out);
            } else {
                cmd.removed(&child, retired, out);
            }
        }
    }

    fn removed(&self, path: &str, retired: &Retirements, out: &mut Vec<Violation>) {
        if !path
            .strip_prefix("norn ")
            .is_some_and(|name| retired.entry(&format!("cli {name}")))
        {
            out.push(violation("cli-contract", format!("{PATH}: removed {path}")));
        }
        for (name, cmd) in &self.subcommands {
            cmd.removed(&format!("{path} {name}"), retired, out);
        }
    }
}
