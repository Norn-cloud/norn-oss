use super::{Graph, property};
use crate::entity_instance::EffectiveKey;
use crate::naming_series::{NamingPatternToken, parse_naming_series_pattern};
use norn_ir::{NamingSeriesIR, ObjectTypeDef};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn add_keys(graph: &mut Graph, object: &ObjectTypeDef) -> Result<(), String> {
    for declaration in &object.identity {
        let key = EffectiveKey::new(&object.name, declaration);
        let node = graph.node(&Value::Null);
        let mut properties = Vec::with_capacity(key.components.len());
        for (position, field) in key.components.iter().enumerate() {
            if let Some(target) = property(object, field.as_str()) {
                graph.edge(node, target, format!("key:{position}"))?;
                properties.push(Value::Null);
            } else {
                properties.push(json!(field));
            }
        }
        let mut external = Vec::new();
        for (field, steps) in &key.normalize {
            if let Some(target) = property(object, field.as_str()) {
                graph.edge(node, target, format!("normalize:{}", json!(steps)))?;
            } else {
                external.push(json!([field, steps]));
            }
        }
        let series = key
            .naming_series
            .as_ref()
            .map(|plan| encode_naming_series(graph, object, node, plan))
            .transpose()?;
        graph.replace(
            node,
            &json!(["key", properties, series, key.match_policy, external]),
        )?;
    }
    Ok(())
}

fn encode_naming_series(
    graph: &mut Graph,
    object: &ObjectTypeDef,
    node: usize,
    series: &NamingSeriesIR,
) -> Result<Value, String> {
    let pattern = match parse_naming_series_pattern(&series.pattern) {
        Ok(tokens) => {
            let mut encoded = Vec::with_capacity(tokens.len());
            for (position, token) in tokens.into_iter().enumerate() {
                let item = match token {
                    NamingPatternToken::Literal(text) => json!(["literal", text]),
                    NamingPatternToken::YearFour => json!(["date", "YYYY"]),
                    NamingPatternToken::YearTwo => json!(["date", "YY"]),
                    NamingPatternToken::Month => json!(["date", "MM"]),
                    NamingPatternToken::Day => json!(["date", "DD"]),
                    NamingPatternToken::Counter { width } => json!(["counter", width]),
                    NamingPatternToken::ScopeField(field) => {
                        if let Some(target) = property(object, field) {
                            graph.edge(node, target, format!("series:pattern:{position}"))?;
                            json!(["scope"])
                        } else {
                            json!(["externalScope", field])
                        }
                    }
                };
                encoded.push(item);
            }
            json!({"tokens": encoded})
        }
        Err(_) => json!({"raw": series.pattern}),
    };
    let mut local_scope = BTreeSet::new();
    let mut external_scope = BTreeSet::new();
    for field in &series.scope_fields {
        if let Some(target) = property(object, field.as_str()) {
            if local_scope.insert(target) {
                graph.edge(node, target, "series:scope")?;
            }
        } else {
            external_scope.insert(field.as_str());
        }
    }
    Ok(json!({
        "pattern": pattern,
        "timezone": series.timezone,
        "externalScopeFields": external_scope,
        "resetPolicy": series.reset_policy,
        "gapPolicy": series.gap_policy,
    }))
}
