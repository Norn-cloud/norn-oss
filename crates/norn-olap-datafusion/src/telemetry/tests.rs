use datafusion::prelude::SessionContext;

use super::{
    EmitOutcome, MAX_TELEMETRY_LABEL_BYTES, ScopedTelemetrySink, TelemetryError, TelemetryKind,
    TelemetryParquetSink, TelemetryQuerySession, TelemetryRecord, TelemetrySinkConfig,
    TelemetryWorkspaceScope, register_workspace_telemetry_views_from_batches,
};

const DAY_MS: u64 = 86_400_000;
const WEEK_MS: u64 = 604_800_000;

fn approx_eq(actual: f64, expected: f64, tol: f64) -> bool {
    (actual - expected).abs() <= tol
}

#[test]
fn backpressure_drops_without_blocking_and_sampling_works() -> Result<(), TelemetryError> {
    let dir = tempfile::tempdir()?;
    let config = TelemetrySinkConfig::new(dir.path())
        .with_channel_capacity(4)
        .with_max_batch_size(2)
        .with_file_prefix("bp");
    let (sink, mut worker) = TelemetryParquetSink::with_worker(config)?;

    for idx in 0_u64..10 {
        let outcome = sink.emit(
            TelemetryRecord::new(
                idx.saturating_mul(1_000),
                TelemetryKind::ViewOpen,
                "org_alpha",
                "prod",
                &format!("sess_{idx}"),
            )
            .with_view("invoices.list"),
        );
        if idx < 4 {
            assert_eq!(outcome, EmitOutcome::Enqueued);
        } else {
            assert_eq!(outcome, EmitOutcome::DroppedBackpressure);
        }
    }

    let before_flush = sink.stats();
    assert_eq!(before_flush.accepted, 4);
    assert_eq!(before_flush.dropped_backpressure, 6);
    assert_eq!(before_flush.sampled_out, 0);

    let flushed = worker.drain_and_flush_sync()?;
    assert_eq!(flushed, 4);

    let after_flush = sink.stats();
    assert_eq!(after_flush.flushed_events, 4);
    assert_eq!(after_flush.flushed_files, 2);
    assert_eq!(after_flush.flush_errors, 0);

    let sampled_dir = tempfile::tempdir()?;
    let sampled_cfg = TelemetrySinkConfig::new(sampled_dir.path())
        .with_channel_capacity(16)
        .with_max_batch_size(16)
        .with_sample_every(3);
    let (sampled_sink, mut sampled_worker) = TelemetryParquetSink::with_worker(sampled_cfg)?;
    for idx in 0_u64..9 {
        let outcome = sampled_sink.emit(TelemetryRecord::new(
            idx.saturating_mul(100),
            TelemetryKind::FilterApplied,
            "org_alpha",
            "prod",
            "sess_sampled",
        ));
        if idx.checked_rem(3) == Some(0) {
            assert_eq!(outcome, EmitOutcome::Enqueued);
        } else {
            assert_eq!(outcome, EmitOutcome::SampledOut);
        }
    }
    assert_eq!(sampled_worker.drain_and_flush_sync()?, 3);
    let sampled_stats = sampled_sink.stats();
    assert_eq!(sampled_stats.accepted, 3);
    assert_eq!(sampled_stats.sampled_out, 6);
    Ok(())
}

