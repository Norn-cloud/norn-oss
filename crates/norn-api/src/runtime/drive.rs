use std::fs::File;
use std::io::Read as _;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use http::StatusCode;
use norn_cell::{HostStore, JournalMode, StoreOptions};
use norn_ir::canonical::domain_hash_hex;
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};
use zeroize::Zeroizing;

use super::{HttpRequest, HttpResponse, decode_base_artifacts, prepare_base};
use crate::change_lock::ChangeLock;
use crate::http_server::{
    WireHost, read_scoped_token_file, validate_headers, wall_clock_ms, wire_router,
};
use crate::local_cell::{LocalCell, NativeEngine};
use crate::principal::enterprise::{Client, Directory, Session, strict_json};
use crate::refusal::{Refusal, codes::CELL_BUSY};
use crate::scope::{CellScope, ScopeQuery};
use operation::{Action, Intent};

mod delivery;
pub(crate) use delivery::ClaimedRename;
mod operation;
mod source;

const PRIVATE_RESPONSE: &str = "private, no-store";
const ROLES: &[&str] = &["drive_requester", "drive_reviewer", "drive_cleared"];
const PROCESS: &str =
    include_str!("../../../../registry/packs/rea/artifacts/core.Process.interface.json");

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    directory: Directory,
    target: source::Target,
}

pub struct DriveHost {
    cell: LocalCell,
    config: Config,
    client: Client,
    serial: Mutex<()>,
    shutdown: Arc<tokio::sync::Notify>,
    _writer: File,
    clock: fn() -> Option<u64>,
    idle_timers: bool,
}

fn denied() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "drive.denied",
        "access denied",
        "current identity, source permission and local authorization are required",
    )
}

fn moved() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "drive.changed",
        "the reviewed item changed",
        "the requested name, version and review must match the pinned operation",
    )
}

fn unknown() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "drive.reconciliation_required",
        "delivery is unresolved",
        "reconcile the command against authoritative provider evidence before any further write",
    )
}

fn open_cell(
    db: &Path,
    config: &Config,
    app: &[Box<RawValue>],
    now: u64,
) -> Result<LocalCell, Refusal> {
    let scope = &config.directory.scope;
    let mut artifacts = decode_base_artifacts(app)?;
    artifacts.push(serde_json::from_str(PROCESS).map_err(Refusal::host)?);
    let (model, input) = prepare_base(
        &ChangeLock::default().whenever_free(),
        None,
        scope,
        &artifacts,
        now,
    )?;
    let binding = domain_hash_hex(b"drive.binding/1", &(config, &input.receipt_sha256))
        .map_err(Refusal::host)?;
    let engine = NativeEngine::open(
        db,
        StoreOptions {
            journal_mode: JournalMode::Wal,
            ..StoreOptions::default()
        },
    )
    .map_err(Refusal::host)?;
    let store =
        if let Some(active) = HostStore::read_active_definitions(&engine).map_err(Refusal::host)? {
            if active.version != 1
                || active.receipt_sha256 != input.receipt_sha256
                || active.canonical_set != input.canonical_set
                || HostStore::read_binding(&engine, HostStore::<NativeEngine>::SOURCE_BINDING)
                    .map_err(Refusal::host)?
                    .as_ref()
                    != Some(&binding)
            {
                return Err(Refusal::invalid(
                    "enterprise source, scope, policy or definitions mismatch",
                ));
            }
            HostStore::from_engine(engine, model).map_err(Refusal::host)?
        } else {
            let mut initial = input;
            let seal =
                HostStore::<NativeEngine>::enterprise_pack_seal(&binding).map_err(Refusal::host)?;
            initial.diff = json!({
                (HostStore::<NativeEngine>::SOURCE_BINDING): binding,
                "packSealPolicy":seal
            });
            HostStore::provision_definitions(engine, model, &initial, &scope.key())
                .map_err(Refusal::host)?
        };
    let cell = LocalCell::from_base_store(store, None, scope.clone(), now, None)?;
    cell.initialize_cell()?;
    Ok(cell)
}

