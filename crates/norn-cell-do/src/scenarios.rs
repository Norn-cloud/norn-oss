use http::StatusCode;
use norn_api::actions::ActionCallOutcome;
use norn_api::definition_routes::DefinitionKinds;
use norn_api::host::DevHost;
use norn_api::question_routes::{
    AdHocQuestions, EvaluateRequest, QuestionRuntime, evaluate_fork_question,
};
use norn_api::refusal::Refusal;
use norn_api::scenarios::paths::ObjectRead;
use norn_api::scenarios::{
    Forwarded, diff_scenario, discard_scenario, fork_scenario, get_scenario, list_scenarios,
    propose_scenario, scenario,
};
use norn_api::scope::ScopeQuery;
use norn_cell::engine::SqlEngine;

use crate::policy::CellObjectAccess;
use crate::principal::{PrincipalResolver, RequestScope};
use crate::server::{self, MAX_QUERY_BYTES, Request, Response, Route, document_json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Own<'p> {
    Fork,
    List,
    One(&'p str),
    Diff(&'p str),
    Propose(&'p str),
    Discard(&'p str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target<'p> {
    Own(Own<'p>),
    Inner {
        id: &'p str,
        rest: &'p str,
        action: Option<&'p str>,
    },
}

fn named(id: &str) -> bool {
    !id.is_empty() && !id.contains(':')
}

fn segment(value: &str) -> bool {
    !value.is_empty() && !value.contains('/')
}

fn lifecycle(path: &str) -> Option<(Route, Own<'_>)> {
    match path {
        "/v1/scenarios" => return Some((Route::Scenarios, Own::List)),
        "/v1/scenarios:fork" => return Some((Route::ScenarioFork, Own::Fork)),
        _ => {}
    }
    let tail = path
        .strip_prefix("/v1/scenarios/")
        .filter(|tail| segment(tail))?;
    let Some((id, verb)) = tail.split_once(':') else {
        return Some((Route::Scenario, Own::One(tail)));
    };
    if !named(id) {
        return None;
    }
    match verb {
        "diff" => Some((Route::ScenarioDiff, Own::Diff(id))),
        "propose" => Some((Route::ScenarioPropose, Own::Propose(id))),
        "discard" => Some((Route::ScenarioDiscard, Own::Discard(id))),
        _ => None,
    }
}

fn target(path: &str) -> Option<(Route, Target<'_>)> {
    if let Some((route, own)) = lifecycle(path) {
        return Some((route, Target::Own(own)));
    }
    let rest = path.strip_prefix("/v1/scenarios/")?;
    let (id, tail) = rest.split_once('/')?;
    if !named(id) {
        return None;
    }
    let inner = |route, action| {
        Some((
            route,
            Target::Inner {
                id,
                rest: tail,
                action,
            },
        ))
    };
    match tail {
        "actions" => return inner(Route::ScenarioActionCatalog, None),
        "questions:evaluate" => return inner(Route::QuestionsEvaluate, None),
        "questions:compose" => return inner(Route::QuestionsCompose, None),
        "optimize" => return inner(Route::Optimize, None),
        "entities:resolve" => return inner(Route::EntitiesResolve, None),
        "mining:discover" => return inner(Route::MiningDiscover, None),
        _ => {}
    }
    if let Some(compiler) = tail.strip_prefix("intelligence/")
        && segment(compiler)
    {
        return inner(Route::Intelligence, None);
    }
    if let Some(op) = tail.strip_prefix("science/")
        && segment(op)
    {
        return inner(Route::Science, None);
    }
    if let Some(action) = tail.strip_prefix("actions/") {
        return segment(action)
            .then(|| inner(Route::ScenarioAction, Some(action)))
            .flatten();
    }
    if let Some(object) = ObjectRead::parse(tail) {
        let route = match object {
            ObjectRead::Query => Route::ScenarioObjects,
            ObjectRead::Get => Route::ScenarioObject,
            ObjectRead::Profile => Route::ObjectProfile,
            ObjectRead::Facets => Route::ObjectFacets,
            ObjectRead::Quarantined => Route::ObjectsQuarantined,
            ObjectRead::Links => Route::ObjectLinks,
            ObjectRead::Findings => Route::ObjectFindings,
            ObjectRead::History => Route::ObjectHistory,
            ObjectRead::Lineage => Route::ObjectLineage,
        };
        return inner(route, None);
    }
    tail.strip_prefix("questions/")
        .and_then(|rest| rest.strip_suffix("/answer"))
        .filter(|question| segment(question))
        .and_then(|_| inner(Route::ScenarioAnswer, None))
}

pub(crate) fn route_of(path: &str) -> Option<Route> {
    target(path).map(|(route, _)| route)
}

fn method_not_allowed(route: Route) -> Refusal {
    Refusal::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "route.method_not_allowed",
        "the route does not accept this method",
        format!("this route takes {}", route.signature().0),
    )
}

pub(crate) fn outside(route: Route, method: &str) -> Result<String, Refusal> {
    if method != route.signature().0 {
        return Err(method_not_allowed(route));
    }
    Err(norn_api::authz::read_denied())
}

fn scope_of(query: &str) -> Result<ScopeQuery, Refusal> {
    let fields = server::parse(query, &["orgId", "environmentId"])?;
    Ok(ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    })
}

fn inner_scope(query: &str) -> ScopeQuery {
    let mut scope = ScopeQuery::default();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "orgId" if scope.org_id.is_none() => scope.org_id = Some(value.into_owned()),
            "environmentId" if scope.environment_id.is_none() => {
                scope.environment_id = Some(value.into_owned());
            }
            _ => {}
        }
    }
    scope
}

fn diff_query(query: &str) -> Result<(ScopeQuery, Option<String>, Vec<String>), Refusal> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(Refusal::invalid("the query string exceeds the host bound"));
    }
    let (mut scope, mut against, mut questions) = (ScopeQuery::default(), None, Vec::new());
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let slot = match key.as_ref() {
            "orgId" => &mut scope.org_id,
            "environmentId" => &mut scope.environment_id,
            "against" => &mut against,
            "question" => {
                questions.push(value.into_owned());
                continue;
            }
            other => return Err(Refusal::invalid(format!("unknown query parameter {other}"))),
        };
        if slot.replace(value.into_owned()).is_some() {
            return Err(Refusal::invalid(format!("repeated query parameter {key}")));
        }
    }
    Ok((scope, against, questions))
}

