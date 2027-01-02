use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result};
use norn_api::key_service::{KeyService, KeyTrouble};
use norn_api::personal::{Ask, Asks, Fetched, Shown, filled, named_in};
use norn_api::personal_erase::Ending;
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::{CellRuntime, HttpResponse};
use norn_cell::subject_keys::{
    PersonalService, SubjectKeyEvent, SubjectKeyMove, SubjectKeyRow, SubjectKeyState,
};
use norn_cell::{DataKey, KeyName};
use rivetkit::Ctx;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use crate::actor::{CellActor, now_ms, runtime_on_slot};
use crate::home::{MainExecution, Standing};
use crate::thread::Slot;

const AT_ONCE: usize = 16;
const MOST_PEOPLE: usize = 100;
const OPENING: Duration = Duration::from_secs(60);
const ERASING: Duration = Duration::from_secs(60);
const LATER_MS: u64 = 900_000;
const KEY_MISSING: &str = "a key in use is missing from the key service";

static KEYS: OnceLock<Arc<KeyService>> = OnceLock::new();

#[doc = "`pub fn install_key_service(service: KeyService)`"]
pub fn install_key_service(service: KeyService) {
    let _first = KEYS.set(Arc::new(service));
}

pub(crate) fn key_service() -> Option<&'static Arc<KeyService>> {
    KEYS.get()
}

pub(crate) struct Turned {
    pub(crate) response: HttpResponse,
    pub(crate) asks: Asks,
    pub(crate) shown: Vec<Shown>,
    pub(crate) checked: bool,
}

impl Turned {
    pub(crate) fn plain(response: HttpResponse) -> Self {
        Self {
            response,
            asks: Asks::default(),
            shown: Vec::new(),
            checked: false,
        }
    }

    pub(crate) const fn needs_keys(&self) -> bool {
        self.asks.setup || !self.asks.keys.is_empty()
    }
}

pub(crate) fn dispatched(
    runtime: &CellRuntime<crate::engine::RivetEngine>,
    request: &norn_api::HttpRequest,
    actor: Option<&norn_api::LocalActor>,
    (checked_at, fetched): (u64, Vec<Fetched>),
) -> Turned {
    if key_service().is_none() || request.path == "/v1/mcp" {
        return Turned::plain(runtime.dispatch(request, actor));
    }
    let checked = runtime.erasures_checked(checked_at, now_ms());
    runtime
        .in_personal_turn(checked, fetched, |runtime| runtime.dispatch(request, actor))
        .map_or_else(
            |refusal| Turned::plain(HttpResponse::refusal(&refusal)),
            |(response, asks, shown)| Turned {
                response,
                asks,
                shown,
                checked,
            },
        )
}

pub(crate) fn earliest(next: Option<u64>, other: Option<u64>) -> Option<u64> {
    match (next, other) {
        (Some(next), Some(other)) => Some(next.min(other)),
        (next, other) => next.or(other),
    }
}

pub(crate) fn next_erasure_on(
    runtime: &CellRuntime<crate::engine::RivetEngine>,
    checked_at: u64,
    now: u64,
) -> Option<u64> {
    key_service()?;
    runtime
        .next_erasure(checked_at, now)
        .unwrap_or_else(|_refusal| Some(now.saturating_add(LATER_MS)))
}

fn tell(line: &str) {
    if let Some(line) = crate::ignored_rule::at_open(true, line) {
        tracing::warn!("{line}");
    }
}

fn unanswered(trouble: &KeyTrouble) -> HttpResponse {
    if *trouble == KeyTrouble::Missing {
        tell(KEY_MISSING);
        return HttpResponse::refusal(&Refusal::new(
            http::StatusCode::INTERNAL_SERVER_ERROR,
            "personal.key_missing",
            "the key for a person's text is missing from the key service",
            "this is not an erasure; the operator restores the key service or the cell to a matching time",
        ));
    }
    tell(&format!("the key service did not help: {trouble}"));
    let mut refusal = Refusal::new(
        http::StatusCode::SERVICE_UNAVAILABLE,
        "personal.keys_unavailable",
        "the key service does not answer",
        "send the same request again",
    );
    refusal.retryable = true;
    HttpResponse::refusal(&refusal)
}