impl DriveHost {
    pub fn open(
        db: &Path,
        scope: &CellScope,
        config_file: &Path,
        secret_file: &Path,
        app: &[Box<RawValue>],
    ) -> Result<Self, String> {
        let metadata = std::fs::symlink_metadata(config_file).map_err(|error| error.to_string())?;
        let limit = crate::enterprise_guard::config_file(metadata.len())
            .filter(|_| {
                metadata.file_type().is_file()
                    && config_file != secret_file
                    && config_file != db
                    && secret_file != db
            })
            .ok_or("expected a separate regular configuration file of at most 64 KiB")?;
        let mut config = Vec::new();
        File::open(config_file)
            .and_then(|file| file.take(limit).read_to_end(&mut config))
            .map_err(|error| error.to_string())?;
        if u64::try_from(config.len()).ok() != Some(metadata.len()) {
            return Err("the drive configuration changed while opening".into());
        }
        let secret = Zeroizing::new(
            read_scoped_token_file(secret_file, scope)
                .map_err(|_error| "expected an owner-only application credential for this scope")?,
        );
        Self::start(db, scope, &config, app, Client::new(secret), wall_clock_ms)
            .map_err(|error| error.explanation)
    }

    fn start(
        db: &Path,
        scope: &CellScope,
        bytes: &[u8],
        app: &[Box<RawValue>],
        client: Client,
        clock: fn() -> Option<u64>,
    ) -> Result<Self, Refusal> {
        let config: Config = strict_json(bytes)
            .and_then(|value| serde_json::from_value(value).ok())
            .ok_or_else(|| Refusal::invalid("invalid enterprise configuration"))?;
        config.directory.validate(scope, ROLES)?;
        config.target.validate()?;
        let writer = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(db.with_extension("drive.lock"))
            .map_err(Refusal::host)?;
        writer.try_lock().map_err(Refusal::host)?;
        let cell = open_cell(db, &config, app, clock().ok_or_else(denied)?)?;
        let idle_timers = cell.leave_timers_off()?;
        Ok(Self {
            cell,
            config,
            client,
            serial: Mutex::new(()),
            shutdown: Arc::default(),
            _writer: writer,
            clock,
            idle_timers,
        })
    }

    #[must_use]
    pub const fn has_timers_it_does_not_run(&self) -> bool {
        self.idle_timers
    }

    fn current_time(&self) -> Result<u64, Refusal> {
        let now = (self.clock)().ok_or_else(denied)?;
        if self.cell.advance_clock_to(now) != now {
            return Err(denied());
        }
        Ok(now)
    }

    fn scope(&self) -> ScopeQuery {
        ScopeQuery {
            org_id: Some(self.cell.scope().org_id.clone()),
            environment_id: Some(self.cell.scope().environment_id.clone()),
        }
    }

