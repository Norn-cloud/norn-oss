use super::{BTreeMap, BTreeSet, EXT, Subject, Value, array, at, string};

#[cfg(test)]
mod tests;

const MAX_PARENTS: usize = 32;

#[derive(Default)]
pub(super) struct Definitions<'a> {
    rows: BTreeMap<&'a str, Option<&'a Value>>,
    extended: BTreeSet<&'a str>,
    external: BTreeMap<&'a str, &'a str>,
}

impl<'a> Definitions<'a> {
    pub(super) fn include(&mut self, payload: &'a Value) {
        if let Some(name) = string(payload, "/objectType/name") {
            self.rows
                .entry(name)
                .and_modify(|row| *row = None)
                .or_insert(Some(payload));
        }
        if let Some(target) = string(payload, "/objectTypeExtension/target") {
            self.extended.insert(target);
        }
    }

    pub(super) fn record_external_writer(&mut self, kind: &'a str, id: &'a str) {
        self.external
            .entry(kind)
            .and_modify(|prior| *prior = (*prior).min(id))
            .or_insert(id);
    }

    pub(super) fn attach(&self, subject: &mut Subject<'a>) {
        let mut current = subject.name;
        let mut seen = BTreeSet::new();
        loop {
            let Some(payload) = self.rows.get(current).copied().flatten() else {
                subject
                    .boundaries
                    .insert(format!("missing or ambiguous definition of {current}"));
                return;
            };
            if self.extended.contains(current) {
                subject
                    .boundaries
                    .insert(format!("extended definition of {current}"));
                return;
            }
            if seen.len() > MAX_PARENTS || !seen.insert(current) {
                subject
                    .boundaries
                    .insert(format!("unresolved lineage at {current}"));
                return;
            }
            let stored = at(payload, "/objectType");
            let object = at(at(payload, EXT), "/object");
            if !object.is_null()
                && (object.get("extends") != stored.get("extends")
                    || string(object, "/name") != Some(current))
            {
                subject
                    .boundaries
                    .insert(format!("inconsistent definition of {current}"));
                return;
            }
            if object.get("namingSeries").is_some()
                || stored.get("namingSeries").is_some()
                || array(at(stored, "/identity"))
                    .iter()
                    .any(|key| key.get("namingSeries").is_some())
            {
                subject
                    .boundaries
                    .insert(format!("generated identity on {current}"));
                return;
            }
            if current != subject.name {
                if let Some(writer) = self.external.get(current) {
                    subject
                        .boundaries
                        .insert(format!("external writer {writer} on ancestor {current}"));
                }
                subject.ancestors.push(payload);
            }
            let Some(parent) = stored.get("extends") else {
                return;
            };
            let Some(name) = parent.as_str() else {
                subject
                    .boundaries
                    .insert(format!("unresolved parent of {current}"));
                return;
            };
            current = name;
        }
    }
}
