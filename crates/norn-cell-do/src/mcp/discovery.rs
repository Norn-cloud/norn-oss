use std::collections::BTreeMap;

use norn_api::refusal::Refusal;
use norn_ir::{RuntimeObject, RuntimeValue};

use super::{field, object, optional_string, string};

pub(super) struct DiscoveryFilter {
    search: String,
    prefix: String,
}

impl DiscoveryFilter {
    pub(super) fn from_args(arguments: &RuntimeObject) -> Result<Self, Refusal> {
        let lower = |name| {
            optional_string(arguments, name).map(|value| value.unwrap_or_default().to_lowercase())
        };
        Ok(Self {
            search: lower("search")?,
            prefix: lower("prefix")?,
        })
    }

    fn matches(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        name.starts_with(&self.prefix) && name.contains(&self.search)
    }

    fn retain_matches(&self, items: &mut Vec<RuntimeValue>) {
        items.retain(|entry| {
            if let Some(name) = entry.as_str() {
                return self.matches(name);
            }
            ["id", "artifactId", "name", "title"]
                .iter()
                .filter_map(|key| super::field(entry, key))
                .chain(
                    entry
                        .pointer("/type_params/metric_aggregation_params/semantic_model")
                        .and_then(RuntimeValue::as_str),
                )
                .any(|name| self.matches(name))
        });
    }

