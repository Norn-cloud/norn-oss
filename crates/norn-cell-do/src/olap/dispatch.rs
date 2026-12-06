//! Shared analytics operations. The transport supplies the authenticated tenant
//! and the I/O for the cell's presigned object transfers.

use std::fs::File;
use std::path::{Path, PathBuf};

use norn_cell::analytics::{
    AnalyticalEngine, EngineOutcome, EngineRefusal, EvaluateRequest, ExportFormat, ExportRequest,
    FrontierRequest, LandRequest, LineageRequest, MembersRequest, PageRequest, ProfileRequest,
    SettleRequest, StoreBody, SyncRequest, TenantId, dispatch_evaluate, dispatch_members,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The host's presigned object transfers.
pub trait Transfers {
    /// Download the source object to the attempt's file.
    fn download(&self, url: &str, file: File) -> EngineOutcome<()>;
    /// Upload the expected bytes to their content-addressed object.
    fn upload(&self, url: &str, file: &Path, digest: &str) -> EngineOutcome<()>;
    /// Observe the result of a store for the host's instrumentation.
    fn stored(&self, _tenant: &TenantId, _stored: bool) {}
}

/// A successful export owns its scratch file until the transport opens it.
pub struct Export {
    path: PathBuf,
    /// Content type of the output bytes.
    pub content_type: &'static str,
}

impl Export {
    /// Open the export for streaming.
    ///
    /// # Errors
    /// The file could not be opened.
    pub fn open(&self) -> std::io::Result<File> {
        File::open(&self.path)
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        let _removed = std::fs::remove_file(&self.path);
    }
}

/// The result of a dispatched call.
pub enum Reply {
    /// JSON data and its status.
    Json(u16, String),
    /// A file to stream.
    Export(Export),
}

struct Call<'a> {
    tenant: &'a TenantId,
    body: &'a [u8],
}

impl Call<'_> {
    fn parse<T: DeserializeOwned>(&self, tenant: impl FnOnce(&T) -> &TenantId) -> Result<T, Reply> {
        let request = serde_json::from_slice(self.body)
            .map_err(|error| refused(400, "analytics.invalid", &error.to_string()))?;
        if tenant(&request) != self.tenant {
            return Err(refused(
                401,
                "analytics.unauthorized",
                "the caller is not the cell",
            ));
        }
        Ok(request)
    }

    fn json<T: DeserializeOwned, R: Serialize>(
        &self,
        tenant: impl FnOnce(&T) -> &TenantId,
        operation: impl FnOnce(&T) -> EngineOutcome<R>,
    ) -> Reply {
        let request = match self.parse(tenant) {
            Ok(request) => request,
            Err(answer) => return answer,
        };
        match operation(&request) {
            Ok(result) => match serde_json::to_string(&result) {
                Ok(text) => Reply::Json(200, text),
                Err(error) => refused(500, "analytics.engine", &error.to_string()),
            },
            Err(error) => engine_refusal(&error),
        }
    }

    fn export(&self, engine: &dyn AnalyticalEngine) -> Reply {
        let request = match self.parse(|r: &ExportRequest| &r.tenant) {
            Ok(request) => request,
            Err(answer) => return answer,
        };
        let content_type = match request.format {
            ExportFormat::Parquet => "application/vnd.apache.parquet",
            ExportFormat::Vortex => "application/vnd.norn.vortex",
            ExportFormat::Jsonl => "application/x-ndjson",
        };
        match engine.export_dataset(&request) {
            Ok(path) => Reply::Export(Export { path, content_type }),
            Err(error) => engine_refusal(&error),
        }
    }
}

fn refused(status: u16, code: &str, detail: &str) -> Reply {
    let refusal = EngineRefusal {
        code: code.to_owned(),
        detail: detail.to_owned(),
    };
    Reply::Json(status, serde_json::to_string(&refusal).unwrap_or_default())
}

fn engine_refusal(error: &EngineRefusal) -> Reply {
    refused(
        super::refusal_status(&error.code),
        &error.code,
        &error.detail,
    )
}

/// Dispatch one operation on behalf of the specified trusted tenant.
pub fn dispatch(
    engine: &dyn AnalyticalEngine,
    transfers: &dyn Transfers,
    tenant: &TenantId,
    op: &str,
    body: &[u8],
) -> Reply {
    let call = Call { tenant, body };
    match op {
        "frontier" => call.json(
            |r: &FrontierRequest| &r.tenant,
            |r| engine.mirror_frontier(r),
        ),
        "sync" => call.json(|r: &SyncRequest| &r.tenant, |r| engine.mirror_sync(r)),
        "evaluate" => call.json(
            |r: &EvaluateRequest| &r.tenant,
            |r| dispatch_evaluate(engine, r),
        ),
        "members" => call.json(
            |r: &MembersRequest| &r.tenant,
            |r| dispatch_members(engine, r),
        ),
        "profile" => call.json(
            |r: &ProfileRequest| &r.tenant,
            |r| engine.profile_objects(r),
        ),
        "page" => call.json(|r: &PageRequest| &r.tenant, |r| engine.query_page(r)),
        "lineage" => call.json(|r: &LineageRequest| &r.tenant, |r| engine.query_lineage(r)),
        "land" => call.json(
            |r: &LandRequest| &r.load.tenant,
            |r| engine.land_dataset(r, &mut |file| transfers.download(&r.load.file.url, file)),
        ),
        "settle" => call.json(
            |r: &SettleRequest| &r.land.load.tenant,
            |r| engine.settle_dataset(r),
        ),
        "store" => call.json(
            |r: &StoreBody| &r.request().land.load.tenant,
            |r| {
                fn digest(file: Option<&norn_cell::analytics::LandedFile>) -> &str {
                    file.map_or("", |file| file.sha256.as_str())
                }
                let request = r.request();
                let answer = engine.store_dataset(r, &mut |data, held| {
                    transfers.upload(
                        &request.data.url,
                        data,
                        digest(request.landed.data.as_ref()),
                    )?;
                    transfers.upload(
                        &request.held.url,
                        held,
                        digest(request.landed.held.as_ref()),
                    )
                });
                transfers.stored(tenant, answer.is_ok());
                answer
            },
        ),
        "export" => call.export(engine),
        _ => refused(404, "analytics.unknown", "no such operation"),
    }
}
