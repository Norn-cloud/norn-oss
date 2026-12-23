use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_core::CoreEnv;
use norn_ir::v2::core::RulePayloadV3;

const MAX_RULES: usize = 512;
const MAX_FORMS: usize = 8;

struct Form {
    payload: RulePayloadV3,
    env: CoreEnv,
    facts: Arc<ProgramFacts>,
}

type Forms = BTreeMap<String, Vec<Form>>;

fn find(forms: &Forms, payload: &RulePayloadV3, env: &CoreEnv) -> Option<Arc<ProgramFacts>> {
    forms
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
    let checked = CHECKED.get_or_init(|| Mutex::new(Forms::new()));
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
        if forms.len() >= MAX_RULES && !forms.contains_key(&payload.rule_id) {
            forms.clear();
        }
        let same_id = forms.entry(payload.rule_id.clone()).or_default();
        if same_id.len() >= MAX_FORMS {
            same_id.remove(0);
        }
        same_id.push(Form {
            payload: payload.clone(),
            env: env.clone(),
            facts: Arc::clone(&facts),
        });
    }
    Ok(facts)
}
