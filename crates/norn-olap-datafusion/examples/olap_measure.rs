//! Bounded, reproducible `DataFusion` and Parquet workload for KPI collection.
//!
//! Run from the workspace root with `cargo run -p norn-olap-datafusion --example olap_measure`.
//! An optional first argument sets the number of sessions (`1..=250_000`).

use std::error::Error;
use std::hint::black_box;
use std::io::Write as _;
use std::time::{Duration, Instant};

use norn_olap_datafusion::telemetry::{
    TelemetryKind, TelemetryQuerySession, TelemetryRecord, TelemetryWorkspaceScope,
    records_to_record_batch, write_records_parquet,
};

const MAX_SESSIONS: usize = 250_000;
const DAY_MS: u64 = 86_400_000;

fn sessions_from_args() -> Result<usize, Box<dyn Error>> {
    let Some(value) = std::env::args().nth(1) else {
        return Ok(20_000);
    };
    let sessions = value.parse::<usize>()?;
    if !(1..=MAX_SESSIONS).contains(&sessions) {
        return Err(format!("sessions must be in 1..={MAX_SESSIONS}").into());
    }
    Ok(sessions)
}

fn workload(sessions: usize) -> Vec<TelemetryRecord> {
    let mut records = Vec::with_capacity(sessions.saturating_mul(2));
    for session in 0..sessions {
        let session_id = format!("session-{session:06}");
        let timestamp = u64::try_from(session.checked_rem(14).unwrap_or(0))
            .unwrap_or(0)
            .saturating_mul(DAY_MS)
            .saturating_add(u64::try_from(session).unwrap_or(0).saturating_mul(1_000));

        records.push(
            TelemetryRecord::new(
                timestamp,
                TelemetryKind::ViewOpen,
                "org_demo",
                "prod",
                &session_id,
            )
            .with_view("orders.list"),
        );

        if session.checked_rem(3) == Some(0) {
            records.push(
                TelemetryRecord::new(
                    timestamp.saturating_add(100),
                    TelemetryKind::ActionAttempt,
                    "org_demo",
                    "prod",
                    &session_id,
                )
                .with_view("orders.list")
                .with_action("order.approve"),
            );
        }

        if session.checked_rem(5) == Some(0) {
            records.push(
                TelemetryRecord::new(
                    timestamp.saturating_add(200),
                    TelemetryKind::KernelRefusal,
                    "org_demo",
                    "prod",
                    &session_id,
                )
                .with_view("orders.list")
                .with_action("order.approve")
                .with_refusal_code("authz.sod_conflict")
                .with_latency_ms(
                    u64::try_from(2_usize.saturating_add(session.checked_rem(97).unwrap_or(0)))
                        .unwrap_or(2),
                ),
            );
        }

        if session.checked_rem(10) == Some(0) {
            records.push(
                TelemetryRecord::new(
                    timestamp.saturating_add(300),
                    TelemetryKind::ApprovalResolved,
                    "org_demo",
                    "prod",
                    &session_id,
                )
                .with_view("orders.list")
                .with_action("order.approve")
                .with_latency_ms(
                    u64::try_from(25_usize.saturating_add(session.checked_rem(1_000).unwrap_or(0)))
                        .unwrap_or(25),
                ),
            );
        }
    }

    // Include a second workspace to exercise the built-in tenant/environment filter.
    let noise = sessions.checked_div(20).unwrap_or(0);
    for session in 0..noise {
        records.push(
            TelemetryRecord::new(
                u64::try_from(session).unwrap_or(0).saturating_mul(1_000),
                TelemetryKind::ViewOpen,
                "org_other",
                "prod",
                &format!("other-{session:06}"),
            )
            .with_view("orders.list"),
        );
    }
    records
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "seconds-to-milliseconds conversion for benchmark output"
)]
fn percentile_ms(samples: &[Duration], percentile: usize) -> f64 {
    let mut values: Vec<_> = samples.iter().map(Duration::as_secs_f64).collect();
    values.sort_by(f64::total_cmp);
    let rank = values.len().saturating_mul(percentile).div_ceil(100).max(1);
    values.get(rank.saturating_sub(1)).copied().unwrap_or(0.0) * 1_000.0
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "seconds-to-milliseconds conversion for benchmark output"
)]
fn elapsed_ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1_000.0
}

fn usize_as_f64(value: usize) -> Result<f64, Box<dyn Error>> {
    Ok(value.to_string().parse()?)
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "floating point ratios are the benchmark's emitted measurements"
)]
fn throughput_per_second(records: usize, elapsed: Duration) -> Result<f64, Box<dyn Error>> {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return Err("Parquet write elapsed time must be positive".into());
    }
    Ok(usize_as_f64(records)? / seconds)
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "floating point ratios are the benchmark's emitted measurements"
)]
fn parquet_size_metrics(
    parquet_bytes: u64,
    json_bytes: usize,
    records: usize,
) -> Result<(f64, f64), Box<dyn Error>> {
    let parquet = parquet_bytes.to_string().parse::<f64>()?;
    let json = json_bytes.to_string().parse::<f64>()?;
    let record_count = usize_as_f64(records.max(1))?;
    Ok((parquet / record_count, parquet / json.max(1.0)))
}

