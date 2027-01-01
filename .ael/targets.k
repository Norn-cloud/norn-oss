import ael
import ael.ref
import ext.style

style.BigOBound("bigo_cold_wake") {
    title = "Cold cell wake is O(1) in history and definition size"
    statement = "Opening a cell uses a verified checkpoint head, a content-addressed shared model handle, and lazy per-type hydration so history length and definition count do not scale wake time."
    current_complexity = "O(H + D) on uncached cold opens"
    target_complexity = "O(1)"
    scale_axes = ["H", "D"]
    scaling_criterion = "100x growth in H or D increases warm-pool wake latency by at most 1.5x"
    workload_fixture = "benchmarks/performance/reads.mjs + hosted cold-wake harness"
    proof_shield = "Verus open_checkpoint refinement + sealed AdmittedWorld content-hash identity"
    status = "target"
    scope = [ref.component("cell"), ref.component("cell_rivet")]
}

style.BigOBound("bigo_action_commit") {
    title = "Single action commit scales only with touched fields"
    statement = "Evaluating rules, hashing receipts, and persisting a commit touches only accessed u16 slots and modified fields, independent of total live rows or record width."
    current_complexity = "O(F_all + JSON)"
    target_complexity = "O(|Delta_touched|)"
    scale_axes = ["R", "F", "Delta"]
    scaling_criterion = "100x growth in live rows R increases 1-field commit CPU time by at most 1.5x"
    workload_fixture = "benchmarks/performance/measure.mjs + cell_measure"
    proof_shield = "CompCert-style Verus bytecode simulation + canonical hash parity over packed deltas"
    status = "target"
    scope = [ref.component("core"), ref.component("kernel"), ref.component("cell")]
}

style.BigOBound("bigo_history_deltas") {
    title = "History storage is O(|Delta|) per edit with O(K) bounded reconstruction"
    statement = "Record history appends compact field-level binary deltas between periodic keyframes (K <= 64) instead of full JSON snapshots on every 1-field edit."
    current_complexity = "O(F_all) per edit"
    target_complexity = "O(|Delta|) write, O(K) read (K <= 64)"
    scale_axes = ["H", "F", "Delta"]
    scaling_criterion = "10x wider records increase 1-field edit DB growth by at most 1.5x"
    workload_fixture = "benchmarks/performance/measure.mjs"
    proof_shield = "Verus replay(keyframe, deltas) == full_snapshot equivalence + crash/reopen DST"
    status = "target"
    scope = [ref.component("cell"), ref.component("kernel")]
}

style.BigOBound("bigo_counts_and_aggregates") {
    title = "Counts and grouped aggregates are O(1) reads with O(|Delta|) commit maintenance"
    statement = "Reading total counts or declared grouped aggregates never scans live records; commit deltas update materialized aggregates atomically."
    current_complexity = "O(kept combinations) read, O(|Delta|) commit; a view outside the limits still reads its records"
    target_complexity = "O(1) read, O(|Delta|) commit"
    scale_axes = ["R", "Delta"]
    scaling_criterion = "100x growth in live rows R keeps grouped-total median read ratio at most 1.5x"
    workload_fixture = "benchmarks/performance/reads.mjs + totals_measure"
    proof_shield = "Verus incremental aggregate delta invariant + scope-exact disclosure law"
    status = "measured"
    scope = [ref.component("cell"), ref.component("olap")]
}

style.BigOBound("bigo_paginated_queries") {
    title = "Paginated, filtered, and sorted reads are O(P log R) with pushed-down access"
    statement = "Listing, filtering, and sorting use keyset cursors and pushed-down authz/IFC bitmasks so deep pages and 30k+ sorted queries succeed without full collection scans."
    current_complexity = "O(offset + R_unfiltered) or 413 refused"
    target_complexity = "O(P log R)"
    scale_axes = ["R", "P"]
    scaling_criterion = "100x growth in live rows R increases sorted/filtered page latency by at most 2.0x"
    workload_fixture = "benchmarks/performance/reads.mjs"
    proof_shield = "Verus query presence non-interference + indexed sort/filter equivalence property"
    status = "target"
    scope = [ref.component("cell"), ref.component("authz"), ref.component("api")]
}

style.BigOBound("bigo_incremental_apply") {
    title = "Incremental definition :apply is O(|Delta_D|) off-lock with O(1) atomic swap"
    statement = "Checking a definition change verifies only the changed closure off the cell lock inside a bounded arena, then swaps the active pointer in O(1) with zero request stall."
    current_complexity = "O(D) RAM + exclusive cell lock"
    target_complexity = "O(|Delta_D_closure|) off-lock + O(1) swap"
    scale_axes = ["D", "Delta"]
    scaling_criterion = "10x larger pack D increases 1-action incremental :apply time and peak RAM by at most 2.0x"
    workload_fixture = "benchmarks/performance/measure.mjs publish workload"
    proof_shield = "Spock concurrent :apply linearizability + receipt-bound VerificationPlan digest check"
    status = "target"
    scope = [ref.component("checker"), ref.component("cell"), ref.component("api")]
}

style.BigOBound("bigo_tenant_ram") {
    title = "Multi-tenant host RAM is O(T + D_unique) via SharedModelPool"
    statement = "Tenants sharing an identical pack share one read-only compiled Arc<CompiledWorld>, with strict byte-budgeted LRU eviction of cold cells."
    current_complexity = "O(T * D)"
    target_complexity = "O(T + D_unique)"
    scale_axes = ["T", "D"]
    scaling_criterion = "100 additional tenants on one shared pack add at most 2 MiB resident RAM per tenant"
    workload_fixture = "multi-tenant SharedModelPool RSS benchmark"
    proof_shield = "Sealed content-addressed AdmittedWorld + cross-tenant isolation property"
    status = "target"
    scope = [ref.component("cell"), ref.component("cell_rivet")]
}

style.BigOBound("bigo_search_and_olap") {
    title = "Search indexing and OLAP projections are O(|Delta_commit|) incremental"
    statement = "Commits stream typed deltas directly into one unified SearchEngine and columnar Arrow batches instead of manual reindexes or full SQLite-to-JSON-to-Arrow rebuilds."
    current_complexity = "O(R) rebuild"
    target_complexity = "O(|Delta_commit|)"
    scale_axes = ["R", "Delta"]
    scaling_criterion = "100x growth in indexed corpus increases per-commit index maintenance by at most 1.5x"
    workload_fixture = "commit-driven search + OLAP incremental benchmark"
    proof_shield = "Spock tombstone-monotonic compaction under out-of-order replay + search/OLAP parity law"
    status = "target"
    scope = [ref.component("cell"), ref.component("cell_rivet"), ref.component("olap")]
}

style.BigOBound("bigo_background_and_timers") {
    title = "Background turns are O(1) bounded and timer wakes are O(log |timers|)"
    statement = "Every background check or count yields within a strict time budget (<50 ms) and one serialized reconciler derives alarms from the indexed timer table."
    current_complexity = "Fair-share bounded turns; shadow alarm reconciliation pending"
    target_complexity = "O(1) turn (<50 ms), O(log |timers|)"
    scale_axes = ["R", "H"]
    scaling_criterion = "100x growth in store records keeps every background turn below 50 ms"
    workload_fixture = "benchmarks/performance/reads.mjs + Rivet background share harness"
    proof_shield = "Spock timer-alarm no-clobber and liveness model + fair-share budget law"
    status = "measured"
    scope = [ref.component("cell"), ref.component("cell_rivet")]
}

style.BigOBound("bigo_group_commit_fsync") {
    title = "Group-commit write coalescing amortizes fsync to O(1/B)"
    statement = "Concurrent serializable commits coalesce into a single WAL fsync batch while preserving strict durability before any caller receives a receipt."
    current_complexity = "1 fsync per write"
    target_complexity = "O(1/B) fsync amortized per write"
    scale_axes = ["B"]
    scaling_criterion = "16 concurrent writers achieve at least 8x higher durable commits/s than 1 writer while preserving durable receipt barriers"
    workload_fixture = "benchmarks/performance/live.mjs concurrent writers harness"
    proof_shield = "Spock group-commit linearizability and crash recovery model + durable receipt barrier"
    status = "target"
    scope = [ref.component("cell"), ref.component("kernel")]
}