#[derive(serde::Deserialize)]
struct CallReceipt {
    outcome: ActionCallOutcome,
}

fn committed(body: &str) -> bool {
    serde_json::from_str::<CallReceipt>(body).is_ok_and(|receipt| {
        matches!(
            receipt.outcome,
            ActionCallOutcome::Committed | ActionCallOutcome::Accepted
        )
    })
}

fn evaluate<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    if request.method != "POST" {
        return Err(method_not_allowed(Route::QuestionsEvaluate));
    }
    let _request = RequestScope::new(principals);
    let runtime = questions
        .filter(|runtime| runtime.publishes_questions())
        .ok_or_else(norn_api::authz::read_denied)?;
    let actor = principals
        .resolve(request.authorization, request.now)
        .ok_or_else(norn_api::authz::read_denied)?;
    let scope = scope_of(request.query)?;
    let asked: EvaluateRequest = serde_json::from_str(request.body).map_err(|error| {
        Refusal::invalid(format!(
            "the request body is not a valid submission: {error}"
        ))
    })?;
    norn_api::privacy::serialize_disclosed(&evaluate_fork_question(
        host,
        &scope,
        Some(&actor),
        &asked,
        runtime,
    )?)
}

fn own<E: SqlEngine>(
    host: &DevHost<E>,
    questions: Option<&dyn AdHocQuestions<E>>,
    actor: Option<&str>,
    target: Own<'_>,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    let now_ms = request.now.saturating_mul(1000);
    if let Own::Diff(id) = target {
        let (scope, against, asked) = diff_query(request.query)?;
        return document_json(&diff_scenario(
            host,
            &scope,
            actor,
            (id, against.as_deref(), &asked),
            questions,
            (&CellObjectAccess, request.authorization),
        )?);
    }
    let scope = scope_of(request.query)?;
    let runtime = questions.map(|runtime| -> &dyn QuestionRuntime<E> { runtime });
    match target {
        Own::Fork => document_json(&fork_scenario(
            host,
            (&scope, actor),
            runtime,
            request.body,
            now_ms,
        )?),
        Own::List => document_json(&list_scenarios(host, &scope, actor, runtime)?),
        Own::One(id) | Own::Diff(id) => {
            document_json(&get_scenario(host, (&scope, actor), runtime, id)?)
        }
        Own::Discard(id) => document_json(&discard_scenario(host, (&scope, actor), runtime, id)?),
        Own::Propose(id) => {
            let runtime = questions.ok_or_else(norn_api::actions::action_denied)?;
            document_json(&propose_scenario(host, &scope, actor, id, runtime, now_ms)?)
        }
    }
}