fn dau_wau_fixture() -> [TelemetryRecord; 9] {
    [
        // Day 0 (Week 0) in org_alpha/prod: s1, s2 (3 events)
        TelemetryRecord::new(1_000, TelemetryKind::ViewOpen, "org_alpha", "prod", "s1"),
        TelemetryRecord::new(
            2_000,
            TelemetryKind::RecordViewed,
            "org_alpha",
            "prod",
            "s1",
        ),
        TelemetryRecord::new(3_000, TelemetryKind::ViewOpen, "org_alpha", "prod", "s2"),
        // Day 1 (Week 0) in org_alpha/prod: s2, s3 -> Week 0 WAU = {s1, s2, s3} = 3
        TelemetryRecord::new(
            DAY_MS.saturating_add(500),
            TelemetryKind::ViewOpen,
            "org_alpha",
            "prod",
            "s2",
        ),
        TelemetryRecord::new(
            DAY_MS.saturating_add(900),
            TelemetryKind::ActionAttempt,
            "org_alpha",
            "prod",
            "s3",
        ),
        // Day 7 (Week 1) in org_alpha/prod: s4 -> Week 1 WAU = 1
        TelemetryRecord::new(
            WEEK_MS.saturating_add(1_000),
            TelemetryKind::ViewOpen,
            "org_alpha",
            "prod",
            "s4",
        ),
        // Cross-env noise in org_alpha/staging (must be filtered out of prod!)
        TelemetryRecord::new(
            1_500,
            TelemetryKind::ViewOpen,
            "org_alpha",
            "staging",
            "s_stg",
        ),
        // Cross-tenant noise in org_beta/prod (must be filtered out of org_alpha!)
        TelemetryRecord::new(
            1_800,
            TelemetryKind::ViewOpen,
            "org_beta",
            "prod",
            "s_beta_1",
        ),
        TelemetryRecord::new(
            1_900,
            TelemetryKind::ViewOpen,
            "org_beta",
            "prod",
            "s_beta_2",
        ),
    ]
}

#[tokio::test]
async fn parquet_flush_and_dau_wau_views_enforce_workspace_scope() -> Result<(), TelemetryError> {
    let dir = tempfile::tempdir()?;
    let config = TelemetrySinkConfig::new(dir.path())
        .with_channel_capacity(64)
        .with_max_batch_size(4);
    let (sink, handle) = TelemetryParquetSink::spawn(config)?;

    for event in dau_wau_fixture() {
        assert_eq!(sink.emit(event), EmitOutcome::Enqueued);
    }
    let _flushed = sink.flush().await?;
    drop(sink);
    handle.join().await?;

    let alpha_prod = TelemetryQuerySession::open_parquet_dir(
        dir.path(),
        TelemetryWorkspaceScope::new("org_alpha", "prod")?,
    )
    .await?;
    let rows = alpha_prod.dau_wau().await?;

    let days: Vec<_> = rows.iter().filter(|row| row.window_kind == "day").collect();
    let weeks: Vec<_> = rows
        .iter()
        .filter(|row| row.window_kind == "week")
        .collect();

    assert_eq!(days.len(), 3);
    assert_eq!(
        days.first()
            .map(|r| (r.window_bucket, r.exact_active_sessions, r.event_count)),
        Some((0, 2, 3))
    );
    assert_eq!(
        days.get(1)
            .map(|r| (r.window_bucket, r.exact_active_sessions, r.event_count)),
        Some((1, 2, 2))
    );
    assert_eq!(
        days.get(2)
            .map(|r| (r.window_bucket, r.exact_active_sessions, r.event_count)),
        Some((7, 1, 1))
    );
    for day in &days {
        assert!(day.approx_active_sessions >= 1);
    }

    assert_eq!(weeks.len(), 2);
    assert_eq!(
        weeks
            .first()
            .map(|r| (r.window_bucket, r.exact_active_sessions, r.event_count)),
        Some((0, 3, 5))
    );
    assert_eq!(
        weeks
            .get(1)
            .map(|r| (r.window_bucket, r.exact_active_sessions, r.event_count)),
        Some((1, 1, 1))
    );

    let beta_prod = TelemetryQuerySession::open_parquet_dir(
        dir.path(),
        TelemetryWorkspaceScope::new("org_beta", "prod")?,
    )
    .await?;
    let beta_rows = beta_prod.dau_wau().await?;
    let beta_days: Vec<_> = beta_rows
        .iter()
        .filter(|row| row.window_kind == "day")
        .collect();
    assert_eq!(beta_days.len(), 1);
    assert_eq!(beta_days.first().map(|r| r.exact_active_sessions), Some(2));
    Ok(())
}

