//! End-to-end verification of all 4 [`norn_host::ActorRuntime`] primitives on
//! the standalone bare-metal [`LocalActorRuntime`].

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use norn_cell::engine::{SqlEngine as _, SqlValue};
use norn_host::http::{CELL_ACTOR, CELL_HEADER, SESSION_ACTOR};
use norn_host::local::{LocalActorRuntime, LocalRuntimeConfig};
use norn_host::runtime::{ActorBody, ActorRequest, ActorRuntime as _, ActorTarget, Clock, WsFrame};
use norn_host::session::bridge::{
    ControlDisposition, SESSION_CONTROL_PATH, SESSION_CONTROL_SIG_HEADER, SESSION_STATUS_PATH,
    SessionControlCommand, SessionControlReply,
};
use norn_host::session::capability::{SessionCapability, SessionMode, SessionSigner};
use norn_host::session::crdt::{CrdtDriver as _, CrdtOp, CrdtOpKind, LoroWireDriver};
use norn_host::session::frame::{SessionAddress, SessionFrame, SessionKind};
use norn_host::sql::{mutated_table, refuse_transaction_control};
use serde_json::json;

const TEST_SECRET: &str = "0123456789abcdef0123456789abcdef-local-test";

fn fixed_clock(now: Arc<AtomicU64>) -> Clock {
    Arc::new(move || now.load(Ordering::Acquire))
}

#[tokio::test]
async fn primitive_1_open_sql_and_sql_guards() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let now = Arc::new(AtomicU64::new(1_700_000_000_000));
    let runtime = LocalActorRuntime::new(LocalRuntimeConfig::on_disk(
        dir.path().to_path_buf(),
        fixed_clock(now),
        Some(TEST_SECRET.to_owned()),
    ));

    let sql = runtime.open_sql(CELL_ACTOR, "org_acme/prod").await?;
    sql.execute_batch("CREATE TABLE IF NOT EXISTS t (k TEXT PRIMARY KEY, v INTEGER)")?;
    sql.transaction::<_, norn_cell::CellError>(|| {
        sql.execute(
            "INSERT INTO t (k, v) VALUES (?1, ?2)",
            &[SqlValue::Text("a".to_owned()), SqlValue::Integer(42)],
        )
    })?;
    let rows = sql.query(
        "SELECT v FROM t WHERE k = ?1",
        &[SqlValue::Text("a".to_owned())],
    )?;
    assert_eq!(rows, vec![vec![SqlValue::Integer(42)]]);

    assert!(refuse_transaction_control("BEGIN IMMEDIATE").is_err());
    assert!(refuse_transaction_control("SELECT 'BEGIN'").is_ok());
    assert_eq!(
        mutated_table("INSERT INTO _norn_fact_values (a) VALUES (1)"),
        Some(("INSERT".to_owned(), "_norn_fact_values"))
    );
    Ok(())
}