fn main() -> Result<(), Box<dyn Error>> {
    let sessions = sessions_from_args()?;
    let records = workload(sessions);
    let record_count = records.len();

    let conversion_started = Instant::now();
    let batch = records_to_record_batch(&records)?;
    let arrow_conversion_ms = elapsed_ms(conversion_started.elapsed());
    assert_eq!(batch.num_rows(), record_count);

    let json_bytes = serde_json::to_vec(&records)?.len();
    let directory = tempfile::tempdir()?;
    let parquet_path = directory.path().join("telemetry.parquet");
    let write_started = Instant::now();
    let written_rows = write_records_parquet(&parquet_path, &records)?;
    let parquet_write_duration = write_started.elapsed();
    let parquet_write_ms = elapsed_ms(parquet_write_duration);
    assert_eq!(written_rows, record_count);
    let parquet_bytes = std::fs::metadata(&parquet_path)?.len();

    let session = tokio::runtime::Builder::new_current_thread().build()?;
    let cold_started = Instant::now();
    let query_session = session.block_on(TelemetryQuerySession::open_parquet_dir(
        directory.path(),
        TelemetryWorkspaceScope::new("org_demo", "prod")?,
    ))?;
    let cold_open_ms = elapsed_ms(cold_started.elapsed());

    let cold_query_started = Instant::now();
    let funnel = session.block_on(query_session.view_funnel())?;
    let cold_query_ms = elapsed_ms(cold_query_started.elapsed());
    let order_funnel = funnel
        .iter()
        .find(|row| row.view_id == "orders.list")
        .ok_or_else(|| std::io::Error::other("orders funnel result is missing"))?;
    let expected_actions = i64::try_from(sessions.div_ceil(3))?;
    assert_eq!(order_funnel.opened_sessions, i64::try_from(sessions)?);
    assert_eq!(order_funnel.converted_sessions, expected_actions);
    assert_eq!(order_funnel.action_events, expected_actions);

    let expected_latency_samples = sessions.div_ceil(5).saturating_add(sessions.div_ceil(10));
    let latency = session.block_on(query_session.latency_quantiles())?;
    let measured_latency_samples: i64 = latency.iter().map(|row| row.sample_count).sum();
    assert_eq!(
        measured_latency_samples,
        i64::try_from(expected_latency_samples)?
    );
    assert!(latency.iter().all(|row| {
        row.p50_ms.is_finite()
            && row.p95_ms.is_finite()
            && row.p99_ms.is_finite()
            && row.p50_ms <= row.p95_ms
            && row.p95_ms <= row.p99_ms
    }));

    let expected_scoped_rows = sessions
        .saturating_add(sessions.div_ceil(3))
        .saturating_add(sessions.div_ceil(5))
        .saturating_add(sessions.div_ceil(10));
    let mut query_samples = Vec::with_capacity(7);
    for _ in 0..7 {
        let started = Instant::now();
        let rows = session.block_on(query_session.view_funnel())?;
        black_box(&rows);
        query_samples.push(started.elapsed());
    }
    let dau_wau = session.block_on(query_session.dau_wau())?;
    let scoped_event_count: i64 = dau_wau
        .iter()
        .filter(|row| row.window_kind == "day")
        .map(|row| row.event_count)
        .sum();
    assert_eq!(scoped_event_count, i64::try_from(expected_scoped_rows)?);

    let (parquet_bytes_per_record, parquet_to_json_ratio) =
        parquet_size_metrics(parquet_bytes, json_bytes, record_count)?;
    let output = serde_json::json!({
        "schema": "norn.olap.measure/1",
        "engine": "DataFusion",
        "workload": {
            "sessions": sessions,
            "input_records_including_other_workspace": record_count,
            "scoped_records": expected_scoped_rows,
            "scoped_view_open_sessions": sessions,
            "scoped_action_events": expected_actions,
            "scoped_latency_samples": expected_latency_samples,
            "day_buckets": dau_wau.iter().filter(|row| row.window_kind == "day").count()
        },
        "timing": {
            "arrow_conversion_ms": arrow_conversion_ms,
            "parquet_write_ms": parquet_write_ms,
            "datafusion_cold_open_ms": cold_open_ms,
            "datafusion_first_funnel_query_ms": cold_query_ms,
            "datafusion_warm_funnel_query_p50_ms": percentile_ms(&query_samples, 50),
            "datafusion_warm_funnel_query_p95_ms": percentile_ms(&query_samples, 95)
        },
        "throughput": {
            "parquet_write_records_per_s": throughput_per_second(record_count, parquet_write_duration)?,
            "parquet_write_scoped_records_per_s": throughput_per_second(expected_scoped_rows, parquet_write_duration)?
        },
        "storage": {
            "json_bytes": json_bytes,
            "parquet_bytes": parquet_bytes,
            "parquet_bytes_per_input_record": parquet_bytes_per_record,
            "parquet_to_json_ratio": parquet_to_json_ratio
        },
        "correctness": "passed"
    });
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(serde_json::to_string(&output)?.as_bytes())?;
    stdout.write_all(b"\n")?;
    Ok(())
}