style.PerfRoofline("kpi_cli_startup_ms") {
    title = "CLI startup wall time (median)"
    statement = "CLI startup remains near process-launch floor."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 2.281
    unit = "ms"
    target_value = "< 3 ms"
    physical_floor = "1-2 ms Linux ELF startup"
    report_path = "cli.start.wallMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Eager static initialization of unused CLI subsystems"
    proof_shield = "CLI contract suite"
    status = "measured"
    scope = [ref.component("cli")]
}

style.PerfRoofline("kpi_cli_cold_check_ms") {
    title = "Cold norn check wall time (median)"
    statement = "Cold domain compilation and admission stays fast as pack size grows."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 20.371
    unit = "ms"
    target_value = "< 15 ms"
    physical_floor = "5-10 ms parse + static admission"
    report_path = "cli.cold.wallMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Intermediate JSON sidecar emission and re-parsing between compiler and checker"
    proof_shield = "Authoring/checker conformance suite"
    status = "measured"
    scope = [ref.component("cli"), ref.component("authoring"), ref.component("checker")]
}

style.PerfRoofline("kpi_cli_admission_ms") {
    title = "Checker admission phase latency (median)"
    statement = "Single-pass typed admission avoids multi-pass JSON re-traversal."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 5.883
    unit = "ms"
    target_value = "< 4 ms"
    physical_floor = "1-3 ms O(|IR|) single-pass verification"
    report_path = "cli.cold.phasesMs.checker_admission.p50"
    direction = "lower_is_better"
    disposable_repr = "Shadow JSON pointer walks during admission"
    proof_shield = "Checker Verus and property suites"
    status = "measured"
    scope = [ref.component("checker")]
}

style.PerfRoofline("kpi_cli_warm_check_ms") {
    title = "Warm norn check wall time (median)"
    statement = "Warm cached check returns immediately on unchanged inputs."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 3.343
    unit = "ms"
    target_value = "< 3 ms"
    physical_floor = "1-2 ms hash lookup"
    report_path = "cli.warm.wallMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Redundant re-validation of unchanged cached artifacts"
    proof_shield = "Content-addressed admission cache digest verification"
    status = "measured"
    scope = [ref.component("cli"), ref.component("checker")]
}