    fn session(&self, token: &str) -> Result<Session<'_>, Refusal> {
        self.config
            .directory
            .authenticate(&self.client, token, self.current_time()?)
    }

    fn route(&self, request: &HttpRequest) -> Result<HttpResponse, Refusal> {
        validate_headers(request)?;
        let scope = self.cell.scope();
        let expected = format!(
            "orgId={}&environmentId={}",
            scope.org_id, scope.environment_id
        );
        if !crate::enterprise_delivery::scoped_request(
            &request.query,
            &expected,
            &request.method,
            request.body.len(),
        ) || request.headers.keys().any(|key| key.starts_with("x-norn-"))
        {
            return Err(denied());
        }
        let token = request
            .header("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(denied)?;
        let path = request.path.as_str();
        let action = match request.method.as_str() {
            "GET"
                if matches!(
                    path,
                    "/v1/drive/item" | "/v1/objects/drive.Rename/file" | "/v1/views/drive.pending"
                ) =>
            {
                None
            }
            "POST" => Some(Action::parse(path, &request.body)?),
            _ => return Err(denied()),
        };
        let _serial = self.serial.try_lock().map_err(|error| match error {
            std::sync::TryLockError::WouldBlock => Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "drive.busy",
                "the cell is busy",
                "retry the same operation later",
            ),
            std::sync::TryLockError::Poisoned(_) => unknown(),
        })?;
        let session = self.session(token)?;
        if let Some(action) = action {
            return self.execute(&session, token, &action);
        }
        let observation = self.read_source(&session)?;
        let item = observation.item();
        let result = if path == "/v1/drive/item" {
            HttpResponse::json(
                200,
                json!({"item":self.config.target.item,"revision": item.revision}).to_string(),
            )
        } else {
            let record = self.record(&observation)?;
            self.check_snapshot(&record, item)?;
            if path == "/v1/views/drive.pending" {
                let rows = self
                    .cell
                    .query_view(
                        &self.scope(),
                        Some(observation.session(self)?.actor()),
                        "drive.pending",
                        None,
                    )
                    .map_err(crate::view_routes::for_a_plan)?;
                if !rows.withheld.is_empty() {
                    return Err(crate::view_routes::plan_withheld());
                }
                if !crate::enterprise_delivery::pending_projection(
                    &rows.view_id,
                    rows.limit,
                    rows.rows.len(),
                ) {
                    return Err(denied());
                }
                HttpResponse::json(200, serde_json::to_string(&rows).map_err(Refusal::host)?)
            } else {
                HttpResponse::disclosed(&record)
            }
        };
        session.require_current(self.current_time()?)?;
        Ok(result)
    }

    fn handle(&self, request: &HttpRequest) -> HttpResponse {
        let mut response = self.route(request).unwrap_or_else(|error| {
            if error.status >= 500
                && !matches!(
                    error.code.as_str(),
                    "drive.busy" | "action.receipt_unavailable" | CELL_BUSY
                )
            {
                HttpResponse::refusal(&denied())
            } else {
                HttpResponse::refusal(&error)
            }
        });
        response
            .headers
            .push(("cache-control".into(), PRIVATE_RESPONSE.into()));
        response
    }

    #[must_use]
    pub fn shutdown_handle(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.shutdown)
    }

    pub fn serve(self, addr: SocketAddr, ready: impl FnOnce(SocketAddr)) -> Result<(), String> {
        let actual = self.cell.scope();
        let configured = &self.config.directory.scope;
        if !addr.ip().is_loopback() {
            return Err("the drive listener requires a loopback address".into());
        }
        if !crate::enterprise_delivery::local_listener(
            &actual.org_id,
            &actual.environment_id,
            &configured.org_id,
            &configured.environment_id,
        ) {
            return Err(
                "the drive listener requires the configured organization and environment".into(),
            );
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .map_err(|error| error.to_string())?;
            let shutdown = self.shutdown_handle();
            ready(listener.local_addr().map_err(|error| error.to_string())?);
            let router = wire_router(Arc::new(self)).layer(axum::middleware::map_response(
                |mut response: axum::response::Response| async move {
                    response.headers_mut().insert(
                        http::header::CACHE_CONTROL,
                        http::HeaderValue::from_static(PRIVATE_RESPONSE),
                    );
                    response
                },
            ));
            axum::serve(listener, router)
                .with_graceful_shutdown(async move { shutdown.notified().await })
                .await
                .map_err(|error| error.to_string())
        })
    }
}

impl WireHost for DriveHost {
    const STRICT_TEXT_HEADERS: bool = true;
    const MAX_BODY_BYTES: usize = 4096;

    fn respond(&self, request: &HttpRequest) -> HttpResponse {
        self.handle(request)
    }
}

#[cfg(test)]
mod tests;