fn emit_latency_fixture(sink: &TelemetryParquetSink) {
    for i in 1_u64..=20 {
        let approval_ms = i.saturating_mul(10);
        let refusal_ms = i.saturating_mul(5);
        assert_eq!(
            sink.emit(
                TelemetryRecord::new(
                    i.saturating_mul(100),
                    TelemetryKind::ApprovalResolved,
                    "org_alpha",
                    "prod",
                    &format!("sess_{i}"),
                )
                .with_action("invoice.approve")
                .with_latency_ms(approval_ms),
            ),
            EmitOutcome::Enqueued
        );
        assert_eq!(
            sink.emit(
                TelemetryRecord::new(
                    i.saturating_mul(100),
                    TelemetryKind::KernelRefusal,
                    "org_alpha",
                    "prod",
                    &format!("sess_{i}"),
                )
                .with_action("invoice.approve")
                .with_refusal_code("authz.sod_conflict")
                .with_latency_ms(refusal_ms),
            ),
            EmitOutcome::Enqueued
        );
    }
    assert_eq!(
        sink.emit(
            TelemetryRecord::new(
                5_000,
                TelemetryKind::UiError,
                "org_alpha",
                "prod",
                "sess_err",
            )
            .with_view("invoices.list")
            .with_latency_ms(42),
        ),
        EmitOutcome::Enqueued
    );
    // Cross-tenant outlier that must remain invisible to org_alpha/prod.
    assert_eq!(
        sink.emit(
            TelemetryRecord::new(
                6_000,
                TelemetryKind::ApprovalResolved,
                "org_other",
                "prod",
                "sess_other",
            )
            .with_latency_ms(999_999),
        ),
        EmitOutcome::Enqueued
    );
}

#[tokio::test]
async fn approval_and_refusal_latency_quantiles_view() -> Result<(), TelemetryError> {
    let dir = tempfile::tempdir()?;
    let config = TelemetrySinkConfig::new(dir.path())
        .with_channel_capacity(128)
        .with_max_batch_size(32);
    let (sink, handle) = TelemetryParquetSink::spawn(config)?;
    emit_latency_fixture(&sink);

    let _flushed = sink.flush().await?;
    drop(sink);
    handle.join().await?;

    let session = TelemetryQuerySession::open_parquet_dir(
        dir.path(),
        TelemetryWorkspaceScope::new("org_alpha", "prod")?,
    )
    .await?;

    let focused = session.approval_refusal_latencies().await?;
    assert_eq!(focused.len(), 2);

    let approval = focused
        .iter()
        .find(|row| row.event_kind == "approval_resolved")
        .ok_or_else(|| TelemetryError::Arrow("missing approval_resolved row".to_owned()))?;
    assert_eq!(approval.sample_count, 20);
    assert!(approx_eq(approval.p50_ms, 105.0, 0.01));
    assert!(approx_eq(approval.p95_ms, 190.5, 0.01));
    assert!(approx_eq(approval.p99_ms, 198.1, 0.01));
    assert!(approval.approx_p50_ms <= approval.approx_p95_ms);
    assert!(approval.approx_p95_ms <= approval.approx_p99_ms);
    assert!(approval.p99_ms < 250.0);

    let refusal = focused
        .iter()
        .find(|row| row.event_kind == "kernel_refusal")
        .ok_or_else(|| TelemetryError::Arrow("missing kernel_refusal row".to_owned()))?;
    assert_eq!(refusal.sample_count, 20);
    assert!(approx_eq(refusal.p50_ms, 52.5, 0.01));
    assert!(approx_eq(refusal.p95_ms, 95.25, 0.01));
    assert!(approx_eq(refusal.p99_ms, 99.05, 0.01));

    let all_latencies = session.latency_quantiles().await?;
    assert_eq!(all_latencies.len(), 3);
    Ok(())
}

