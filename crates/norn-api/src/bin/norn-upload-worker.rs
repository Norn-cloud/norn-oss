//! Native upload normalization HTTP service. Terminate HTTPS at the ingress.
//! `NORN_UPLOAD_WORKER_ADDR` defaults to `0.0.0.0:8080`. Set the same S3 store
//! variables as the Cell. `POST /v1/batches` takes `{workerReceipt, from?}`
//! and responds with one sealed batch per NDJSON line.

use std::io;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use norn_api::uploads::worker::{
    MAX_MESSAGE_BYTES, S3Storage, Sealed, process_request, stream_batches,
};
use norn_api::uploads::{S3Config, Store};
use serde::Deserialize;
use tokio::sync::{Semaphore, mpsc};
use tokio_stream::{StreamExt, wrappers::ReceiverStream};

struct Worker {
    uploads: S3Config,
    documents: Option<S3Config>,
    slots: Arc<Semaphore>,
}

type Failure = (StatusCode, &'static str);
const INVALID_UPLOAD: Failure = (
    StatusCode::UNPROCESSABLE_ENTITY,
    "upload could not be processed",
);
const UNAVAILABLE: Failure = (StatusCode::SERVICE_UNAVAILABLE, "upload worker unavailable");

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let vars = std::env::vars().collect();
    let worker = Arc::new(Worker {
        uploads: S3Config::from_vars(&vars, Store::Uploads)
            .ok_or_else(|| anyhow::anyhow!("upload storage is not configured"))?,
        documents: S3Config::from_vars(&vars, Store::Documents),
        slots: Arc::new(Semaphore::new(4)),
    });
    let listen = std::env::var("NORN_UPLOAD_WORKER_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/process", post(process))
        .route("/v1/batches", post(batches))
        .layer(DefaultBodyLimit::max(MAX_MESSAGE_BYTES))
        .with_state(worker);
    axum::serve(tokio::net::TcpListener::bind(listen).await?, app).await?;
    Ok(())
}

fn clock_ms() -> Result<u64, Failure> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .ok_or(UNAVAILABLE)
}

async fn process(State(worker): State<Arc<Worker>>, body: Bytes) -> Result<Json<Sealed>, Failure> {
    let permit = Arc::clone(&worker.slots)
        .try_acquire_owned()
        .map_err(|_permit_error| UNAVAILABLE)?;
    let now = clock_ms()?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        process_request(&worker.uploads, worker.documents.as_ref(), &body, now)
            .map(Json)
            .map_err(|_invalid| INVALID_UPLOAD)
    })
    .await
    .map_err(|_join_error| UNAVAILABLE)?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchRequest {
    worker_receipt: Sealed,
    #[serde(default)]
    from: u64,
}

async fn batches(
    State(worker): State<Arc<Worker>>,
    Json(request): Json<BatchRequest>,
) -> Result<Response, Failure> {
    let permit = Arc::clone(&worker.slots)
        .try_acquire_owned()
        .map_err(|_permit_error| UNAVAILABLE)?;
    let now = clock_ms()?;
    let (send, mut receive) = mpsc::channel::<io::Result<Vec<u8>>>(1);
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let s3 = &worker.uploads;
        let storage = S3Storage::new(s3, now);
        let result = stream_batches(
            &storage,
            s3,
            &request.worker_receipt,
            request.from,
            |batch| {
                let mut line = serde_json::to_string(&batch)
                    .map_err(|e| e.to_string())?
                    .into_bytes();
                line.push(b'\n');
                send.blocking_send(Ok(line)).map_err(|e| e.to_string())
            },
        );
        if result.is_err() {
            drop(send.blocking_send(Err(io::Error::other("upload batch stream failed"))));
        }
    });
    let first = receive.recv().await;
    if first.as_ref().is_some_and(Result::is_err) {
        return Err(INVALID_UPLOAD);
    }
    if first.is_none() {
        task.await.map_err(|_join_error| UNAVAILABLE)?;
    }
    let stream = tokio_stream::iter(first).chain(ReceiverStream::new(receive));
    Ok((
        [(header::CONTENT_TYPE, "application/x-ndjson")],
        Body::from_stream(stream),
    )
        .into_response())
}
