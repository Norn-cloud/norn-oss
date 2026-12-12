//! One request and the governed host operation it may authorize.
use super::{
    AdHocQuestions, Catalog, DefinitionKinds, DevHost, INSTRUCTIONS, Loopback, PrincipalResolver,
    Refusal, Request, Response, SqlEngine, capabilities, manifest, method_not_allowed, scope_query,
};
use crate::principal::RequestScope;
use norn_api::mcp::Session;
use norn_api::web_fetch::{self, WebFetchDomains, WebFetchPolicy};

/// A call accepted by the same caller-bound session that listed the tool.
#[derive(Clone, Debug)]
pub struct WebFetchCall {
    /// JSON-RPC request identifier.
    pub id: serde_json::Value,
    /// Absent for invalid tool arguments.
    pub url: Option<String>,
    /// Policy selected from the host configuration and active clearance.
    pub policy: WebFetchPolicy,
}

/// A single request's host configuration and deferred work.
pub struct WebFetchExchange<'a> {
    /// Configured domain lists, indexed by cell.
    pub domains: &'a WebFetchDomains,
    /// Set only when the session dispatches the offered tool.
    pub pending: Option<WebFetchCall>,
}

pub(crate) fn serve_with<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    request: &Request<'_>,
    exchange: Option<&mut WebFetchExchange<'_>>,
) -> Response {
    super::respond(
        session(host, principals, questions, kinds, request, exchange),
        request,
    )
}

fn session<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    request: &Request<'_>,
    exchange: Option<&mut WebFetchExchange<'_>>,
) -> Result<Option<String>, Refusal> {
    if request.method != "POST" {
        return Err(method_not_allowed());
    }
    let scope = scope_query(request.query)?;
    let (catalog, policy) = {
        let _request = RequestScope::new(principals);
        let actor = principals.resolve(request.authorization, request.now);
        let admitted = host
            .scope()
            .admit(Some(&scope.org_id), Some(&scope.environment_id));
        let (Some(actor), Ok(())) = (actor.as_deref(), admitted) else {
            return Err(norn_api::authz::read_denied());
        };
        let mut catalog = Catalog::build(host, questions, manifest()?, &scope, actor)?;
        let policy = exchange.as_ref().and_then(|host_tools| {
            let markings = host.live_markings(actor).ok()?;
            host_tools.domains.offered(&host.scope().key(), &markings)
        });
        if policy.is_some() {
            catalog.tools.push(web_fetch::tool());
        }
        (catalog, policy)
    };
    let mut session = Session::new(catalog.tools, &catalog.binding)?
        .stateless()
        .with_capabilities(capabilities())
        .with_instructions(INSTRUCTIONS);
    let mut backend = Loopback {
        policy,
        web_fetch: None,
        host,
        principals,
        questions,
        kinds,
        request,
        scope,
        manifest: manifest()?,
        actions: catalog.actions,
        remedies: catalog.remedies,
        question_names: catalog.question_names,
        version: catalog.version,
    };
    let response = norn_api::mcp::post_message(&mut session, request.body, &mut backend)?;
    if let Some(exchange) = exchange {
        exchange.pending = backend.web_fetch;
    }
    Ok(response)
}
