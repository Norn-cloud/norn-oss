fn dense_documents() -> Result<Vec<serde_json::Value>, Failure> {
    let mut defs = documents()?;
    for n in 0..128 {
        defs = more(&defs, n)?;
    }
    Ok(defs)
}

fn resident_snapshot(label: &str, count: usize) -> Result<(), Failure> {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup")?;
    let kib = |key: &str| -> Result<u64, Failure> {
        Ok(text
            .lines()
            .find(|line| line.starts_with(key))
            .ok_or("missing field")?
            .split_whitespace()
            .nth(1)
            .ok_or("missing size")?
            .parse()?)
    };
    println!(
        "MEM {label} {count} {} {} {} {}",
        kib("Pss:")?,
        kib("Private_Clean:")? + kib("Private_Dirty:")?,
        kib("Pss_Anon:")?,
        kib("Pss_File:")?
    );
    Ok(())
}

fn shared_pack(
    stored: &Path,
) -> Result<std::sync::Arc<norn_api::pack_registry::CompiledPack>, Failure> {
    let db = NativeEngine::open(stored, StoreOptions::default())?;
    let active = norn_cell::HostStore::read_active_definitions(&db)?.ok_or("no installed set")?;
    let pack = norn_api::pack_registry::global_pack_registry()
        .get_by_hashes(&active.receipt_sha256, &active.model_hash, &active.ddl_hash)
        .ok_or("no shared pack")?;
    println!(
        "PACK {} {} {}",
        active.canonical_set.len(),
        active.version,
        active.receipt_sha256
    );
    Ok(pack)
}

#[test]
fn same_pack_residency() -> Result<(), Failure> {
    let root = tempfile::tempdir()?;
    let defs = dense_documents()?;
    let mut cells = Vec::new();
    let mut anchor = None;
    let mut stores = Vec::new();
    for n in 0..32 {
        let path = root.path().join(format!("cell-{n}.sqlite"));
        let cell = opened(&path, &defs)?;
        let history = cell.checked_history().ok_or("no checkpoint")?;
        drop(cell);
        let pack = shared_pack(&path)?;
        assert!(std::sync::Arc::ptr_eq(
            anchor.get_or_insert_with(|| pack.clone()),
            &pack
        ));
        stores.push((path, history));
    }
    resident_snapshot("empty", 0)?;
    norn_testkit::finite::check_oracle(&stores, |(path, history)| -> Result<(), Failure> {
        let cell = woken(path, Some(history.clone()))?;
        assert_eq!(cell.checked_history().as_ref(), Some(history));
        cells.push(cell);
        resident_snapshot("live", cells.len())
    })?;
    std::hint::black_box(&cells);
    drop(cells);
    resident_snapshot("released", 0)?;
    Ok(())
}

#[inline(never)]
fn measured_cell_wake(stored: &Path, history: &CheckedHistory, head: u64) -> Result<u128, Failure> {
    let before = std::time::Instant::now();
    let cell = woken(stored, Some(history.clone()))?;
    let elapsed = before.elapsed().as_nanos();
    assert_eq!(cell.head_commit_seq(), Some(head));
    assert_eq!(cell.checked_history().as_ref(), Some(history));
    Ok(elapsed)
}

#[test]
fn history_reopen() -> Result<(), Failure> {
    use crate::cell_fixture::{put_row, writes};
    use crate::query_support::governed::{Governed, commit_on};
    let root = tempfile::tempdir()?;
    let path = root.path().join("history.sqlite");
    let defs = dense_documents()?;
    let before_writes = opened(&path, &defs)?
        .checked_history()
        .ok_or("no initial history")?;
    let anchor = shared_pack(&path)?;
    let scope = demo_scope().key();
    let mut cell = Governed::new(kept(&path)?, scope.clone(), |command| {
        command.payload.clone()
    })?;
    let initial = cell.owner().read().head_commit_seq()?;
    for i in 0..30_000_u64 {
        let row = put_row(
            "sample.Card",
            &format!("card-{i}"),
            [("label", "one".into()), ("cost", 5_i64.into())],
        );
        let batch = writes(
            scope.clone(),
            DEFAULT_LOCAL_CLOCK_MS.saturating_add(i).saturating_add(100),
            vec![row],
        );
        commit_on(&mut cell, &batch)?;
    }
    let head = cell.owner().read().head_commit_seq()?;
    assert_eq!(head, initial + 30_000);
    let history = cell.owner().checked_history()?.ok_or("no kept history")?;
    drop(cell);
    norn_testkit::finite::check_oracle(
        [
            ("empty", None),
            ("past", Some(before_writes)),
            ("current", Some(history.clone())),
        ],
        |(label, prior)| -> Result<(), Failure> {
            let before = std::time::Instant::now();
            let full = woken(&path, prior)?;
            println!("REPLAY {label} {head} {}", before.elapsed().as_nanos());
            assert_eq!(full.head_commit_seq(), Some(head));
            assert_eq!(full.checked_history().as_ref(), Some(&history));
            Ok(())
        },
    )?;
    let began = std::time::Instant::now();
    for n in 0..1500 {
        let elapsed = measured_cell_wake(&path, &history, head)?;
        println!("WAKE {n} {elapsed}");
        if n >= 30 && began.elapsed().as_secs() >= 6 {
            break;
        }
    }
    assert!(std::sync::Arc::ptr_eq(&anchor, &shared_pack(&path)?));
    Ok(())
}