async fn ask<T: Send + 'static>(
    keys: &Arc<KeyService>,
    call: impl FnOnce(&KeyService) -> Result<T, KeyTrouble> + Send + 'static,
) -> Result<T, KeyTrouble> {
    let keys = Arc::clone(keys);
    tokio::task::spawn_blocking(move || call(&keys))
        .await
        .map_err(|error| KeyTrouble::Unreachable(format!("the key service call ended: {error}")))?
}

async fn fetch(keys: &Arc<KeyService>, asked: Ask) -> Result<Fetched, KeyTrouble> {
    let Ask {
        name,
        wrapped,
        opened,
    } = asked;
    ask(keys, move |keys| {
        let (key, wrapped) = match wrapped {
            Some(wrapped) => (keys.open(&name, &wrapped)?, wrapped),
            None => keys.create(&name)?,
        };
        Ok(Fetched {
            name,
            wrapped,
            key,
            opened,
        })
    })
    .await
}

async fn opened(
    keys: &Arc<KeyService>,
    wanted: BTreeMap<String, (KeyName, String)>,
) -> Result<BTreeMap<String, Option<DataKey>>, KeyTrouble> {
    let room = Arc::new(Semaphore::new(AT_ONCE));
    let mut calls = JoinSet::new();
    for (at, (name, wrapped)) in wanted {
        let (keys, room) = (Arc::clone(keys), Arc::clone(&room));
        calls.spawn(async move {
            let _place = room.acquire().await;
            match ask(&keys, move |keys| keys.open(&name, &wrapped)).await {
                Ok(key) => Ok((at, Some(key))),
                Err(KeyTrouble::Missing) => {
                    tell(KEY_MISSING);
                    Ok((at, None))
                }
                Err(trouble) => Err(trouble),
            }
        });
    }
    let mut found = BTreeMap::new();
    while let Some(done) = calls.join_next().await {
        let (at, key) =
            done.map_err(|error| KeyTrouble::Unreachable(format!("a key call ended: {error}")))??;
        found.insert(at, key);
    }
    Ok(found)
}

pub(crate) async fn with_text(_main: &MainExecution, turned: Turned) -> HttpResponse {
    let Turned {
        mut response,
        shown,
        checked,
        ..
    } = turned;
    let shown = named_in(&response.body, shown);
    let Some(keys) = key_service().filter(|_keys| !shown.is_empty()) else {
        return response;
    };
    let wanted: BTreeMap<_, _> = shown
        .iter()
        .filter_map(Shown::opens_with)
        .map(|(name, wrapped)| (name.as_str().to_owned(), (name, wrapped.to_owned())))
        .collect();
    if wanted.len() > MOST_PEOPLE {
        return HttpResponse::refusal(&Refusal::invalid(format!(
            "an answer shows the personal text of at most {MOST_PEOPLE} records; ask for a smaller page"
        )));
    }
    let found = match tokio::time::timeout(OPENING, opened(keys, wanted)).await {
        Ok(Ok(found)) => found,
        Ok(Err(trouble)) => return unanswered(&trouble),
        Err(_late) => {
            return unanswered(&KeyTrouble::Unreachable(
                "the keys did not all arrive in time".to_owned(),
            ));
        }
    };
    let now = now_ms();
    let mut texts = BTreeMap::new();
    for one in &shown {
        let key = one
            .opens_with()
            .and_then(|(name, _wrapped)| found.get(name.as_str()));
        let text = match key {
            None => Zeroizing::new(one.without_text(checked, now)),
            Some(None) => Zeroizing::new(Shown::key_missing()),
            Some(Some(key)) => {
                let Some(text) = one.text(key) else {
                    return HttpResponse::refusal(&Refusal::host(
                        "a person's text does not open with its own key",
                    ));
                };
                text
            }
        };
        texts.insert(one.token.clone(), text);
    }
    response.body = std::mem::take(&mut *filled(&response.body, &texts));
    response
        .headers
        .retain(|(name, _value)| !name.eq_ignore_ascii_case("cache-control"));
    response
        .headers
        .push(("cache-control".to_owned(), "no-store".to_owned()));
    response
}

