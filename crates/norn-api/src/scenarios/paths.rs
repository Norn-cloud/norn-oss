use crate::action_catalog::{ActionCatalogQuery, NornActionCatalog};
use crate::actions::{ActionQuery, ActionReceipt, ActionRequest};
use crate::approvals::PendingAction;
use crate::object_query::ObjectQueryParams;
use crate::objects::{NornObjectQueryPage, NornQueriedRecord};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// Read surfaces a scenario can forward below `objects/`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectRead {
    Query,
    Get,
    Profile,
    Facets,
    Quarantined,
    Links,
    Findings,
    History,
    Lineage,
}

impl ObjectRead {
    /// Classify the raw path without decoding identifiers or accepting other object operations.
    #[must_use]
    pub fn parse(path: &str) -> Option<Self> {
        let mut segments = path.strip_prefix("objects/")?.split('/');
        let kind = segments.next()?;
        if kind.is_empty() || segments.clone().any(str::is_empty) {
            return None;
        }
        match (kind.split_once(':'), segments.next(), segments.next()) {
            (Some((kind, verb)), None, None) if !kind.is_empty() => match verb {
                "profile" => Some(Self::Profile),
                "facets" => Some(Self::Facets),
                "quarantined" => Some(Self::Quarantined),
                _ => None,
            },
            (None, None, None) => Some(Self::Query),
            (None, Some(_), None) => Some(Self::Get),
            (None, Some(_), Some(leaf)) if segments.next().is_none() => match leaf {
                "links" => Some(Self::Links),
                "findings" => Some(Self::Findings),
                "history" => Some(Self::History),
                "lineage" => Some(Self::Lineage),
                _ => None,
            },
            _ => None,
        }
    }
}

#[utoipa::path(post, path = "/v1/scenarios/{scenarioId}/actions/{actionId}", tag = "crate::scenarios", params(ActionQuery, ("scenarioId" = String, Path, description = "The scenario id."), ("actionId" = String, Path, description = "The admitted action identity.")), request_body = ActionRequest, responses((status = 200, description = "The call committed in the scenario, or replayed. Live is untouched.", body = ActionReceipt), (status = 202, description = "An approval gates the action: the call waits on a decision inside the scenario.", body = PendingAction), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied as on live, or (`scenario.owner_only`) the caller does not own the scenario.", body = Refusal), (status = 404, description = "The request was refused (`scenario.not_found`).", body = Refusal), (status = 409, description = "The request was refused: a stale pin or a conflicting retry.", body = Refusal), (status = 422, description = "The request was refused: a law or precondition does not hold, exactly as live refuses it.", body = Refusal), (status = 429, description = "The request was refused: a declared limit or (`scenario.call_limit`) the scenario's call bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " Call a governed action inside a scenario through the live action path: the same authorization, laws, admission and refusals."]
pub fn scenario_action() {}

#[utoipa::path(get, path = "/v1/scenarios/{scenarioId}/actions", tag = "crate::scenarios", params(ActionCatalogQuery, ("scenarioId" = String, Path, description = "The scenario id.")), responses((status = 200, description = "The actions the caller may call now inside the scenario.", body = NornActionCatalog), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused (`scenario.not_found`).", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " The action catalog inside a scenario."]
pub fn scenario_action_catalog() {}

#[utoipa::path(get, path = "/v1/scenarios/{scenarioId}/objects/{type}", tag = "crate::scenarios", params(ScopeQuery, ObjectQueryParams, ("scenarioId" = String, Path, description = "The scenario id."), ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded.")), responses((status = 200, description = "One page of the concept's objects inside the scenario, under the caller's live read rules.", body = NornObjectQueryPage), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: the scenario or the type is absent.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable).", body = Refusal), (status = 413, description = "The request was refused (`object.scan_bound_exceeded`).", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " Query a concept's objects inside a scenario."]
pub fn scenario_objects() {}

#[utoipa::path(get, path = "/v1/scenarios/{scenarioId}/objects/{type}/{id}", tag = "crate::scenarios", params(ScopeQuery, ("scenarioId" = String, Path, description = "The scenario id."), ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded."), ("id" = String, Path, description = "The object identity; percent-escapes are decoded.")), responses((status = 200, description = "The object inside the scenario, as a grid shows it under the caller's live read rules.", body = NornQueriedRecord), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: the scenario or the object is absent, or the object is not readable; these are not told apart.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable).", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " One object inside a scenario."]
pub fn scenario_object() {}

#[utoipa::path(get, path = "/v1/scenarios/{scenarioId}/questions/{question}/answer", tag = "crate::scenarios", params(ScopeQuery, ("scenarioId" = String, Path, description = "The scenario id."), ("question" = String, Path)), responses((status = 200, description = "The simulated answer inside the scenario.", body = std::collections::BTreeMap<String, serde_json::Value>), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: the scenario or the question is absent.", body = Refusal), (status = 413, description = "The request was refused: over a resource bound.", body = Refusal), (status = 422, description = "The request was refused by a typed compute refusal.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " A named question's answer inside a scenario."]
pub fn scenario_answer() {}