fn emit_funnel_fixture(sink: &TelemetryParquetSink) {
    // view.invoices: 4 sessions open, 3 convert downstream (s1..s3), s4 acted before opening.
    for (sess, open_ts) in [
        ("s1", 1_000_u64),
        ("s2", 2_000),
        ("s3", 3_000),
        ("s4", 4_000),
    ] {
        assert_eq!(
            sink.emit(
                TelemetryRecord::new(open_ts, TelemetryKind::ViewOpen, "org_alpha", "prod", sess)
                    .with_view("view.invoices"),
            ),
            EmitOutcome::Enqueued
        );
    }
    for (sess, act_ts) in [
        ("s1", 1_500_u64),
        ("s2", 2_500),
        ("s3", 3_500),
        ("s4", 1_000),
    ] {
        assert_eq!(
            sink.emit(
                TelemetryRecord::new(
                    act_ts,
                    TelemetryKind::ActionAttempt,
                    "org_alpha",
                    "prod",
                    sess,
                )
                .with_view("view.invoices")
                .with_action("invoice.pay"),
            ),
            EmitOutcome::Enqueued
        );
    }
    // view.legacy_report: opened by 3 sessions in org_alpha/prod with zero downstream actions.
    for (sess, open_ts) in [("s1", 1_000_u64), ("s2", 2_000), ("s3", 3_000)] {
        assert_eq!(
            sink.emit(
                TelemetryRecord::new(open_ts, TelemetryKind::ViewOpen, "org_alpha", "prod", sess)
                    .with_view("view.legacy_report"),
            ),
            EmitOutcome::Enqueued
        );
    }
    // Cross-tenant action on view.legacy_report in org_beta/prod must NOT rescue org_alpha.
    assert_eq!(
        sink.emit(
            TelemetryRecord::new(
                5_000,
                TelemetryKind::ActionAttempt,
                "org_beta",
                "prod",
                "s1"
            )
            .with_view("view.legacy_report")
            .with_action("report.export"),
        ),
        EmitOutcome::Enqueued
    );
    // view.settings: 2 sessions open, both convert (100% conversion).
    for (sess, ts) in [("s1", 1_000_u64), ("s2", 2_000)] {
        assert_eq!(
            sink.emit(
                TelemetryRecord::new(ts, TelemetryKind::ViewOpen, "org_alpha", "prod", sess)
                    .with_view("view.settings"),
            ),
            EmitOutcome::Enqueued
        );
        assert_eq!(
            sink.emit(
                TelemetryRecord::new(
                    ts.saturating_add(100),
                    TelemetryKind::ActionAttempt,
                    "org_alpha",
                    "prod",
                    sess,
                )
                .with_view("view.settings")
                .with_action("settings.save"),
            ),
            EmitOutcome::Enqueued
        );
    }
}

#[tokio::test]
async fn funnel_dropoff_and_dead_view_detection() -> Result<(), TelemetryError> {
    let dir = tempfile::tempdir()?;
    let config = TelemetrySinkConfig::new(dir.path())
        .with_channel_capacity(64)
        .with_max_batch_size(16);
    let (sink, handle) = TelemetryParquetSink::spawn(config)?;
    emit_funnel_fixture(&sink);

    let _flushed = sink.flush().await?;
    drop(sink);
    handle.join().await?;

    let session = TelemetryQuerySession::open_parquet_dir(
        dir.path(),
        TelemetryWorkspaceScope::new("org_alpha", "prod")?,
    )
    .await?;

    let funnel = session.view_funnel().await?;
    assert_eq!(funnel.len(), 3);

    let invoices = funnel
        .iter()
        .find(|row| row.view_id == "view.invoices")
        .ok_or_else(|| TelemetryError::Arrow("missing view.invoices".to_owned()))?;
    assert_eq!(invoices.opened_sessions, 4);
    assert_eq!(invoices.converted_sessions, 3);
    assert!(approx_eq(invoices.conversion_rate, 0.75, 1e-6));
    assert!(approx_eq(invoices.drop_off_rate, 0.25, 1e-6));
    assert!(!invoices.is_dead_view);

    let settings = funnel
        .iter()
        .find(|row| row.view_id == "view.settings")
        .ok_or_else(|| TelemetryError::Arrow("missing view.settings".to_owned()))?;
    assert_eq!(settings.opened_sessions, 2);
    assert_eq!(settings.converted_sessions, 2);
    assert!(approx_eq(settings.conversion_rate, 1.0, 1e-6));
    assert!(approx_eq(settings.drop_off_rate, 0.0, 1e-6));
    assert!(!settings.is_dead_view);

    let dead = session.dead_views().await?;
    assert_eq!(dead.len(), 1);
    let legacy = dead
        .first()
        .ok_or_else(|| TelemetryError::Arrow("missing dead view row".to_owned()))?;
    assert_eq!(legacy.view_id, "view.legacy_report");
    assert_eq!(legacy.opened_sessions, 3);
    assert_eq!(legacy.converted_sessions, 0);
    assert!(approx_eq(legacy.conversion_rate, 0.0, 1e-6));
    assert!(approx_eq(legacy.drop_off_rate, 1.0, 1e-6));
    Ok(())
}

