use std::collections::{BTreeMap, BTreeSet};

use super::{Action, Columns, Program, Result, Shape, direct_input};

type Labels = BTreeSet<String>;
type Assignments<'a> = BTreeMap<&'a str, &'a str>;

impl Columns {
    pub(in super::super) fn count_key(&self) -> &'static str {
        if self.classifications.is_empty() {
            "writeOnlyFieldCount"
        } else {
            "isolatedFieldCount"
        }
    }

    pub(in super::super) fn inputs<'a>(&'a self, action: &'a Action) -> Result<Assignments<'a>> {
        let mut private = BTreeMap::new();
        for key in &self.names {
            if !self.classifications.contains_key(key)
                && let Some(rule) = action.writes.get(key)
                && private.insert(direct_input(rule)?, key.as_str()).is_some()
            {
                return Err("each marked column needs a dedicated input".into());
            }
        }
        Ok(private)
    }

    fn amount_inputs<'a>(
        &'a self,
        private: &Assignments<'_>,
        used: &Shape,
        mut labels: Option<&'a Labels>,
    ) -> bool {
        for input in used.keys() {
            let Some(source) = private
                .get(input.as_str())
                .and_then(|key| self.amounts.get(*key))
            else {
                return false;
            };
            if labels.is_some_and(|expected| expected != source) {
                return false;
            }
            labels = Some(source);
        }
        true
    }

    fn check_classification(
        &self,
        rule: &Program,
        labels: &Labels,
        private: &Assignments<'_>,
    ) -> Result<()> {
        let mut used = Shape::new();
        rule.include_inputs(&mut used)?;
        if rule.needs_output_check()?
            || rule.peer_reads().next().is_some()
            || rule
                .read_fields()
                .any(|key| self.amounts.get(key) != Some(labels))
            || !self.amount_inputs(private, &used, Some(labels))
        {
            return Err("classification must use only amounts with matching markings".into());
        }
        Ok(())
    }

    fn private_guard(&self, rule: &Program, private: &Assignments<'_>) -> Result<bool> {
        if private.is_empty() {
            return Ok(false);
        }
        let mut used = Shape::new();
        rule.include_inputs(&mut used)?;
        Ok(!used.is_empty()
            && rule.read_fields().next().is_none()
            && rule.peer_reads().next().is_none()
            && self.amount_inputs(private, &used, None))
    }

    pub(in super::super) fn amount_guards<'a>(
        &self,
        action: &'a Action,
    ) -> Result<(Shape, Vec<&'a Program>)> {
        let private = self.inputs(action)?;
        let mut guards = Vec::new();
        let mut used = Shape::new();
        for guard in &action.refusals {
            if self.private_guard(guard, &private)? {
                guard.include_inputs(&mut used)?;
                guards.push(guard);
            }
        }
        Ok((used, guards))
    }

    pub(in super::super) fn public_rules<'a>(
        &self,
        action: &'a Action,
    ) -> Result<Vec<&'a Program>> {
        let private = self.inputs(action)?;
        let mut public = Vec::new();
        for rule in &action.refusals {
            if !self.private_guard(rule, &private)? {
                self.disjoint(rule, &private)?;
                public.push(rule);
            }
        }
        for (key, rule) in &action.writes {
            if let Some(labels) = self.classifications.get(key) {
                self.check_classification(rule, labels, &private)?;
            } else if !self.names.contains(key) {
                self.disjoint(rule, &private)?;
                public.push(rule);
            }
        }
        Ok(public)
    }
}
