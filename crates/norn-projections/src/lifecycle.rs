use std::collections::BTreeMap;
use std::fmt::Write as _;

use norn_ir::{Lifecycle, ObjectTypeDef, PropertyType};

pub const LIFECYCLE_DIAGRAM_DIR: &str = "projections/lifecycles";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleDiagram {
    pub path: String,
    pub mermaid: String,
}

#[must_use]
pub fn lifecycle_diagram_path(object_type: &str, property: &str) -> String {
    format!("{LIFECYCLE_DIAGRAM_DIR}/{object_type}.{property}.mmd")
}

fn sanitize_title_token(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

#[must_use]
pub fn lifecycle_diagram(
    object_type: &str,
    states: &[&str],
    lifecycle: &Lifecycle,
) -> LifecycleDiagram {
    let property = lifecycle.property.as_str();
    let title_object = sanitize_title_token(object_type);
    let title_property = sanitize_title_token(property);
    LifecycleDiagram {
        path: lifecycle_diagram_path(object_type, property),
        mermaid: format!(
            "---\ntitle: {title_object} {title_property} lifecycle\n---\n{}",
            lifecycle_state_diagram(states, lifecycle)
        ),
    }
}

#[must_use]
pub fn declared_lifecycle_diagrams(def: &ObjectTypeDef) -> Vec<LifecycleDiagram> {
    def.lifecycles
        .iter()
        .filter_map(|lifecycle| {
            let property = def
                .properties
                .iter()
                .find(|property| property.id == lifecycle.property)?;
            let PropertyType::Enum { values } = &property.property_type else {
                return None;
            };
            let states: Vec<&str> = values.iter().map(|value| value.value.as_str()).collect();
            Some(lifecycle_diagram(def.name.as_str(), &states, lifecycle))
        })
        .collect()
}

#[must_use]
pub fn lifecycle_state_diagram(states: &[&str], lifecycle: &Lifecycle) -> String {
    let mut names: Vec<&str> = Vec::with_capacity(states.len());
    let mut state_indices: BTreeMap<&str, usize> = BTreeMap::new();
    for &state in states {
        if !state_indices.contains_key(state) {
            state_indices.insert(state, names.len());
            names.push(state);
        }
    }
    let used = lifecycle.initial.iter().chain(&lifecycle.terminal).chain(
        lifecycle.transitions.iter().flat_map(|transition| {
            transition
                .from
                .iter()
                .chain(std::iter::once(&transition.to))
        }),
    );
    for name in used {
        if !state_indices.contains_key(name.as_str()) {
            state_indices.insert(name.as_str(), names.len());
            names.push(name);
        }
    }
    let node = |name: &str| {
        state_indices
            .get(name)
            .map_or_else(String::new, |index| format!("s{index}"))
    };

    let mut out = String::from("stateDiagram-v2\n");
    for (index, name) in names.iter().enumerate() {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible; its trait signature still returns Result"
        )]
        let _ = writeln!(out, "    state \"{}\" as s{index}", escape(name));
    }
    for state in &lifecycle.initial {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible; its trait signature still returns Result"
        )]
        let _ = writeln!(out, "    [*] --> {}", node(state));
    }
    for transition in &lifecycle.transitions {
        for from in &transition.from {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "fmt::Write for String is infallible; its trait signature still returns Result"
            )]
            let _ = writeln!(
                out,
                "    {} --> {} : {}",
                node(from),
                node(&transition.to),
                escape(transition.id.as_str())
            );
        }
    }
    for state in &lifecycle.terminal {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible; its trait signature still returns Result"
        )]
        let _ = writeln!(out, "    {} --> [*]", node(state));
    }
    out
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '#' => out.push_str("#35;"),
            '"' => out.push_str("#quot;"),
            ';' => out.push_str("#59;"),
            ':' => out.push_str("#58;"),
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}
