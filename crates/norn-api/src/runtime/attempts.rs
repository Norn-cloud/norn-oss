use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use norn_cell::attempt_log::AttemptLog;
use norn_cell::engine::SqlEngine;

use super::activity::only;
use super::{CellRuntime, HttpRequest, HttpResponse};
use crate::attempts::{Asked, Kept, RefusedParams, get_refused_attempts, refused};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

const KNOWN: [&str; 7] = [
    "orgId",
    "environmentId",
    "actor",
    "from",
    "to",
    "limit",
    "cursor",
];

pub(super) struct Attempts<E: SqlEngine> {
    log: Option<Mutex<AttemptLog<E>>>,
    keep_days: u32,
    lost: AtomicU64,
}

impl<E: SqlEngine> CellRuntime<E> {
    #[must_use]
    pub fn keep_refused_attempts(mut self, engine: Option<E>, keep_days: u32, now_ms: u64) -> Self {
        self.attempts = Some(Attempts {
            log: engine
                .and_then(|engine| AttemptLog::open(engine, keep_days, now_ms).ok())
                .map(Mutex::new),
            keep_days,
            lost: AtomicU64::new(0),
        });
        self
    }

    #[must_use]
    pub fn refused_attempts_readable(&self) -> bool {
        self.attempts
            .as_ref()
            .is_none_or(|attempts| attempts.log.is_some())
    }

    #[must_use]
    pub fn refused_attempts_intact(&self) -> bool {
        self.attempts.as_ref().is_none_or(|attempts| {
            attempts
                .log
                .as_ref()
                .is_some_and(|log| log.lock().is_ok_and(|log| log.intact()))
        })
    }

    pub(super) fn note_refused(
        &self,
        req: &HttpRequest,
        actor: Option<&LocalActor>,
        answer: &HttpResponse,
    ) {
        let (Some(attempts), Some(actor)) = (&self.attempts, actor) else {
            return;
        };
        if !(400..500).contains(&answer.status) {
            return;
        }
        let asked = Asked {
            method: &req.method,
            path: &req.path,
            body: &req.body,
        };
        let Some(attempt) = refused(&self.host, &actor.user_id, &asked, &answer.body) else {
            return;
        };
        let kept = attempts.log.as_ref().is_some_and(|log| {
            log.lock()
                .is_ok_and(|log| log.record(attempt, self.clock_ms()).is_ok())
        });
        if !kept {
            attempts.lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn dispatch_refused_attempts(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        if !only(req, params, &KNOWN) {
            return HttpResponse::refusal(&Refusal::invalid(
                "refused attempts accept each documented parameter once",
            ));
        }
        match self.refused_attempts(scope, params, actor) {
            Ok(page) => HttpResponse::disclosed(&page),
            Err(refusal) => HttpResponse::refusal(&refusal),
        }
    }

    fn refused_attempts(
        &self,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> Result<crate::attempts::RefusedPage, Refusal> {
        let number = |name: &str| {
            params
                .get(name)
                .map(|text| text.parse::<u64>())
                .transpose()
                .map_err(|error| Refusal::invalid(format!("{name}: {error}")))
        };
        let limit = number("limit")?
            .map(usize::try_from)
            .transpose()
            .map_err(|error| Refusal::invalid(format!("limit: {error}")))?;
        let asked = RefusedParams {
            actor: params.get("actor").cloned(),
            from: number("from")?,
            to: number("to")?,
            limit,
            cursor: params.get("cursor").cloned(),
        };
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let kept = self.attempts.as_ref().map(|attempts| Kept {
            log: attempts.log.as_ref(),
            keep_days: attempts.keep_days,
            lost: attempts.lost.load(Ordering::Relaxed),
        });
        with_actor(actor, || {
            get_refused_attempts(
                &self.host,
                kept,
                scope,
                actor.map(|caller| caller.user_id.as_str()),
                (&asked, self.clock_ms()),
                &PolicyObjectAccess,
            )
        })
    }
}