#[tokio::test]
async fn empty_store_and_invalid_workspace_scope_handled_cleanly() -> Result<(), TelemetryError> {
    assert!(matches!(
        TelemetryWorkspaceScope::new("", "prod"),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert!(matches!(
        TelemetryWorkspaceScope::new("org_alpha", ""),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert!(matches!(
        TelemetryWorkspaceScope::new("org_alpha!", "prod"),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert!(matches!(
        TelemetryWorkspaceScope::new("org_alpha", "prod "),
        Err(TelemetryError::InvalidScope(_))
    ));
    let oversized = "a".repeat(MAX_TELEMETRY_LABEL_BYTES.saturating_add(1));
    assert!(matches!(
        TelemetryWorkspaceScope::new(&oversized, "prod"),
        Err(TelemetryError::InvalidScope(_))
    ));

    let dir = tempfile::tempdir()?;
    let forged_scope = TelemetryWorkspaceScope {
        org_id: "org_alpha!".to_owned(),
        env_id: "prod".to_owned(),
    };
    let ctx = SessionContext::new();
    assert!(matches!(
        register_workspace_telemetry_views_from_batches(&ctx, Vec::new(), &forged_scope).await,
        Err(TelemetryError::InvalidScope(_))
    ));
    assert!(matches!(
        TelemetryQuerySession::open_parquet_dir(dir.path(), forged_scope).await,
        Err(TelemetryError::InvalidScope(_))
    ));

    let session = TelemetryQuerySession::open_parquet_dir(
        dir.path(),
        TelemetryWorkspaceScope::new("org_alpha", "prod")?,
    )
    .await?;
    assert_eq!(session.dau_wau().await?, Vec::new());
    assert_eq!(session.latency_quantiles().await?, Vec::new());
    assert_eq!(session.view_funnel().await?, Vec::new());
    assert_eq!(session.dead_views().await?, Vec::new());
    Ok(())
}

#[test]
fn struct_literal_file_prefix_cannot_traverse_outside_output_dir() -> Result<(), TelemetryError> {
    let parent = tempfile::tempdir()?;
    let nested_dir = parent.path().join("telemetry_out");

    let traversal_config = TelemetrySinkConfig {
        output_dir: nested_dir.clone(),
        channel_capacity: 8,
        max_batch_size: 4,
        file_prefix: "../../escape/evil\0prefix".to_owned(),
        sample_every: 1,
    };
    let (sink, mut worker) = TelemetryParquetSink::with_worker(traversal_config)?;
    assert_eq!(
        sink.emit(TelemetryRecord::new(
            1_000,
            TelemetryKind::ViewOpen,
            "org_alpha",
            "prod",
            "sess_1",
        )),
        EmitOutcome::Enqueued
    );
    assert_eq!(worker.drain_and_flush_sync()?, 1);

    let fallback_config = TelemetrySinkConfig {
        output_dir: nested_dir.clone(),
        channel_capacity: 8,
        max_batch_size: 4,
        file_prefix: "../../\0/..".to_owned(),
        sample_every: 1,
    };
    let (fallback_sink, mut fallback_worker) = TelemetryParquetSink::with_worker(fallback_config)?;
    assert_eq!(
        fallback_sink.emit(TelemetryRecord::new(
            2_000,
            TelemetryKind::ViewOpen,
            "org_alpha",
            "prod",
            "sess_2",
        )),
        EmitOutcome::Enqueued
    );
    assert_eq!(fallback_worker.drain_and_flush_sync()?, 1);

    // No parquet files may be written in the parent directory.
    let has_parent_parquet = std::fs::read_dir(parent.path())?
        .filter_map(Result::ok)
        .any(|entry| {
            entry
                .path()
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("parquet"))
        });
    assert!(!has_parent_parquet);

    assert!(
        nested_dir
            .join("escapeevilprefix-00000000.parquet")
            .is_file()
    );
    assert!(nested_dir.join("telemetry-00000000.parquet").is_file());
    Ok(())
}

#[test]
fn scoped_telemetry_sink_rejects_invalid_and_cross_workspace_records() -> Result<(), TelemetryError>
{
    let dir = tempfile::tempdir()?;
    assert!(matches!(
        ScopedTelemetrySink::spawn(TelemetrySinkConfig::new(dir.path()), "", "prod"),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert!(matches!(
        ScopedTelemetrySink::spawn(TelemetrySinkConfig::new(dir.path()), "org_scoped", "prod!"),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert!(matches!(
        ScopedTelemetrySink::with_worker(
            TelemetrySinkConfig::new(dir.path()),
            "org_scoped ",
            "prod",
        ),
        Err(TelemetryError::InvalidScope(_))
    ));

    let (raw_sink, _worker) =
        TelemetryParquetSink::with_worker(TelemetrySinkConfig::new(dir.path()))?;
    assert!(matches!(
        ScopedTelemetrySink::from_sink(raw_sink.clone(), "", "prod"),
        Err(TelemetryError::InvalidScope(_))
    ));
    let wrapped = ScopedTelemetrySink::from_sink(raw_sink, "org_scoped", "prod")?;
    assert_eq!(wrapped.scope().org_id, "org_scoped");
    assert_eq!(wrapped.scope().env_id, "prod");
    assert!(matches!(
        wrapped.emit_record(TelemetryRecord::new(
            1_500,
            TelemetryKind::ViewOpen,
            "org_other",
            "prod",
            "sess_other",
        )),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert!(matches!(
        wrapped.emit_record(TelemetryRecord::new(
            1_600,
            TelemetryKind::ViewOpen,
            "org_scoped",
            "staging",
            "sess_stg",
        )),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert_eq!(wrapped.stats().accepted, 0);
    Ok(())
}

#[tokio::test]
async fn scoped_telemetry_sink_flushes_and_queries_valid_records() -> Result<(), TelemetryError> {
    let dir = tempfile::tempdir()?;
    let (spawned, handle) = ScopedTelemetrySink::spawn(
        TelemetrySinkConfig::new(dir.path())
            .with_channel_capacity(16)
            .with_max_batch_size(4),
        "org_scoped",
        "prod",
    )?;
    assert!(matches!(
        spawned.emit_record(TelemetryRecord::new(
            1_700,
            TelemetryKind::ViewOpen,
            "org_other",
            "prod",
            "sess_other",
        )),
        Err(TelemetryError::InvalidScope(_))
    ));
    assert_eq!(spawned.stats().accepted, 0);

    assert_eq!(
        spawned.emit_record(
            TelemetryRecord::new(
                2_000,
                TelemetryKind::ViewOpen,
                "org_scoped",
                "prod",
                "sess_ok",
            )
            .with_view("view.unused"),
        )?,
        EmitOutcome::Enqueued
    );
    assert_eq!(
        spawned.emit_record(
            TelemetryRecord::new(
                2_500,
                TelemetryKind::KernelRefusal,
                "org_scoped",
                "prod",
                "sess_ok",
            )
            .with_action("invoice.approve")
            .with_refusal_code("authz.read_only")
            .with_latency_ms(15),
        )?,
        EmitOutcome::Enqueued
    );

    let _flushed = spawned.flush().await?;
    let stats = spawned.stats();
    assert_eq!(stats.accepted, 2);
    assert_eq!(stats.dropped_backpressure, 0);
    assert_eq!(stats.flushed_events, 2);
    drop(spawned);
    handle.join().await?;

    let session = TelemetryQuerySession::open_parquet_dir(
        dir.path(),
        TelemetryWorkspaceScope::new("org_scoped", "prod")?,
    )
    .await?;
    let dead = session.dead_views().await?;
    assert_eq!(dead.len(), 1);
    assert_eq!(
        dead.first().map(|row| row.view_id.as_str()),
        Some("view.unused")
    );
    let latencies = session.approval_refusal_latencies().await?;
    assert_eq!(latencies.len(), 1);
    assert_eq!(
        latencies.first().map(|row| row.event_kind.as_str()),
        Some("kernel_refusal")
    );
    Ok(())
}