struct Checked<'a> {
    keys: &'a Arc<KeyService>,
    scope: &'a CellScope,
    canary: KeyName,
    wrapped: String,
    doubted: bool,
}

pub(crate) struct Sweep {
    started: u64,
    doubt: u64,
    again: bool,
    after: Option<KeyName>,
    settled: bool,
}

impl CellActor {
    pub(crate) async fn fetch_keys(
        &self,
        ctx: &Ctx<Self>,
        _main: &MainExecution,
        scope: &CellScope,
        asks: Asks,
    ) -> Result<Vec<Fetched>, HttpResponse> {
        let keys = key_service()
            .ok_or_else(|| HttpResponse::refusal(&Refusal::host("no key service is set up")))?;
        if asks.setup {
            self.set_up_keys(ctx, scope, keys).await?;
        }
        let mut fetched = Vec::with_capacity(asks.keys.len());
        for asked in asks.keys {
            fetched.push(
                fetch(keys, asked)
                    .await
                    .map_err(|trouble| unanswered(&trouble))?,
            );
        }
        Ok(fetched)
    }

    async fn set_up_keys(
        &self,
        ctx: &Ctx<Self>,
        scope: &CellScope,
        keys: &Arc<KeyService>,
    ) -> Result<(), HttpResponse> {
        let origin = ctx.actor_id().to_owned();
        let canary = PersonalService::canary_name(&origin)
            .map_err(|error| HttpResponse::refusal(&Refusal::host(error)))?;
        let (_key, wrapped) = ask(keys, move |keys| keys.create(&canary))
            .await
            .map_err(|trouble| unanswered(&trouble))?;
        let service = PersonalService::new(origin, wrapped);
        self.on_runtime(scope, move |runtime| {
            runtime.keep_personal_service(&service)
        })
        .await
        .map_err(|error| {
            tell(&format!("the key service could not be set up: {error:#}"));
            crate::actor::unavailable_response("the key service could not be set up")
        })
    }