pub(crate) fn serve<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    request: &Request<'_>,
) -> Option<Response> {
    if request.path == "/v1/questions:evaluate" && host.is_scenario() {
        let answer = evaluate(host, principals, questions, request);
        return Some(server::respond_at(answer, request.now));
    }
    let (route, target) = target(request.path)?;
    let refused = |refusal| Some(server::respond_at(Err(refusal), request.now));
    if request.method != route.signature().0 {
        return refused(method_not_allowed(route));
    }
    let (id, rest, action) = match target {
        Target::Own(own_target) => {
            let _request = RequestScope::new(principals);
            let actor = principals.resolve(request.authorization, request.now);
            let answer = own(host, questions, actor.as_deref(), own_target, request);
            return Some(server::respond_at(answer, request.now));
        }
        Target::Inner { id, rest, action } => (id, rest, action),
    };
    let (found, actor) = {
        let _request = RequestScope::new(principals);
        let actor = principals.resolve(request.authorization, request.now);
        match scenario(host, &inner_scope(request.query), actor.as_deref(), id) {
            Ok(found) => (found, actor.unwrap_or_default()),
            Err(refusal) => return refused(refusal),
        }
    };
    let slot = match action.map(|_action| found.admit_call(&actor)).transpose() {
        Ok(slot) => slot,
        Err(refusal) => return refused(refusal),
    };
    let path = format!("/v1/{rest}");
    let response = match (found.host(), found.remote(), host.remote_worlds()) {
        (Some(local), _handle, _remote) => {
            let inner = Request {
                path: &path,
                ..*request
            };
            let world = match questions.map(|runtime| runtime.in_world(local)).transpose() {
                Ok(world) => world.flatten(),
                Err(refusal) => return refused(refusal),
            };
            let questions = world.as_deref().or(questions);
            server::handle_all(local, principals, questions, kinds, &inner)
        }
        (None, Some(handle), Some(remote)) => {
            let forwarded = Forwarded {
                method: request.method,
                path: &path,
                query: request.query,
                authorization: request.authorization,
                body: request.body,
            };
            match remote.forward(handle, &forwarded) {
                Ok((status, body)) => Response { status, body },
                Err(refusal) => return refused(refusal),
            }
        }
        (None, _handle, _remote) => {
            return refused(Refusal::host("the scenario's world is unreachable"));
        }
    };
    let (Some(action), Some(slot)) = (action, slot) else {
        return Some(response);
    };
    if response.status == 202 {
        slot.keep();
    } else if response.status == 200 && committed(&response.body) {
        let decoded = percent_encoding::percent_decode_str(action).decode_utf8_lossy();
        if let Err(refusal) = found.record_committed(&decoded, request.body, &response.body) {
            return refused(refusal);
        }
        slot.keep();
    }
    Some(response)
}