style.PerfRoofline("kpi_live_ready_ms") {
    title = "Local serve ready milestone from spawn"
    statement = "Local server reaches ready state rapidly on startup."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 31.045
    unit = "ms"
    target_value = "< 20 ms"
    physical_floor = "5-15 ms SQLite open + listener bind"
    report_path = "live.readyMs"
    direction = "lower_is_better"
    disposable_repr = "Eager full-schema table and model hydration before first request"
    proof_shield = "Serve startup and checkpoint verification tests"
    status = "measured"
    scope = [ref.component("cli"), ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_live_first_commit_ms") {
    title = "First committed action milestone from spawn"
    statement = "Cumulative time from spawn to first durable action commit stays bounded."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 44.612
    unit = "ms"
    target_value = "< 25 ms"
    physical_floor = "10-20 ms spawn + 1 fsync"
    report_path = "live.firstCommitMs"
    direction = "lower_is_better"
    disposable_repr = "Cold JSON hydration before first write"
    proof_shield = "Loopback durable receipt check"
    status = "measured"
    scope = [ref.component("cli"), ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_live_first_read_ms") {
    title = "First object read milestone from spawn"
    statement = "Cumulative time from spawn through first commit and read stays bounded."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 46.156
    unit = "ms"
    target_value = "< 26 ms"
    physical_floor = "10-21 ms spawn + commit + read"
    report_path = "live.firstReadMs"
    direction = "lower_is_better"
    disposable_repr = "Redundant read decode overhead"
    proof_shield = "Loopback read-your-writes check"
    status = "measured"
    scope = [ref.component("cli"), ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_commit_p99_loopback") {
    title = "Single durable action commit p99 latency (loopback)"
    statement = "Packed binary rows, delta history, and flat-slot evaluation drive commit latency toward the single-fsync floor."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.5
    baseline_rev = "77bc009c78"
    baseline_num = 5.375
    unit = "ms"
    target_value = "< 1.5 ms"
    physical_floor = "0.4-1.5 ms (1 NVMe WAL fsync + ~150 us CPU)"
    report_path = "live.postMs.p99"
    direction = "lower_is_better"
    disposable_repr = "Full JSON snapshots, multi-pass JSON DOM serde, BTreeMap<String, RuntimeValue> eval"
    proof_shield = "Verus bytecode simulation + canonical hash parity + durable receipt barrier"
    status = "target"
    scope = [ref.component("core"), ref.component("kernel"), ref.component("cell")]
}

style.PerfRoofline("kpi_get_p99_loopback") {
    title = "Single object GET p99 latency (loopback)"
    statement = "Point object reads remain sub-millisecond at p99."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.5
    baseline_rev = "77bc009c78"
    baseline_num = 0.466
    unit = "ms"
    target_value = "< 0.3 ms"
    physical_floor = "0.1-0.2 ms HTTP + SQLite PK lookup"
    report_path = "live.getMs.p99"
    direction = "lower_is_better"
    disposable_repr = "Intermediate JSON DOM copy on single-record disclosure"
    proof_shield = "Disclosure non-interference suite"
    status = "measured"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_ws_write_to_update_ms") {
    title = "Loopback write-to-WebSocket page snapshot latency"
    statement = "Live subscribers observe committed writes within ~1 ms."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.5
    baseline_rev = "77bc009c78"
    baseline_num = 3.424
    unit = "ms"
    target_value = "< 1.0 ms"
    physical_floor = "0.2-0.5 ms commit broadcast"
    report_path = "live.wsWriteToUpdateMs"
    direction = "lower_is_better"
    disposable_repr = "Full page re-query and JSON snapshot serialization per subscriber"
    proof_shield = "Live subscription consistency suite"
    status = "target"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_publish_median_ms") {
    title = "16-type definition publish latency (median)"
    statement = "Typed IR and incremental checking cut small-pack publish time 10x."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 494.23
    unit = "ms"
    target_value = "< 50 ms"
    physical_floor = "5-25 ms incremental admission + atomic swap"
    report_path = "publish.publishMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Full-pack JSON re-parsing and whole-pack re-checking on each publish"
    proof_shield = "Spock concurrent :apply linearizability + VerificationPlan witness"
    status = "target"
    scope = [ref.component("checker"), ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_fork_create_ms") {
    title = "SQLite backup fork creation latency"
    statement = "What-if fork creation stays fast for rehearsal and branching."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.35
    baseline_rev = "77bc009c78"
    baseline_num = 4.710604
    unit = "ms"
    target_value = "< 2 ms"
    physical_floor = "0.5-2 ms CoW / compact snapshot clone"
    report_path = "cell.fork_create_ms"
    direction = "lower_is_better"
    disposable_repr = "Copying full bloated JSON history tables during fork creation"
    proof_shield = "Fork isolation and replay parity tests"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_page_50_in_30k_warm_ms") {
    title = "List page of 50 in 30,000 records (warm median)"
    statement = "Keyset-paginated list reads remain under 2 ms on 30k+ stores."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 2.437
    unit = "ms"
    target_value = "< 1.5 ms"
    physical_floor = "0.5-1.5 ms indexed keyset scan + framing"
    report_path = "reads.fresh.page.warmMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Per-row JSON decode during list serialization"
    proof_shield = "Keyset pagination and disclosure parity tests"
    status = "measured"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_page_50_in_30k_after_commit_ms") {
    title = "List page of 50 in 30,000 records after each commit (median)"
    statement = "Commits do not invalidate or stall subsequent list page reads."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 2.493
    unit = "ms"
    target_value = "< 1.5 ms"
    physical_floor = "0.5-1.5 ms WAL snapshot read"
    report_path = "reads.fresh.page.afterCommitMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Post-commit cache invalidation overhead"
    proof_shield = "Read-your-writes snapshot tests"
    status = "measured"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_page_50_in_30k_revised_ms") {
    title = "List page of 50 in 30,000 records after definitions change (median)"
    statement = "Definition upgrades do not degrade steady list page latency."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 2.656
    unit = "ms"
    target_value = "< 1.5 ms"
    physical_floor = "0.5-1.5 ms WAL snapshot read"
    report_path = "reads.revised.page.warmMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Post-upgrade re-check interference on reads"
    proof_shield = "Upgrade read-parity tests"
    status = "measured"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_page_eight_readers_30k") {
    title = "List page of 50 in 30,000 records under 8 concurrent readers (median)"
    statement = "Parallel MVCC read connections remove 6.3x single-lock contention."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.3
    baseline_rev = "77bc009c78"
    baseline_num = 15.243
    unit = "ms"
    target_value = "< 3.0 ms"
    physical_floor = "1.0-2.5 ms parallel WAL reader pool"
    report_path = "reads.fresh.page.eightReadersMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Single serialized SQLite connection for concurrent readers"
    proof_shield = "Spock concurrent reader/writer snapshot isolation + SQLite WAL parity tests"
    status = "target"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_filtered_page_30k") {
    title = "Filtered list page over 30,000 records (median)"
    statement = "Pushed-down predicates and indexes keep filtered queries sub-3 ms."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 11.042
    unit = "ms"
    target_value = "< 3.0 ms"
    physical_floor = "0.5-2.0 ms indexed predicate pushdown"
    report_path = "reads.fresh.filtered.warmMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Fetch-then-filter scan over JSON rows"
    proof_shield = "Verus query presence non-interference"
    status = "target"
    scope = [ref.component("cell"), ref.component("authz"), ref.component("api")]
}

style.PerfRoofline("kpi_sorted_page_30k") {
    title = "Sorted list page over 30,000 records (currently 413 refused)"
    statement = "Indexed sort and columnar projection serve sorted pages without 413 scan-bound refusals."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = -1.0
    unit = "ms"
    target_value = "< 5.0 ms"
    physical_floor = "0.5-2.0 ms indexed keyset scan"
    report_path = "reads.fresh.sorted.warmMs.p50"
    direction = "lower_is_better"
    expected_refused = True
    disposable_repr = "Unindexed full-collection in-memory sort refusal"
    proof_shield = "Verus query presence non-interference + sort-order equivalence law"
    status = "target"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_grouped_totals_30k_single") {
    title = "Grouped total over 30,000 records (1 reader median)"
    statement = "Materialized incremental grouped aggregates replace full 30k-row scans (~1000x win)."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "304360803c"
    baseline_num = 0.414
    unit = "ms"
    target_value = "< 1.0 ms"
    physical_floor = "0.1-0.5 ms O(1) indexed aggregate read"
    report_path = "reads.fresh.region.warmMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Full-table scan and per-row JSON decode during grouped view read"
    proof_shield = "Verus incremental aggregate delta equivalence + disclosure non-interference"
    status = "measured"
    scope = [ref.component("cell"), ref.component("olap")]
}

style.PerfRoofline("kpi_grouped_totals_30k_eight_readers") {
    title = "Grouped total over 30,000 records (8 concurrent readers median)"
    statement = "Incremental aggregates plus parallel MVCC reads cut 8-reader grouped totals ~4000x-8000x."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "304360803c"
    baseline_num = 1.7
    unit = "ms"
    target_value = "< 2.0 ms"
    physical_floor = "0.2-1.0 ms parallel O(1) aggregate reads"
    report_path = "reads.fresh.region.eightReadersMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Single-connection read lock + O(R) grouped scan"
    proof_shield = "Spock MVCC snapshot isolation + Verus incremental aggregate equivalence"
    status = "measured"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_first_count_30k_us") {
    title = "First count of 30,000 records"
    statement = "Initial count materialization remains bounded and fast."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.3
    baseline_rev = "77bc009c78"
    baseline_num = 98944.118
    unit = "us"
    target_value = "< 10000 us"
    physical_floor = "2-10 ms single indexed count pass"
    report_path = "totals.first_count_us"
    direction = "lower_is_better"
    disposable_repr = "Full-row decoding during initial count seeding"
    proof_shield = "Kept-count equivalence property"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_kept_total_30k_us") {
    title = "Kept total read over 30,000 records (median)"
    statement = "Materialized O(1) total count reads stay in single-digit microseconds."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.5
    baseline_rev = "77bc009c78"
    baseline_num = 7.431
    unit = "us"
    target_value = "< 10 us"
    physical_floor = "2-8 us SQLite point read"
    report_path = "totals.kept_total_us.p50"
    direction = "lower_is_better"
    disposable_repr = "Unindexed count recomputation"
    proof_shield = "Kept-count laws and scope-exact disclosure check"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_kept_count_overhead_1_us") {
    title = "Kept-count write overhead for 1 record (absolute cap)"
    statement = "Maintaining kept counts adds at most 1 ms to a 1-record write."
    kpi_group = "latency"
    gate = "abs_max"
    tolerance = 1000.0
    baseline_rev = "77bc009c78"
    baseline_num = 41.442
    unit = "us"
    target_value = "<= 1000 us"
    physical_floor = "10-50 us in-transaction integer delta"
    report_path = "totals.added_us.1"
    direction = "lower_is_better"
    disposable_repr = "Re-scanning counts on write"
    proof_shield = "totals_measure paired median difference + report.mjs budget"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_kept_count_overhead_25_us") {
    title = "Kept-count write overhead for 25 records (absolute cap)"
    statement = "Maintaining kept counts adds at most 1 ms to a 25-record batch write."
    kpi_group = "latency"
    gate = "abs_max"
    tolerance = 1000.0
    baseline_rev = "77bc009c78"
    baseline_num = 109.863
    unit = "us"
    target_value = "<= 1000 us"
    physical_floor = "20-120 us in-transaction integer deltas"
    report_path = "totals.added_us.25"
    direction = "lower_is_better"
    disposable_repr = "Per-row separate count updates outside batch delta"
    proof_shield = "totals_measure paired median difference + report.mjs budget"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_nonstop_saves_wait_30k") {
    title = "Longest subscriber wait during nonstop saves (30,000 records, 4 writers)"
    statement = "Parallel reads and lock-free fanout eliminate half-second stalls under 4 concurrent writers."
    kpi_group = "latency"
    gate = "same_cpu_ratio"
    tolerance = 0.5
    baseline_rev = "77bc009c78"
    baseline_num = 489.389
    unit = "ms"
    target_value = "< 15 ms"
    physical_floor = "2-10 ms single WAL write + async broadcast"
    report_path = "fanout.nonstopSaves.3.longestWaitMs"
    direction = "lower_is_better"
    disposable_repr = "Serialized write-lock holding readers and WS broadcast"
    proof_shield = "Spock linearizable subscription ordering + 4-writer stress test"
    status = "target"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_cold_cell_wake_hosted") {
    title = "Cold cell wake latency on 30k+ history hosted store"
    statement = "Checkpoint head validation, SharedModelPool lookup, and lazy per-type hydration cut cold wake 850x-2500x."
    kpi_group = "latency"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "pre-957"
    baseline_num = 12800.0
    unit = "ms"
    target_value = "< 15 ms (pool hit)"
    physical_floor = "1-5 ms local / 5-15 ms hosted blob RTT"
    report_path = ""
    direction = "lower_is_better"
    external_source = "hosted Rivet cold-wake harness (norn-cell-rivet)"
    disposable_repr = "Full history tail walk + full JSON definition re-parse on every wake"
    proof_shield = "Verus open_checkpoint refinement + sealed AdmittedWorld content hash"
    status = "target"
    scope = [ref.component("cell"), ref.component("cell_rivet")]
}

style.PerfRoofline("kpi_core_rule_eval") {
    title = "Pure Ring-0 Core rule evaluation throughput"
    statement = "The simple rule benchmark measures a direct integer comparison with observed reads. The baseline predates the predicate_core extraction and is the median of 31 runs of 20,000 evaluations on the recorded CPU."
    kpi_group = "throughput"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "a0735c4de7"
    baseline_num = 53311582.0
    unit = "ops/s"
    target_value = "> 20M eval/s (<= 50 ns/rule)"
    physical_floor = "The workload needs one field read, an integer comparison and an observed-read result."
    report_path = "core.simple_rule_evaluations_per_second"
    direction = "higher_is_better"
    disposable_repr = "Generic VM dispatch and materialized read sets for direct comparisons"
    proof_shield = "Verus simulation of direct integer predicates, with caller mutations and differential read checks"
    status = "measured"
    scope = [ref.component("core"), ref.component("expr"), ref.component("authz")]
}

style.PerfRoofline("kpi_checker_octagon_rate") {
    title = "Checker octagon domain throughput"
    statement = "Static octagon closure maintains high admission throughput."
    kpi_group = "throughput"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 26736.0
    unit = "ops/s"
    target_value = "> 50k domains/s"
    physical_floor = "Dense integer matrix closure in L1"
    report_path = "checker.octagon_domains_per_second"
    direction = "higher_is_better"
    disposable_repr = "Redundant map allocations during closure passes"
    proof_shield = "Checker octagon soundness laws"
    status = "measured"
    scope = [ref.component("checker")]
}

style.PerfRoofline("kpi_checker_mc_rate") {
    title = "Bounded model-checker state throughput"
    statement = "Packed bitset state hashing keeps bounded model checking fast."
    kpi_group = "throughput"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 203331.0
    unit = "ops/s"
    target_value = "> 400k states/s"
    physical_floor = "Bitset state transitions in L1"
    report_path = "checker.model_checks_per_second"
    direction = "higher_is_better"
    disposable_repr = "Heap-allocated symbolic state copies"
    proof_shield = "norn-mc packed state runtime controls"
    status = "measured"
    scope = [ref.component("model_checker")]
}

style.PerfRoofline("kpi_sequential_writes_per_sec") {
    title = "Loopback sequential durable commits/s"
    statement = "Compact binary commits reduce per-commit CPU/I/O overhead on sequential durable writes."
    kpi_group = "throughput"
    gate = "same_cpu_ratio"
    tolerance = 0.3
    baseline_rev = "77bc009c78"
    baseline_num = 524.443
    unit = "ops/s"
    target_value = "> 1500 commits/s sequential"
    physical_floor = "Single-thread NVMe WAL fsync ceiling"
    report_path = "live.writesPerSecond"
    direction = "higher_is_better"
    disposable_repr = "Per-write full JSON rewrite and redundant index updates"
    proof_shield = "Durable receipt barrier + SQLite crash/reopen DST"
    status = "target"
    scope = [ref.component("cell"), ref.component("kernel")]
}

style.PerfRoofline("kpi_sequential_reads_per_sec") {
    title = "Loopback sequential GET reads/s"
    statement = "Zero-copy point reads keep HTTP GET throughput high."
    kpi_group = "throughput"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 2327.635
    unit = "ops/s"
    target_value = "> 5000 reads/s"
    physical_floor = "Loopback HTTP framing + SQLite PK lookup"
    report_path = "live.readsPerSecond"
    direction = "higher_is_better"
    disposable_repr = "Redundant JSON DOM allocations per GET"
    proof_shield = "Disclosure non-interference suite"
    status = "measured"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_cell_commits_per_sec") {
    title = "In-process cell durable commits/s"
    statement = "Direct cell commit throughput improves with binary row and delta encoding."
    kpi_group = "throughput"
    gate = "same_cpu_ratio"
    tolerance = 0.3
    baseline_rev = "77bc009c78"
    baseline_num = 1842.216
    unit = "ops/s"
    target_value = "> 4000 commits/s"
    physical_floor = "WAL sync + compact delta write"
    report_path = "cell.commits_per_second"
    direction = "higher_is_better"
    disposable_repr = "Full JSON snapshot serialization per commit"
    proof_shield = "cell_measure + canonical hash parity"
    status = "target"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_cell_reads_per_sec") {
    title = "In-process cell reads/s"
    statement = "Direct cell reads stay above 200k reads/s."
    kpi_group = "throughput"
    gate = "same_cpu_ratio"
    tolerance = 0.25
    baseline_rev = "77bc009c78"
    baseline_num = 201551.117
    unit = "ops/s"
    target_value = "> 400k reads/s"
    physical_floor = "SQLite cached B-tree page lookup + packed decode"
    report_path = "cell.reads_per_second"
    direction = "higher_is_better"
    disposable_repr = "JSON parsing on every in-process row load"
    proof_shield = "cell_measure + lossless packed row round-trip"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_group_commit_throughput") {
    title = "Group-commit concurrent durable write throughput"
    statement = "Coalescing concurrent commits into one WAL fsync scales durable throughput 100x-500x under concurrency."
    kpi_group = "throughput"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 96.0
    unit = "ops/s"
    target_value = "10k-50k commits/s batched"
    physical_floor = "NVMe sequential WAL bandwidth"
    report_path = ""
    direction = "higher_is_better"
    external_source = "concurrent group-commit benchmark harness (425-action model)"
    disposable_repr = "Unbatched per-request fsync serialization"
    proof_shield = "Spock group-commit linearizability + crash durability DST"
    status = "target"
    scope = [ref.component("cell"), ref.component("kernel")]
}

style.PerfRoofline("kpi_publish_idle_private_16type") {
    title = "16-type definition publish pre-publish idle private memory"
    statement = "Pre-publish idle private memory stays bounded before definition churn."
    kpi_group = "memory"
    gate = "ratio"
    tolerance = 0.1
    baseline_rev = "77bc009c78"
    baseline_num = 61188.0
    unit = "KiB"
    target_value = "< 24576 KiB (24.0 MiB)"
    physical_floor = "Active compact model + SQLite cache"
    report_path = "publish.idlePrivateKiB"
    direction = "lower_is_better"
    disposable_repr = "Eager unshared AST structures allocated at startup"
    proof_shield = "report.mjs publish memory sampling"
    status = "measured"
    scope = [ref.component("cell"), ref.component("ir")]
}

style.PerfRoofline("kpi_publish_peak_private_16type") {
    title = "16-type definition publish peak private memory"
    statement = "Typed IR and bounded checker arenas cut 16-type publish peak below 48 MiB (49152 KiB)."
    kpi_group = "memory"
    gate = "ratio"
    tolerance = 0.1
    baseline_rev = "77bc009c78"
    baseline_num = 117376.0
    unit = "KiB"
    target_value = "< 49152 KiB (48.0 MiB)"
    physical_floor = "1.5-3x binary IR + bounded arena"
    report_path = "publish.peakPrivateKiB"
    direction = "lower_is_better"
    disposable_repr = "Dual live JSON/AST copies + transient JSON DOM allocations"
    proof_shield = "Verus incremental admission equivalence + report.mjs publish memory budget"
    status = "target"
    scope = [ref.component("checker"), ref.component("cell"), ref.component("ir")]
}

style.PerfRoofline("kpi_publish_settled_private_16type") {
    title = "16-type definition publish settled private memory (10 s after 10 publishes)"
    statement = "Post-publish private memory returns cleanly without retaining temporary arenas."
    kpi_group = "memory"
    gate = "ratio"
    tolerance = 0.1
    baseline_rev = "77bc009c78"
    baseline_num = 29708.0
    unit = "KiB"
    target_value = "< 16384 KiB (16.0 MiB)"
    physical_floor = "Active compact model + SQLite cache"
    report_path = "publish.settledPrivateKiB"
    direction = "lower_is_better"
    disposable_repr = "Retained obsolete definition versions and allocator fragmentation"
    proof_shield = "report.mjs 10-publish retention budget"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_publish_settled_rss_16type") {
    title = "16-type definition publish settled RSS (10 s after 10 publishes)"
    statement = "Settled RSS stays well below the 100 MiB ceiling."
    kpi_group = "memory"
    gate = "ratio"
    tolerance = 0.1
    baseline_rev = "77bc009c78"
    baseline_num = 91016.0
    unit = "KiB"
    target_value = "< 65536 KiB (64.0 MiB)"
    physical_floor = "Shared binary text + compact model + page cache"
    report_path = "publish.settledRssKiB"
    direction = "lower_is_better"
    disposable_repr = "Bloated binary text and unshared AST copies"
    proof_shield = "report.mjs 10-publish RSS budget"
    status = "measured"
    scope = [ref.component("cell"), ref.component("cli")]
}

style.PerfRoofline("kpi_live_idle_pss") {
    title = "Single-cell idle PSS memory"
    statement = "Baseline single-cell idle PSS drops as binary IR and lazy hydration replace eager JSON ASTs."
    kpi_group = "memory"
    gate = "ratio"
    tolerance = 0.1
    baseline_rev = "77bc009c78"
    baseline_num = 56943.0
    unit = "KiB"
    target_value = "< 24576 KiB (24.0 MiB)"
    physical_floor = "Shared code pages + SQLite cache + compact cell state"
    report_path = "live.idle.pssKiB"
    direction = "lower_is_better"
    disposable_repr = "Eager full-model AST hydration and duplicate parser structures"
    proof_shield = "Loopback PSS sampling"
    status = "target"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_live_active_pss") {
    title = "Single-cell active PSS memory during workload"
    statement = "Active PSS stays tightly bounded above idle PSS with arena-scoped allocations."
    kpi_group = "memory"
    gate = "ratio"
    tolerance = 0.1
    baseline_rev = "77bc009c78"
    baseline_num = 64398.0
    unit = "KiB"
    target_value = "< 32768 KiB (32.0 MiB)"
    physical_floor = "Idle PSS + bounded working buffers"
    report_path = "live.active.pssKiB"
    direction = "lower_is_better"
    disposable_repr = "Per-request heap allocations and cloned value maps"
    proof_shield = "Loopback PSS sampling"
    status = "measured"
    scope = [ref.component("cell"), ref.component("api")]
}

style.PerfRoofline("kpi_apply_peak_ram_10mib") {
    title = "Enterprise 10 MiB pack :apply peak RSS"
    statement = "Binary AdmittedWorld, streaming bump arenas, and incremental closure checks cut 10 MiB :apply peak ~30x-55x."
    kpi_group = "memory"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 1715.0
    unit = "MiB"
    target_value = "< 60 MiB"
    physical_floor = "1.5-3x binary IR + bounded checker arena"
    report_path = ""
    direction = "lower_is_better"
    external_source = "10 MiB enterprise-pack :apply memory benchmark"
    disposable_repr = "Dual 10 MiB JSON ASTs + monolithic whole-pack checker graph"
    proof_shield = "Verus incremental admission equivalence + off-lock atomic swap"
    status = "target"
    scope = [ref.component("checker"), ref.component("cell"), ref.component("ir")]
}

style.PerfRoofline("kpi_incremental_tenant_ram") {
    title = "Incremental resident RAM per additional tenant on shared pack"
    statement = "Process-wide SharedModelPool shares compiled definitions across tenants."
    kpi_group = "memory"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 100.0
    unit = "MiB"
    target_value = "< 2 MiB per additional tenant"
    physical_floor = "Per-tenant SQLite handle + bounded LRU cache"
    report_path = ""
    direction = "lower_is_better"
    external_source = "multi-tenant SharedModelPool RSS benchmark (norn-cell-rivet)"
    disposable_repr = "Per-tenant duplicated definition ASTs and policy engines"
    proof_shield = "Immutable content-addressed Arc<CompiledWorld> + tenant isolation tests"
    status = "target"
    scope = [ref.component("cell"), ref.component("cell_rivet")]
}

style.PerfRoofline("kpi_sqlite_growth_per_commit") {
    title = "SQLite database storage growth per commit"
    statement = "Packing history, journal, receipt, markings, versions, action rows, and sight cuts DB growth ~5x-10x (measured 3,793-3,936 B/commit spans 6 tables, not just the record history). Ceilings for the layout that keeps one log entry per commit, the whole file per save of an action, creates and edits mixed: 2,600 B narrow records, 5,500 B wide records, 5,550 B purchase requests."
    kpi_group = "storage"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 3936.0
    unit = "B"
    target_value = "<= 800 B/commit (stretch <= 400 B)"
    physical_floor = "200-550 B (coalesced binary commit frame + 32B hash + live-state projection)"
    report_path = "live.usedBytesPerCommit"
    direction = "lower_is_better"
    disposable_repr = "Values repeated across journal, receipt, markings, action rows and sight + 64B hex hashes"
    proof_shield = "Verus lossless binary round-trip + canonical hash parity + delta replay equivalence"
    status = "target"
    scope = [ref.component("cell"), ref.component("canonical")]
}

style.PerfRoofline("kpi_write_io_amplification") {
    title = "OS process write I/O bytes per 128 commits (write amplification)"
    statement = "Collapsing redundant B-tree index writes and grouping durable commits slashes OS write amplification 30x+; single 1-by-1 durable WAL frames have a 4,120 B SQLite physical floor per commit at 4 KiB pages."
    kpi_group = "storage"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 15040512.0
    unit = "B"
    target_value = "< 524288 B / 128 grouped commits (1-by-1 durable WAL floor ~528 KB)"
    physical_floor = "4,120 B/commit unbatched 4 KiB WAL floor; < 4 KiB/commit amortized when grouped"
    report_path = "live.writePhaseIO.write_bytes"
    direction = "lower_is_better"
    disposable_repr = "Index pages of six tables written per save + unbatched WAL syncs"
    proof_shield = "SQLite WAL crash/reopen DST + lossless state/history replay equivalence"
    status = "target"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_fork_bytes") {
    title = "SQLite backup fork disk size"
    statement = "Compact binary storage shrinks fork size proportionally to DB size."
    kpi_group = "storage"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 4337664.0
    unit = "B"
    target_value = "< 524288 B"
    physical_floor = "Compact binary state + delta log size"
    report_path = "cell.fork_bytes"
    direction = "lower_is_better"
    disposable_repr = "Full JSON snapshots copied into forked SQLite files"
    proof_shield = "cell_measure + fork replay parity"
    status = "measured"
    scope = [ref.component("cell")]
}

style.PerfRoofline("kpi_http_definitions_payload") {
    title = "HTTP definitions response payload bytes"
    statement = "Leaner compiled definitions shrink HTTP metadata payloads."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 5063.0
    unit = "B"
    target_value = "< 3000 B"
    physical_floor = "Minimal typed client contract"
    report_path = "live.payloadBytes.definitions"
    direction = "lower_is_better"
    disposable_repr = "Redundant unused rule metadata in client definition payloads"
    proof_shield = "report.mjs payload budget + OpenAPI contract tests"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_http_post_payload") {
    title = "HTTP action POST response payload bytes"
    statement = "Action commit responses stay minimal and deterministic."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 131.0
    unit = "B"
    target_value = "<= 131 B"
    physical_floor = "Receipt id + version + compact status"
    report_path = "live.payloadBytes.post"
    direction = "lower_is_better"
    disposable_repr = "Verbose action response envelopes"
    proof_shield = "report.mjs payload budget"
    status = "measured"
    scope = [ref.component("api")]
}

style.PerfRoofline("kpi_http_get_payload") {
    title = "HTTP single object GET payload bytes"
    statement = "Object GET responses stay compact."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 140.0
    unit = "B"
    target_value = "<= 140 B"
    physical_floor = "Object id + version + disclosed fields"
    report_path = "live.payloadBytes.get"
    direction = "lower_is_better"
    disposable_repr = "Redundant metadata fields in GET responses"
    proof_shield = "report.mjs payload budget"
    status = "measured"
    scope = [ref.component("api")]
}

style.PerfRoofline("kpi_http_list_payload") {
    title = "HTTP 50-record list response payload bytes"
    statement = "Compact field framing and optional columnar/zstd wire keep list bodies small."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "bb5b1bdbf1"
    baseline_num = 7390.0
    unit = "B"
    target_value = "< 4000 B"
    physical_floor = "50 records x compact wire fields"
    report_path = "live.payloadBytes.list"
    direction = "lower_is_better"
    disposable_repr = "Repeated key names across 50 JSON objects"
    proof_shield = "report.mjs payload budget + SDK contract tests"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_ws_page_change_bandwidth") {
    title = "WebSocket page-change payload bytes for norn.live.v1 clients"
    statement = "norn.live.v1 clients get the whole 50-row page after an insert; norn.live.v2 clients get only the new row, tracked by live.payloadBytes.wsInsert."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "bb5b1bdbf1"
    baseline_num = 7486.0
    unit = "B"
    target_value = "<= 8100 B, kept for older clients"
    physical_floor = "50 full records, as norn.live.v1 defines them"
    report_path = "live.payloadBytes.wsChange"
    direction = "lower_is_better"
    disposable_repr = "None while norn.live.v1 stays supported"
    proof_shield = "report.mjs payload budget"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_ws_insert_bandwidth") {
    title = "WebSocket payload bytes for a new row in norn.live.v2"
    statement = "A new row reaches norn.live.v2 clients as one row and its position, compressed per message."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "bb5b1bdbf1"
    baseline_num = 326.0
    unit = "B"
    target_value = "<= 400 B (stretch <= 256 B)"
    physical_floor = "80-200 B compact row (id, fields, position)"
    report_path = "live.payloadBytes.wsInsert"
    direction = "lower_is_better"
    disposable_repr = "Field names and links repeated in each row"
    proof_shield = "Changes rebuild the full answer law + report.mjs payload budget"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_ws_single_row_payload") {
    title = "WebSocket single-row subscription payload bytes"
    statement = "Single-row WebSocket push frames stay minimal."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 232.0
    unit = "B"
    target_value = "<= 160 B"
    physical_floor = "80-140 B compact row delta"
    report_path = "live.payloadBytes.wsSingle"
    direction = "lower_is_better"
    disposable_repr = "Verbose JSON wrapper around row updates"
    proof_shield = "report.mjs payload budget"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_crowd_500_same_page_frame_bytes") {
    title = "500 live subscribers same-page update frame bytes (default norn.live.v2 delta)"
    statement = "A changed row reaches every norn.live.v2 follower of the same page as one small frame."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "bb5b1bdbf1"
    baseline_num = 238.0
    unit = "B"
    target_value = "<= 160 B"
    physical_floor = "80-160 B shared compact delta frame"
    report_path = "crowd.samePage.0.frameBytes"
    direction = "lower_is_better"
    disposable_repr = "Verbose field names and envelope overhead in norn.live.v2 JSON delta frames"
    proof_shield = "report.mjs crowd frame budget"
    status = "measured"
    scope = [ref.component("api"), ref.component("cell_rivet")]
}

style.PerfRoofline("kpi_crowd_500_page_per_person_frame_bytes") {
    title = "500 live subscribers page-per-person update frame bytes (default norn.live.v2 delta)"
    statement = "A changed row reaches followers with their own page as one small norn.live.v2 frame."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "bb5b1bdbf1"
    baseline_num = 238.0
    unit = "B"
    target_value = "<= 160 B"
    physical_floor = "80-160 B compact delta frame"
    report_path = "crowd.pagePerPerson.0.frameBytes"
    direction = "lower_is_better"
    disposable_repr = "Verbose field names and envelope overhead in norn.live.v2 JSON delta frames"
    proof_shield = "report.mjs crowd frame budget"
    status = "measured"
    scope = [ref.component("api"), ref.component("cell_rivet")]
}

style.PerfRoofline("kpi_crowd_500_own_record_frame_bytes") {
    title = "500 live subscribers own-record update frame bytes"
    statement = "Single-record fanout frames stay compact."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.01
    baseline_rev = "77bc009c78"
    baseline_num = 238.0
    unit = "B"
    target_value = "< 160 B"
    physical_floor = "80-140 B compact delta frame"
    report_path = "crowd.ownRecord.0.frameBytes"
    direction = "lower_is_better"
    disposable_repr = "Verbose JSON wrapper around row updates"
    proof_shield = "report.mjs crowd frame budget"
    status = "measured"
    scope = [ref.component("api"), ref.component("cell_rivet")]
}

style.PerfRoofline("kpi_crowd_500_same_page_p99") {
    title = "500 live subscribers same-page fanout latency (p99)"
    statement = "Shared pre-encoded delta frames keep 500-subscriber same-page fanout under 5 ms."
    kpi_group = "network_bandwidth"
    gate = "same_cpu_ratio"
    tolerance = 0.5
    baseline_rev = "77bc009c78"
    baseline_num = 15.486
    unit = "ms"
    target_value = "< 5.0 ms p99"
    physical_floor = "1-3 ms non-blocking write of one shared buffer"
    report_path = "crowd.samePage.0.lastUpdateMs.p99"
    direction = "lower_is_better"
    disposable_repr = "Per-subscriber JSON re-serialization"
    proof_shield = "Per-scope disclosure non-interference + 500-sub live crowd test"
    status = "target"
    scope = [ref.component("api"), ref.component("cell_rivet")]
}

style.PerfRoofline("kpi_crowd_500_page_per_person_p99") {
    title = "500 live subscribers page-per-person fanout latency (p99)"
    statement = "Profiling and eliminating per-subscriber list-read and encoding overhead cuts 500-sub scoped fanout ~10x (read-bound hypothesis to be profiled in-process)."
    kpi_group = "network_bandwidth"
    gate = "same_cpu_ratio"
    tolerance = 0.5
    baseline_rev = "77bc009c78"
    baseline_num = 102.497
    unit = "ms"
    target_value = "< 10.0 ms p99"
    physical_floor = "2-8 ms delta-scoped read + shared frame write"
    report_path = "crowd.pagePerPerson.0.lastUpdateMs.p99"
    direction = "lower_is_better"
    disposable_repr = "Per-subscriber list-read and JSON encoding overhead (read-bound hypothesis under profile)"
    proof_shield = "Per-scope disclosure non-interference + 500-sub live crowd test"
    status = "target"
    scope = [ref.component("api"), ref.component("cell_rivet")]
}

style.PerfRoofline("kpi_slow_link_bytes_per_write") {
    title = "Slow-link mobile wire bytes per write (350 ms one-way / 700 ms RTT, 300 kbps, 5% loss)"
    statement = "One write costs a slow mobile link one small compressed frame."
    kpi_group = "network_bandwidth"
    gate = "ratio"
    tolerance = 0.05
    baseline_rev = "bb5b1bdbf1"
    baseline_num = 236.1
    unit = "B"
    target_value = "<= 160 B/write text estimate (stretch < 120 B binary)"
    physical_floor = "80-120 B binary delta frame / ~155-160 B compact JSON delta"
    report_path = "slowLink.bytesPerWrite"
    direction = "lower_is_better"
    disposable_repr = "Verbose JSON write/update envelopes over slow mobile links"
    proof_shield = "Live tc-netem slow-link benchmark + report.mjs slow-link budget"
    status = "target"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_slow_link_snapshots") {
    title = "Slow-link full snapshot resends during 60s stream"
    statement = "Delta streaming avoids unnecessary full-page snapshot resends."
    kpi_group = "network_bandwidth"
    gate = "exact"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 1.0
    unit = "count"
    target_value = "1 initial snapshot only"
    physical_floor = "1 initial bootstrap snapshot"
    report_path = "slowLink.messages.snapshot"
    direction = "lower_is_better"
    disposable_repr = "Full-snapshot fallbacks on incremental updates"
    proof_shield = "Live tc-netem slow-link benchmark"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_slow_link_first_answer_ms") {
    title = "Slow-link mobile first answer latency (observational under 5% loss)"
    statement = "Removing one connect round trip drives cold-connection first answer toward the 2-RTT 1,400 ms physical floor (350 ms each way = 700 ms RTT)."
    kpi_group = "network_bandwidth"
    gate = "observe"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 2169.3
    unit = "ms"
    target_value = "<= 1500 ms (2-RTT cold floor = 1400 ms)"
    physical_floor = "1400 ms (2 RTT x 700 ms on 350 ms one-way netem link)"
    report_path = "slowLink.firstAnswerMs"
    direction = "lower_is_better"
    disposable_repr = "Extra connect/subscribe bootstrap round trip on cold WebSocket open"
    proof_shield = "Live tc-netem slow-link benchmark"
    status = "target"
    scope = [ref.component("api"), ref.component("client_sdk"), ref.component("studio")]
}

style.PerfRoofline("kpi_slow_link_update_ms") {
    title = "Slow-link write-to-update median latency (observational under 5% loss)"
    statement = "One-way update propagation tracks the 350 ms link delay floor."
    kpi_group = "network_bandwidth"
    gate = "observe"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 372.1
    unit = "ms"
    target_value = "< 365 ms"
    physical_floor = "350 ms one-way netem delay"
    report_path = "slowLink.updateMs.p50"
    direction = "lower_is_better"
    disposable_repr = "Server-side fanout queuing delay"
    proof_shield = "Live tc-netem slow-link benchmark"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_slow_link_settled_ms") {
    title = "Slow-link catch-up settle latency after last write (observational under 5% loss)"
    statement = "Client catches up within one link delay after the final write."
    kpi_group = "network_bandwidth"
    gate = "observe"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 372.7
    unit = "ms"
    target_value = "< 370 ms"
    physical_floor = "350 ms one-way netem delay"
    report_path = "slowLink.settledMs"
    direction = "lower_is_better"
    disposable_repr = "Trailing snapshot resend bursts"
    proof_shield = "Live tc-netem slow-link benchmark"
    status = "measured"
    scope = [ref.component("api"), ref.component("client_sdk")]
}

style.PerfRoofline("kpi_apply_wire_delta") {
    title = "Incremental definition :apply wire payload"
    statement = "Content-addressed chunked IR transfers only changed chunks instead of resending full 5-10 MiB packs."
    kpi_group = "network_bandwidth"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 10485760.0
    unit = "B"
    target_value = "< 65536 B (64 KiB CAS delta)"
    physical_floor = "Compressed diff of changed entities/actions (5-30 KiB)"
    report_path = ""
    direction = "lower_is_better"
    external_source = "CAS delta definition transport benchmark (#938)"
    disposable_repr = "Monolithic full-pack JSON upload on single-action edits"
    proof_shield = "Content-addressed SHA-256 chunk verification + receipt binding"
    status = "target"
    scope = [ref.component("ir"), ref.component("api"), ref.component("cli")]
}

style.PerfRoofline("kpi_native_binary_sizes") {
    title = "Release binary sizes (measured: 86.0 MB CLI, 123.6 MB Rivet)"
    statement = "Real measured release binaries are 86.0 MB CLI and 123.6 MB Rivet (over its 120 MB guard ceiling, including 31.9 MB of symbols; 220/120 MB were guard ceilings). Stripping symbols, cutting retired surfaces, and tightening release profiles shrinks both."
    kpi_group = "bundle_size"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "7b53091125"
    baseline_num = 123.6
    unit = "MB"
    target_value = "< 45 MB CLI / < 35 MB Rivet (from real 86.0 / 123.6 MB)"
    physical_floor = "15-30 MB stripped Rust + SQLite + Arrow core"
    report_path = ""
    direction = "lower_is_better"
    external_source = "crates/norn-skeleton-guard/src/ci/size_budget/budgets.rs + release binary measurement"
    disposable_repr = "Unstripped Rivet symbols (31.9 MB), retired legacy surfaces, duplicate engines, and unsplit optional deps"
    proof_shield = "size_budget guard ratcheted down to real sizes + CLI/Rivet contract tests"
    status = "target"
    scope = [ref.component("cli"), ref.component("cell_rivet"), ref.component("guard")]
}

style.PerfRoofline("kpi_wasm_bundle_sizes") {
    title = "Browser WASM bundle sizes (guard ceilings 20 MB checker / 12 MB cell; real sizes being measured)"
    statement = "20 MB checker and 12 MB cell are guard ceilings; real measured release sizes replace them once measured. First-class typed IR, stripped serde bloat, and retiring duplicate WASM paths shrink real bundles."
    kpi_group = "bundle_size"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 20.0
    unit = "MB"
    target_value = "< 1.5 MB checker gz / < 800 KB cell gz"
    physical_floor = "300-900 KB gzipped Rust core + wasm-opt"
    report_path = ""
    direction = "lower_is_better"
    external_source = "crates/norn-skeleton-guard/src/ci/size_budget/budgets.rs + release WASM measurement"
    disposable_repr = "Duplicate WASM commit paths + raw JSON sidecar parsers + unused formatters"
    proof_shield = "Native-to-WASM parity suite + size_budget guard ratchet"
    status = "target"
    scope = [ref.component("checker_wasm"), ref.component("cell_wasm"), ref.component("guard")]
}

style.PerfRoofline("kpi_studio_render_and_cls") {
    title = "Studio UI builder publish journey latency and cash-count layout stability (CLS)"
    statement = "Dec 26 sweep measured 2,352 ms builder publish journey (16,921 ms was an old limit) and 0.255 cash-count CLS (regressed from 0.19). Serving labels via /v1/labels with ETag and fixing cash-count layout shift drives both down."
    kpi_group = "ui_render"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "2026-12-26"
    baseline_num = 2352.0
    unit = "ms"
    target_value = "< 1500 ms builder publish, <= 0.05 CLS (target 0.00)"
    physical_floor = "1-2 render frames (16-32 ms) + single publish round-trip"
    report_path = ""
    direction = "lower_is_better"
    external_source = "apps/studio/sweep-budget.json"
    disposable_repr = "Offline exact-strings fallback tables + cash-count layout shift + publish latency overhead"
    proof_shield = "Studio sweep-budget and screen-states CI gates"
    status = "target"
    scope = [ref.component("studio")]
}

style.PerfRoofline("kpi_pr_ci_wall_clock") {
    title = "Incremental PR CI wall-clock time"
    statement = "Sharded native-tests/studio, fixed native-aux cache, off-main CLI releases (#950), and mbx-cached runtime controls (#953)."
    kpi_group = "ci_speed"
    gate = "external"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 1544.0
    unit = "s"
    target_value = "< 300 s (5 min) warm PR CI"
    physical_floor = "180-240 s warm Rust incremental link + tests + cached proofs"
    report_path = ""
    direction = "lower_is_better"
    external_source = ".github/workflows/ci.yml (measured via performance.json ci.wallSeconds)"
    disposable_repr = "Cold native-aux builds, unsharded tests, cold runtime controls, blocking CLI releases"
    proof_shield = "Exact nextest/studio reconciliation + untouched runtime/formal mutant-kill gates"
    status = "measured"
    scope = [ref.component("engine_ci"), ref.component("guard")]
}

style.LoopClosure("loop_r1_admitted_world") {
    title = "R1: First-class typed v2 IR and single checker-emitted sealed AdmittedWorld"
    statement = "Promote v2 domain extensions into typed norn-ir structs and make checker-emitted AdmittedWorld the sole input to kernel, API, Rivet, codegen, and ownership enforcement."
    loops = ["L00", "L01", "L03", "L04", "L07", "L09", "L10", "L11"]
    target_properties = [
        "Single typed IR representation without shadow JSON sidecar re-parsing across checker, kernel, API, WASM, and Rivet",
        "One unified codegen and OpenAPI contract for v2 actions and typed views",
        "Consistent marking, confidentiality, authority, view-join, and ownership semantics emitted once by norn-checker"
    ]
    sealed_witness = "AdmittedWorld (private constructor emitted solely by norn-checker)"
    verus_obligation = "MaskPolicy strength monotonicity, label default soundness, grant-hierarchy lattice, and ownership preservation"
    spock_obligation = "AdmittedWorld version pinning across concurrent reads and commits"
    negative_controls = [
        "Compile-fail check refusing AdmittedWorld construction outside norn-checker",
        "Glue mutant verifying ownership and authority policies apply uniformly across all commit entrypoints"
    ]
    wave = "wave_1"
    status = "target"
    scope = [ref.component("authoring"), ref.component("ir"), ref.component("checker"), ref.component("kernel"), ref.component("api"), ref.component("client_sdk")]
}

style.LoopClosure("loop_r2_verification_plan") {
    title = "R2: Mandatory receipt-bound VerificationPlan (zero silent drops)"
    statement = "Bind an exhaustive VerificationPlan into every install receipt so every declared law, claim, reveal, and separation-of-duties obligation is explicitly proved, bounded, residual, or unavailable."
    loops = ["L00", "L03", "L04", "L09", "L11"]
    target_properties = [
        "Exhaustive VerificationPlan enum (Proved | Bounded | Residual | Unavailable) with zero silent None drops",
        "Install admission verifies receipt-bound VerificationPlan digest and enforces runtime checks for all non-Proved entries",
        "Every active checker obligation has a verified production caller; obsolete stubs are retired"
    ]
    sealed_witness = "VerificationPlan (digest-bound into install receipt and re-verified on install)"
    verus_obligation = "Exhaustive obligation coverage mapping every declared rule to a verified or runtime-enforced plan entry"
    spock_obligation = "Install admission refuses missing or mismatched VerificationPlan digests"
    negative_controls = [
        "Mutant converting bounded or budget-exceeded model-check verdict to clean admission must fail",
        "Mutant omitting a declared obligation from VerificationPlan must fail admission"
    ]
    wave = "wave_2"
    status = "target"
    scope = [ref.component("checker"), ref.component("model_checker"), ref.component("kernel"), ref.component("cli"), ref.component("assurance")]
}

style.LoopClosure("loop_r3_resolve_call") {
    title = "R3: Single pre-binding resolve_call kernel and tombstone-preserving snapshots"
    statement = "Route native commit, preflight, WASM decider, and CAS recovery through one resolve_call backed by Verus-checked replay semantics, tombstone-preserving snapshots, and unified approval checks."
    loops = ["L02", "L04", "L06"]
    target_properties = [
        "Single pre-binding resolve_call entrypoint shared across native commit, preflight, WASM decider, and CAS retry",
        "Tombstone-preserving snapshots across native and WASM with receipt-versioned replay disclosure",
        "Single canonical WASM commit path with native-to-WASM parity"
    ]
    sealed_witness = "ResolvedCall (private constructor produced solely by resolve_call before binding)"
    verus_obligation = "resolve_call and replay idempotency, conflict, retry-after-delete, and tombstone snapshot preservation"
    spock_obligation = "Concurrent CAS, duplicate replay, delete-then-retry, crash/reopen, and native-vs-WASM parity"
    negative_controls = [
        "Mutant dropping recorded replay slot before replay decision must fail runtime control",
        "Mutant dropping tombstones during snapshot serialization must fail parity control"
    ]
    wave = "wave_1"
    status = "target"
    scope = [ref.component("kernel"), ref.component("cell"), ref.component("cell_wasm"), ref.component("api")]
}

style.LoopClosure("loop_r4_cell_host_driver") {
    title = "R4: Unified CellHostDriver, authoritative timers, single SearchEngine, and streaming OLAP (fused with B4)"
    statement = "Drive timers, search indexing, lake manifests, pseudonym secret wiring, and project assembly from one commit-log-driven driver across CLI, native serve, and Rivet."
    loops = ["L05", "L07", "L08", "L12"]
    target_properties = [
        "One serialized alarm reconciler derived from _norn_timer and _norn_due_retry across CLI serve and Rivet",
        "One commit-driven SearchEngine with tombstone-monotonic compaction mounted across native, Rivet, and CLI",
        "Unified norn.lake.manifest/1 schema over object-store DisaggregatedBlobStore with streaming OLAP deltas",
        "Shared ProjectBundle assembly and production pseudonym-secret wiring across serve and Rivet"
    ]
    sealed_witness = "ReconciledAlarm and ProjectBundle (sealed assembly and alarm derivation witnesses)"
    verus_obligation = "Timer next-due monotonicity and tombstone-preserving compaction invariant"
    spock_obligation = "Crash/restart/concurrent-wake alarm no-clobber and liveness; out-of-order replay search tombstone monotonicity"
    negative_controls = [
        "Mutant clobbering an earlier timer alarm during concurrent wake must fail Spock/runtime control",
        "Mutant resurrecting deleted records during search compaction must fail runtime control"
    ]
    wave = "wave_3"
    status = "target"
    scope = [ref.component("cell"), ref.component("cell_rivet"), ref.component("olap"), ref.component("api"), ref.component("cli"), ref.component("reconcile")]
}

style.LoopClosure("loop_r5_evolution_coordinator") {
    title = "R5: Lock-free EvolutionCoordinator for upgrades, narrowing, what-if forks, and pending work (fused with B6)"
    statement = "Rehearse every definition upgrade off-lock in an ephemeral fork with full multi-world law validation and pending timer/outbox/approval reconciliation before O(1) atomic swap."
    loops = ["L00", "L03", "L05", "L06"]
    target_properties = [
        "Off-lock definition preflight and fork rehearsal with O(1) atomic version swap (zero request stall)",
        "Unbounded multi-world law verification and explicit reconciliation of pending timers, outbox items, and approvals",
        "Unified bitemporal (world, tx_cutoff, valid_at) query and fork rehearsal API"
    ]
    sealed_witness = "EvolutionPlan (sealed off-lock rehearsal witness required for atomic definition swap)"
    verus_obligation = "Upgrade narrowing soundness and multi-world law preservation"
    spock_obligation = "Lock-free :apply linearizability with concurrent commits, pending timers, outbox items, and approvals"
    negative_controls = [
        "Mutant skipping pending timer/outbox reconciliation before swap must fail control",
        "Mutant truncating multi-world law scan during preflight must fail control"
    ]
    wave = "wave_2"
    status = "target"
    scope = [ref.component("checker"), ref.component("cell"), ref.component("api")]
}

style.LoopClosure("loop_r6_perform_egress_owa") {
    title = "R6: Ring-0 perform egress IFC, total receipt intake, and OWA Claim->review->Fact closure"
    statement = "Connect external perform effects, egress IFC policies, non-blocking per-key outbox queues, and OWA endorsement so untrusted receipts promote to facts only through digest-bound review."
    loops = ["L00", "L03", "L04", "L11"]
    target_properties = [
        "Execution-profile egress policy reusing LabelCatalog with static IFC validation over inputs and properties",
        "Authenticated receipt intake with total outcomes (Success | Failed | TimedOut | Unknown), per-key queues, and RetryCeiling",
        "Typed receipt -> OWA Claim -> digest-bound review/Endorse -> Fact promotion"
    ]
    sealed_witness = "EgressCheckedPerform and EndorsedClaim (sealed witnesses preventing untrusted direct fact writes)"
    verus_obligation = "Egress IFC non-interference and OWA endorsement digest binding"
    spock_obligation = "Per-key progress under OutcomeUnknown, stale-generation reschedule, RetryCeiling termination, and Claim->review->Fact promotion"
    negative_controls = [
        "Mutant allowing restricted-marking payload to egress to public profile must fail",
        "Mutant promoting unreviewed external receipt directly as Trusted Fact must fail"
    ]
    wave = "wave_3"
    status = "target"
    scope = [ref.component("kernel"), ref.component("checker"), ref.component("cell"), ref.component("api")]
}

style.LoopClosure("loop_r7_label_catalog_authority") {
    title = "R7: LabelCatalogRoot as sole display authority for Studio and refusals"
    statement = "Validate all LabelTarget kinds at admission, enforce deterministic BCP-47 script fallback, honor ETag caching across native and Rivet, and serve Studio and refusals strictly via /v1/labels."
    loops = ["L01", "L03", "L10"]
    target_properties = [
        "All 9 LabelTarget kinds validated against declared targets at admission",
        "Deterministic BCP-47 script fallback (e.g. zh-Hant-TW -> zh-Hant)",
        "Studio screens and refusals localized strictly through /v1/labels with ETag parity on native and Rivet"
    ]
    sealed_witness = "CheckedLabelCatalog (emitted only when all LabelTarget kinds pass admission)"
    verus_obligation = "BCP-47 fallback determinism and total target-coverage completeness"
    spock_obligation = "ETag cache invalidation parity across definition upgrades on native and Rivet"
    negative_controls = [
        "Mutant skipping any LabelTarget kind at admission must fail",
        "Mutant dropping script subtag during BCP-47 fallback must fail"
    ]
    wave = "wave_3"
    status = "target"
    scope = [ref.component("checker"), ref.component("api"), ref.component("cell_rivet"), ref.component("studio")]
}
