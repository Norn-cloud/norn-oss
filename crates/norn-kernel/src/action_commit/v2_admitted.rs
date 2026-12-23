use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_core::CoreEnv;
use norn_ir::v2::core::RulePayloadV3;

const MAX_FORMS: usize = 512;

struct Form {
    payload: RulePayloadV3,
    env: CoreEnv,
    facts: Arc<ProgramFacts>,
}

#[derive(Default)]
struct Forms {
    held: usize,
    by_rule: BTreeMap<String, Vec<Form>>,
}

fn find(forms: &Forms, payload: &RulePayloadV3, env: &CoreEnv) -> Option<Arc<ProgramFacts>> {
    forms
        .by_rule
        .get(&payload.rule_id)?
        .iter()
        .find(|form| form.env == *env && form.payload == *payload)
        .map(|form| Arc::clone(&form.facts))
}

pub(super) fn rule_facts(
    payload: &RulePayloadV3,
    env: &CoreEnv,
) -> Result<Arc<ProgramFacts>, String> {
    static CHECKED: OnceLock<Mutex<Forms>> = OnceLock::new();
    let checked = CHECKED.get_or_init(|| Mutex::new(Forms::default()));
    if let Ok(forms) = checked.lock()
        && let Some(facts) = find(&forms, payload, env)
    {
        return Ok(facts);
    }
    let facts = ProgramFacts::admit_rule(payload, env)
        .map(Arc::new)
        .map_err(|e| format!("{}: {e}", payload.rule_id))?;
    if let Ok(mut forms) = checked.lock()
        && find(&forms, payload, env).is_none()
    {
        if forms.held >= MAX_FORMS {
            *forms = Forms::default();
        }
        forms.held = forms.held.saturating_add(1);
        let same_id = forms.by_rule.entry(payload.rule_id.clone()).or_default();
        same_id.push(Form {
            payload: payload.clone(),
            env: env.clone(),
            facts: Arc::clone(&facts),
        });
    }
    Ok(facts)
}
