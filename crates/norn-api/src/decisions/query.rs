use serde::Deserialize;
use utoipa::IntoParams;

use crate::scope::ScopeQuery;

/// `GET /v1/decisions` query.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionsQuery {
    /// The cell whose open decisions are listed.
    #[serde(flatten)]
    pub scope: ScopeQuery,
    /// The decision state and optional flow to list.
    #[serde(flatten)]
    pub filter: DecisionsFilter,
    /// The requested page.
    #[serde(flatten)]
    pub page: DecisionsPagination,
}

impl DecisionsQuery {
    pub(crate) fn pending(scope: ScopeQuery, limit: u32) -> Self {
        Self {
            scope,
            filter: DecisionsFilter {
                state: Some("pending".to_owned()),
                flow: None,
            },
            page: DecisionsPagination {
                limit: Some(limit),
                cursor: None,
            },
        }
    }
}

impl IntoParams for DecisionsQuery {
    fn into_params(
        location: impl Fn() -> Option<utoipa::openapi::path::ParameterIn>,
    ) -> Vec<utoipa::openapi::path::Parameter> {
        let mut params = ScopeQuery::into_params(&location);
        params.extend(DecisionsFilter::into_params(&location));
        params.extend(DecisionsPagination::into_params(location));
        params
    }
}

/// Filter open decisions by state and flow.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct DecisionsFilter {
    /// `pending` (required): only open decisions are listed.
    pub state: Option<String>,
    /// Only decisions of runs of this flow (its definition id).
    pub flow: Option<String>,
}

/// Pagination for a decision list.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct DecisionsPagination {
    /// The previous page's `nextCursor`.
    pub cursor: Option<String>,
    /// Page size, 0 to 200 (default 50); 0 returns only the count.
    pub limit: Option<u32>,
}