    pub(super) fn apply(&self, mut catalog: RuntimeValue, fields: &[&str]) -> RuntimeValue {
        if self.search.is_empty() && self.prefix.is_empty() {
            return catalog;
        }
        let Some(root) = catalog.as_object_mut() else {
            return catalog;
        };
        for field in fields {
            if let Some(RuntimeValue::Array(items)) = root.get_mut(*field) {
                self.retain_matches(items);
            }
        }
        catalog
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(super) enum CatalogDetail {
    #[default]
    Summary,
    Full,
}

#[derive(serde::Deserialize)]
pub(super) struct CatalogArgs {
    #[serde(default)]
    pub(super) detail: CatalogDetail,
    #[serde(default)]
    pub(super) names: Vec<String>,
}

impl CatalogArgs {
    pub(super) fn project(
        &self,
        value: RuntimeValue,
        questions: &[String],
        tools: &BTreeMap<String, String>,
        filter: &DiscoveryFilter,
    ) -> Result<RuntimeValue, Refusal> {
        match self.detail {
            CatalogDetail::Summary => Ok(filter.apply(
                catalog_summary(&value, questions, tools),
                &["types", "laws", "actions", "questions"],
            )),
            CatalogDetail::Full
                if (1..=20).contains(&self.names.len())
                    && self.names.iter().all(|name| !name.trim().is_empty()) =>
            {
                Ok(filter.apply(catalog_full(value, &self.names), &["artifacts"]))
            }
            CatalogDetail::Full => Err(Refusal::invalid(
                "detail full requires 1 to 20 nonblank artifact ids or names",
            )),
        }
    }
}

/// The first sentence of a description, for a one-line summary.
fn line(text: &str) -> String {
    let trimmed = text.trim();
    let end = trimmed
        .char_indices()
        .find(|&(index, c)| {
            c == '\n'
                || (c == '.'
                    && trimmed
                        .get(index.saturating_add(1)..)
                        .is_none_or(|rest| rest.is_empty() || rest.starts_with(' ')))
        })
        .map_or(trimmed.len(), |(index, _)| index);
    trimmed.get(..end).unwrap_or(trimmed).to_owned()
}

/// `stock_cost` as `stock cost`, `docs.ScannedDocument` as `ScannedDocument`.
fn words(name: &str) -> String {
    name.rsplit('.').next().unwrap_or(name).replace('_', " ")
}

/// A human title for a derived metric, from its declared parts (never its
/// encoded name): `Holding stock cost, latest by observed at`.
fn metric_title(
    model: &str,
    expression: &str,
    time: &str,
    links: &[String],
    latest: bool,
) -> String {
    let path: Vec<String> = links
        .iter()
        .map(|link| words(link))
        .chain([words(time)])
        .collect();
    let how = if latest { "latest by" } else { "by" };
    format!(
        "{} {}, {how} {}",
        words(model),
        words(expression),
        path.join(" ")
    )
}

/// `norn_list_metrics` and `norn_question_catalog` with a `title` on each
/// metric: the same metrics, named for a person.
pub(super) fn titled_metrics(mut value: RuntimeValue) -> RuntimeValue {
    let Some(RuntimeValue::Array(metrics)) = value
        .as_object_mut()
        .and_then(|root| root.get_mut("metrics"))
    else {
        return value;
    };
    for metric in metrics.iter_mut() {
        let snapshot = metric.clone();
        let Some(entry) = metric.as_object_mut() else {
            continue;
        };
        if entry.contains_key("title") {
            continue;
        }
        let title = if let Some(model) = field(&snapshot, "objectType") {
            let links: Vec<String> = snapshot
                .get("timeLinks")
                .and_then(RuntimeValue::as_array)
                .map_or_default(|links| {
                    links
                        .iter()
                        .filter_map(|link| link.as_str().map(str::to_owned))
                        .collect()
                });
            let latest = snapshot
                .pointer("/additivity/aggregate")
                .and_then(RuntimeValue::as_str)
                == Some("last");
            metric_title(
                model,
                field(&snapshot, "expression").unwrap_or_default(),
                field(&snapshot, "timeProperty").unwrap_or_default(),
                &links,
                latest,
            )
        } else if let Some(params) = snapshot.pointer("/type_params/metric_aggregation_params") {
            let links: Vec<String> = snapshot
                .pointer("/x-norn/timeDimension/links")
                .and_then(RuntimeValue::as_array)
                .map_or_default(|links| {
                    links
                        .iter()
                        .filter_map(|link| link.as_str().map(str::to_owned))
                        .collect()
                });
            let time = snapshot
                .pointer("/x-norn/timeDimension/property")
                .and_then(RuntimeValue::as_str)
                .or_else(|| field(params, "agg_time_dimension"))
                .unwrap_or_default();
            let latest = params
                .get("non_additive_dimension")
                .is_some_and(|value| !value.is_null());
            metric_title(
                field(params, "semantic_model").unwrap_or_default(),
                snapshot
                    .pointer("/type_params/expr")
                    .and_then(RuntimeValue::as_str)
                    .unwrap_or_default(),
                time,
                &links,
                latest,
            )
        } else {
            continue;
        };
        entry.insert("title".into(), RuntimeValue::String(title));
    }
    value
}

/// One declared type, one line: its name, what it is, its properties and links.
fn type_summary(id: &str, payload: &RuntimeValue) -> Option<RuntimeValue> {
    let declared = payload
        .get("interface")
        .or_else(|| payload.get("objectType"))
        .or_else(|| payload.get("entity"))?;
    let properties: Vec<RuntimeValue> = declared
        .get("properties")
        .and_then(RuntimeValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|property| field(property, "id").map(string))
        .collect();
    let links: Vec<RuntimeValue> = declared
        .get("links")
        .and_then(RuntimeValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|link| {
            Some(string(&format!(
                "{} -> {}",
                field(link, "id")?,
                field(link, "target")?
            )))
        })
        .collect();
    Some(object(vec![
        ("name", string(field(declared, "name").unwrap_or(id))),
        ("artifactId", string(id)),
        (
            "about",
            string(&line(field(declared, "description").unwrap_or_default())),
        ),
        ("properties", RuntimeValue::Array(properties)),
        ("links", RuntimeValue::Array(links)),
    ]))
}

/// `norn_catalog`'s default answer: every declared type, law, action and
/// question, one line each, with the version; the full artifacts stay behind
/// `detail: full`.
pub(super) fn catalog_summary(
    catalog: &RuntimeValue,
    question_names: &[String],
    tools: &BTreeMap<String, String>,
) -> RuntimeValue {
    let mut types = Vec::new();
    let mut laws = Vec::new();
    let mut actions = Vec::new();
    let tool_of = |action_id: &str| {
        tools
            .iter()
            .find(|(_, id)| id.as_str() == action_id)
            .map(|(tool, _)| tool.clone())
    };
    for artifact in catalog
        .get("artifacts")
        .and_then(RuntimeValue::as_array)
        .into_iter()
        .flatten()
    {
        let kind = field(artifact, "kind").unwrap_or_default();
        let id = field(artifact, "artifactId").unwrap_or_default();
        let payload = artifact.get("payload").cloned().unwrap_or_default();
        match kind {
            "entity" => types.extend(type_summary(id, &payload)),
            "law" => laws.push(object(vec![
                ("id", string(field(&payload, "id").unwrap_or(id))),
                (
                    "about",
                    string(&line(
                        field(&payload, "description")
                            .or_else(|| field(&payload, "rationale"))
                            .unwrap_or_default(),
                    )),
                ),
            ])),
            "action" => {
                let action_id = field(&payload, "actionId").unwrap_or(id);
                let mut entry = vec![
                    ("id", string(action_id)),
                    (
                        "title",
                        string(field(&payload, "title").unwrap_or_default()),
                    ),
                ];
                if let Some(tool) = tool_of(action_id) {
                    entry.push(("tool", RuntimeValue::String(tool)));
                }
                actions.push(object(entry));
            }
            _ => {}
        }
    }
    object(vec![
        (
            "version",
            catalog.get("version").cloned().unwrap_or_default(),
        ),
        (
            "admitted",
            catalog.get("admitted").cloned().unwrap_or_default(),
        ),
        ("types", RuntimeValue::Array(types)),
        ("laws", RuntimeValue::Array(laws)),
        ("actions", RuntimeValue::Array(actions)),
        (
            "questions",
            RuntimeValue::Array(question_names.iter().map(|name| string(name)).collect()),
        ),
        (
            "more",
            string(
                "Actions without a tool are not callable by you. For an artifact's full definition call norn_catalog with detail \"full\" and its names; for what can be asked, norn_question_catalog.",
            ),
        ),
    ])
}

/// `norn_catalog` with `detail: full`: the route's document with only the
/// artifacts the caller named. The host's built-in pages are not the
/// workspace's definitions (the summary lists none of them), so none is
/// returned, even when named.
pub(super) fn catalog_full(mut catalog: RuntimeValue, names: &[String]) -> RuntimeValue {
    if let Some(RuntimeValue::Array(artifacts)) = catalog
        .as_object_mut()
        .and_then(|root| root.get_mut("artifacts"))
    {
        artifacts.retain(|artifact| {
            let id = field(artifact, "artifactId").unwrap_or_default();
            let name = field(artifact, "name").unwrap_or_default();
            names
                .iter()
                .any(|wanted| id.contains(wanted.as_str()) || name.contains(wanted.as_str()))
        });
    }
    if let Some(root) = catalog.as_object_mut() {
        root.remove("receipt");
        root.remove("builtins");
    }
    catalog
}