#[tokio::test]
async fn primitive_2_keyed_http_dispatch_cell_and_session() -> Result<()> {
    let now = Arc::new(AtomicU64::new(1_700_000_000_000));
    let runtime = LocalActorRuntime::new(LocalRuntimeConfig::in_memory(
        fixed_clock(Arc::clone(&now)),
        Some(TEST_SECRET.to_owned()),
    ));

    let mut cell_headers = HeaderMap::new();
    cell_headers.insert(
        CELL_HEADER,
        HeaderValue::from_static(r#"["org_demo","dev"]"#),
    );
    let cell_resp = runtime
        .dispatch(
            ActorTarget::new(CELL_ACTOR, "org_demo/dev"),
            ActorRequest {
                method: Method::GET,
                path_and_query: "/v1/definitions".to_owned(),
                headers: cell_headers,
                body: None,
            },
        )
        .await?;
    assert!(cell_resp.status.is_client_error() || cell_resp.status.is_success());

    let addr = SessionAddress::new(SessionKind::Crdt, "org_demo", "dev", "doc:inv_1")
        .map_err(anyhow::Error::msg)?;
    let status_resp = runtime
        .dispatch(
            ActorTarget::new(SESSION_ACTOR, addr.actor_key()),
            ActorRequest {
                method: Method::GET,
                path_and_query: SESSION_STATUS_PATH.to_owned(),
                headers: HeaderMap::new(),
                body: None,
            },
        )
        .await?;
    assert_eq!(status_resp.status, StatusCode::OK);

    let signer = SessionSigner::from_secret(TEST_SECRET)
        .map_err(|denied| anyhow::anyhow!(denied.message()))?;
    let cmd = SessionControlCommand::CrdtLock {
        idempotency_key: "lock-1".to_owned(),
        locked: true,
        reason: "approved".to_owned(),
    };
    let body = serde_json::to_string(&cmd)?;
    let sig = signer.sign_control(
        &addr.actor_key(),
        now.load(Ordering::Acquire),
        body.as_bytes(),
    );
    let mut ctrl_headers = HeaderMap::new();
    ctrl_headers.insert(SESSION_CONTROL_SIG_HEADER, HeaderValue::from_str(&sig)?);

    let first = runtime
        .dispatch(
            ActorTarget::new(SESSION_ACTOR, addr.actor_key()),
            ActorRequest {
                method: Method::POST,
                path_and_query: SESSION_CONTROL_PATH.to_owned(),
                headers: ctrl_headers.clone(),
                body: Some(Bytes::from(body.clone())),
            },
        )
        .await?;
    assert_eq!(first.status, StatusCode::OK);
    let ActorBody::Buffered(first_bytes) = first.body else {
        anyhow::bail!("expected buffered body");
    };
    let first_reply: SessionControlReply = serde_json::from_slice(&first_bytes)?;
    assert_eq!(first_reply.disposition, ControlDisposition::Applied);
    assert!(first_reply.locked);

    let second = runtime
        .dispatch(
            ActorTarget::new(SESSION_ACTOR, addr.actor_key()),
            ActorRequest {
                method: Method::POST,
                path_and_query: SESSION_CONTROL_PATH.to_owned(),
                headers: ctrl_headers,
                body: Some(Bytes::from(body)),
            },
        )
        .await?;
    let ActorBody::Buffered(second_bytes) = second.body else {
        anyhow::bail!("expected buffered body");
    };
    let dedup_reply: SessionControlReply = serde_json::from_slice(&second_bytes)?;
    assert_eq!(dedup_reply.disposition, ControlDisposition::Deduplicated);
    Ok(())
}

#[tokio::test]
async fn primitive_3_durable_alarm_schedules_and_fires() -> Result<()> {
    let now = Arc::new(AtomicU64::new(1_700_000_000_000));
    let runtime = LocalActorRuntime::new(LocalRuntimeConfig::in_memory(
        fixed_clock(Arc::clone(&now)),
        Some(TEST_SECRET.to_owned()),
    ));

    let fired = Arc::new(AtomicU64::new(0));
    let fired_clone = Arc::clone(&fired);
    let due_at = i64::try_from(now.load(Ordering::Acquire))?;
    runtime
        .schedule_cell_alarm("org_demo/dev", due_at, move |delivery| {
            let fired = Arc::clone(&fired_clone);
            async move {
                ensure!(delivery.retry_count == 0, "expected initial delivery");
                fired.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }
        })
        .await?;

    for _ in 0..50 {
        if fired.load(Ordering::Acquire) == 1
            && runtime.get_cell_alarm("org_demo/dev").await?.is_none()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(fired.load(Ordering::Acquire), 1);
    assert_eq!(runtime.get_cell_alarm("org_demo/dev").await?, None);

    let target = ActorTarget::new(CELL_ACTOR, "org_demo/dev");
    runtime
        .set_alarm(&target, Some(due_at.saturating_add(60_000)))
        .await?;
    assert_eq!(
        runtime.get_cell_alarm("org_demo/dev").await?,
        Some(due_at.saturating_add(60_000))
    );
    runtime.set_alarm(&target, None).await?;
    assert_eq!(runtime.get_cell_alarm("org_demo/dev").await?, None);
    Ok(())
}

fn mint_test_cap(
    signer: &SessionSigner,
    principal: &str,
    mode: SessionMode,
    jti: &str,
    now_val: u64,
) -> Result<String> {
    signer
        .mint(
            SessionCapability {
                org_id: "org_demo".to_owned(),
                environment_id: "dev".to_owned(),
                principal: principal.to_owned(),
                kind: SessionKind::Crdt,
                resource: "doc:contract_9".to_owned(),
                mode,
                marking_clearance: Vec::new(),
                exp_ms: now_val.saturating_add(60_000),
                jti: jti.to_owned(),
            },
            now_val,
        )
        .map_err(|denied| anyhow::anyhow!(denied.message()))
}

fn parse_text_frame(frame: Option<WsFrame>) -> Result<SessionFrame> {
    let Some(WsFrame::Text(raw)) = frame else {
        anyhow::bail!("expected text WebSocket frame");
    };
    SessionFrame::from_wire_text(&raw).map_err(|(code, msg)| anyhow::anyhow!("{code}: {msg}"))
}

async fn send_session_frame(ws: &mut dyn norn_host::WsDuplex, frame: &SessionFrame) -> Result<()> {
    ws.send(WsFrame::Text(
        frame.to_wire_text().map_err(anyhow::Error::msg)?,
    ))
    .await
}

async fn connect_and_auth(
    runtime: &Arc<LocalActorRuntime>,
    target: &ActorTarget,
    signer: &SessionSigner,
    who: (&str, SessionMode, &str, u64),
) -> Result<Box<dyn norn_host::WsDuplex>> {
    let (principal, mode, jti, now_val) = who;
    let mut ws = runtime
        .open_websocket(target.clone(), "/v1/sessions")
        .await?;
    let auth = SessionFrame::Auth {
        capability: mint_test_cap(signer, principal, mode, jti, now_val)?,
    };
    send_session_frame(ws.as_mut(), &auth).await?;
    let ack = parse_text_frame(ws.recv().await)?;
    assert!(matches!(
        ack,
        SessionFrame::Ack {
            ref_id,
            accepted: true,
            ..
        } if ref_id == "auth"
    ));
    Ok(ws)
}

#[tokio::test]
async fn primitive_4_websocket_session_crdt_fanout_and_revocation() -> Result<()> {
    let now_val = 1_700_000_000_000_u64;
    let now = Arc::new(AtomicU64::new(now_val));
    let runtime = LocalActorRuntime::new(LocalRuntimeConfig::in_memory(
        fixed_clock(Arc::clone(&now)),
        Some(TEST_SECRET.to_owned()),
    ));
    let signer = SessionSigner::from_secret(TEST_SECRET)
        .map_err(|denied| anyhow::anyhow!(denied.message()))?;
    let addr = SessionAddress::new(SessionKind::Crdt, "org_demo", "dev", "doc:contract_9")
        .map_err(anyhow::Error::msg)?;
    let target = ActorTarget::new(SESSION_ACTOR, addr.actor_key());

    let mut ws1 = connect_and_auth(
        &runtime,
        &target,
        &signer,
        ("alice@demo", SessionMode::Admin, "jti-1", now_val),
    )
    .await?;
    let mut ws2 = connect_and_auth(
        &runtime,
        &target,
        &signer,
        ("bob@demo", SessionMode::Write, "jti-2", now_val),
    )
    .await?;

    let op_bytes = LoroWireDriver::encode_ops(&[CrdtOp {
        peer_id: 1,
        counter: 1,
        lamport: 1,
        kind: CrdtOpKind::MapSet {
            name: "doc".to_owned(),
            key: "title".to_owned(),
            value: Some(json!("Mutual NDA")),
        },
    }])?;
    let op_frame = SessionFrame::Op {
        op_id: "op-1".to_owned(),
        payload_b64: URL_SAFE_NO_PAD.encode(&op_bytes),
        seq: 0,
    };
    send_session_frame(ws1.as_mut(), &op_frame).await?;
    assert!(matches!(
        parse_text_frame(ws2.recv().await)?,
        SessionFrame::Op { op_id, seq: 1, .. } if op_id == "op-1"
    ));

    let mut ws3 = connect_and_auth(
        &runtime,
        &target,
        &signer,
        ("carol@demo", SessionMode::Read, "jti-3", now_val),
    )
    .await?;
    let sync_req = SessionFrame::Sync {
        state_vector_b64: String::new(),
        update_b64: None,
        seq: 0,
    };
    send_session_frame(ws3.as_mut(), &sync_req).await?;
    let SessionFrame::Sync {
        update_b64: Some(snap_b64),
        seq: 1,
        ..
    } = parse_text_frame(ws3.recv().await)?
    else {
        anyhow::bail!("expected snapshot sync frame");
    };
    let mut driver = LoroWireDriver::new();
    let _report = driver.apply_snapshot(&URL_SAFE_NO_PAD.decode(snap_b64).context("b64")?)?;
    assert_eq!(
        driver.project_canonical_json(),
        json!({"doc": {"title": "Mutual NDA"}})
    );

    let revoke = SessionFrame::Revoke {
        principal: "bob@demo".to_owned(),
        reason: "membership ended".to_owned(),
        revoked_at_ms: now_val,
    };
    send_session_frame(ws1.as_mut(), &revoke).await?;
    assert!(matches!(
        parse_text_frame(ws2.recv().await)?,
        SessionFrame::Revoke { principal, .. } if principal == "bob@demo"
    ));
    let close_msg = ws2.recv().await.context("expected close frame")?;
    assert!(matches!(
        close_msg,
        WsFrame::Close {
            code: Some(4403),
            ..
        }
    ));
    Ok(())
}