    async fn on_runtime<T: Send + 'static>(
        &self,
        scope: &CellScope,
        act: impl FnOnce(&CellRuntime<crate::engine::RivetEngine>) -> Result<T, Refusal>
        + Send
        + 'static,
    ) -> Result<T> {
        let scope = scope.clone();
        self.cell
            .call_announced(move |slot: &mut Slot| {
                runtime_on_slot(slot, scope, now_ms())
                    .and_then(act)
                    .map_err(|refusal| refusal.code)
            })
            .await?
            .map_err(anyhow::Error::msg)
    }

    pub(crate) async fn finish_erasures(&self, scope: &CellScope, now: u64) -> Option<u64> {
        let keys = key_service()?;
        let standing = self.standing().await;
        let Standing::Main(main) = standing.as_ref() else {
            return None;
        };
        let mut sweep = self.erasing.lock().await;
        let sweeping = self.check_erasures(main, keys, (scope, now), &mut sweep);
        let checked = match tokio::time::timeout(ERASING, sweeping).await {
            Ok(Ok(checked)) => checked,
            Ok(Err(error)) => {
                tell(&format!("erasures could not be checked: {error:#}"));
                None
            }
            Err(_goes_on) => return Some(now_ms()),
        };
        *sweep = None;
        drop(sweep);
        let scope = scope.clone();
        self.cell
            .call_announced(move |slot: &mut Slot| {
                if let Some(checked) = checked {
                    slot.keys_checked = checked;
                }
                let checked_at = slot.keys_checked;
                let runtime = runtime_on_slot(slot, scope, now).ok()?;
                let next = next_erasure_on(runtime, checked_at, now)?;
                Some(if checked.is_some() {
                    next
                } else {
                    next.max(now.saturating_add(LATER_MS))
                })
            })
            .await
            .unwrap_or_else(|_gone| Some(now.saturating_add(LATER_MS)))
    }

    async fn check_erasures(
        &self,
        main: &MainExecution,
        keys: &Arc<KeyService>,
        (scope, now): (&CellScope, u64),
        held: &mut Option<Sweep>,
    ) -> Result<Option<u64>> {
        loop {
            let (again, from) = held
                .as_ref()
                .map_or((false, None), |sweep| (sweep.again, sweep.after.clone()));
            let ending = self
                .on_runtime(scope, move |runtime| {
                    runtime.ending_personal_text(again, from.as_ref())
                })
                .await?;
            let Some(Ending {
                service,
                doubt,
                rows,
            }) = ending
            else {
                return Ok(Some(now));
            };
            let sweep = held.get_or_insert(Sweep {
                started: now,
                doubt,
                again: false,
                after: None,
                settled: true,
            });
            if rows.is_empty() {
                if !sweep.again {
                    sweep.again = true;
                    sweep.after = None;
                    continue;
                }
                let doubt = sweep.doubt;
                if sweep.settled && doubt > 0 {
                    self.on_runtime(scope, move |runtime| runtime.settle_erase_dates(doubt))
                        .await?;
                }
                return Ok(sweep.settled.then_some(sweep.started));
            }
            let checked = Checked {
                keys,
                scope,
                canary: PersonalService::canary_name(&service.origin)?,
                wrapped: service.canary,
                doubted: sweep.doubt > 0,
            };
            for (name, row) in rows {
                sweep.after = Some(name.clone());
                let settled = std::mem::replace(&mut sweep.settled, false);
                match self
                    .end_one(main, &checked, (&name, row), now_ms().max(now))
                    .await
                {
                    Ok(()) => sweep.settled = settled,
                    Err(error) => tell(&format!("an erasure is not finished: {error:#}")),
                }
            }
        }
    }

    async fn end_one(
        &self,
        _main: &MainExecution,
        checked: &Checked<'_>,
        (name, row): (&KeyName, SubjectKeyRow),
        now: u64,
    ) -> Result<()> {
        let SubjectKeyRow {
            object_type,
            record,
            state,
            stuck,
            ..
        } = row;
        let moves = |by: SubjectKeyMove, held: SubjectKeyState| {
            let event = SubjectKeyEvent::new(name, (&object_type, &record), by.clone());
            async move {
                self.on_runtime(checked.scope, move |runtime| {
                    runtime.move_subject_key(&event, held, now_ms())
                })
                .await?;
                held.after(&by).context("the key's state moved elsewhere")
            }
        };
        let held = match state {
            SubjectKeyState::Absent | SubjectKeyState::Active => return Ok(()),
            SubjectKeyState::Suspended { until } if until > now => return Ok(()),
            SubjectKeyState::Suspended { .. } => {
                moves(SubjectKeyMove::Begin { now }, state).await?
            }
            SubjectKeyState::Destroying { .. } if stuck.is_some() => return Ok(()),
            SubjectKeyState::Destroying { .. } => state,
            SubjectKeyState::Destroyed { .. } => {
                let gone = {
                    let (name, canary, wrapped) = (
                        name.clone(),
                        checked.canary.clone(),
                        checked.wrapped.clone(),
                    );
                    ask(checked.keys, move |keys| {
                        keys.is_gone(&name, (&canary, &wrapped))
                    })
                    .await
                    .map_err(|trouble| told(&trouble))?
                };
                if gone && !checked.doubted {
                    return Ok(());
                }
                moves(SubjectKeyMove::Back, state).await?
            }
        };
        let destroyed = {
            let (name, canary, wrapped) = (
                name.clone(),
                checked.canary.clone(),
                checked.wrapped.clone(),
            );
            ask(checked.keys, move |keys| {
                keys.destroy(&name, (&canary, &wrapped))
            })
            .await
        };
        match destroyed {
            Ok(()) => {
                let by = SubjectKeyMove::Deleted {
                    at: now_ms(),
                    backups_kept: checked.keys.backups_kept_ms(),
                };
                moves(by, held).await.map(drop)
            }
            Err(KeyTrouble::Stuck(why)) => {
                moves(SubjectKeyMove::Stuck { why: why.clone() }, held).await?;
                anyhow::bail!("{why}")
            }
            Err(trouble) => Err(told(&trouble)),
        }
    }
}

fn told(trouble: &KeyTrouble) -> anyhow::Error {
    anyhow::anyhow!("{trouble}")
}
