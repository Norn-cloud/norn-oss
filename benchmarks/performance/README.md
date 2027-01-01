# Performance measurements

The Performance workflow runs nightly and on manual dispatch. It runs on a pull request only while it has the `run-perf` label, so add the label when you change this harness. The CLI release workflow also samples each built archive in parallel with publishing. Download the `performance-<commit>` artifacts within 90 days. Compare reports from the same runner class and sample size with

```sh
bun benchmarks/performance/report.mjs summary before/performance.json after/performance.json
```

For a standalone Linux sample, run `bun benchmarks/performance/measure.mjs /path/to/norn 128` at the repository root. It opens a temporary loopback store, checks receipt replay and every row, and waits for both list and object subscription updates. It prints JSON and removes the store. No external cell or credentials are needed.

- The nine cold checks bypass the compiler cache. Warm checks follow one priming invocation. Neither clears the OS page cache. Spawn high water can include the launcher. Use the live process PSS for shared-page accounting.
- Startup milestones are cumulative from spawn, including the preceding requests. Sequential rates include the client, response decoding and local compression. The write loop excludes the first commit and replay. SQLite used growth excludes free pages. Process I/O includes journal and checkpoint traffic. WAL length is reusable space.
- WebSocket sizes count JSON bodies before framing. Latency covers one insert into a page of 50 records and a separate object subscription on the same connection. Gzip sizes are estimates. No WAN behavior is inferred.
- The four release examples (`core_measure`, `checker_measure`, `cell_measure`, and `totals_measure`) separate prepared Core evaluation, octagon closure and bounded state exploration, durable empty-object commits and SQLite backup forks, and kept-count totals. Peak RSS includes each example's input generation and checks.
- The publish sample starts a second store on the foundation pack with 16 object types and 32 actions, publishes a changed definition ten times with one action after each, then waits 10 seconds. Private memory is anonymous memory: it leaves out program pages, which engines of the same build share. Resident memory includes them. The highest private value comes from a sample every 5 ms while publishing, so a shorter spike can be missed. The budget fails above 160 MiB private in any of those samples, 48 MiB private after the wait or 100 MiB resident after the wait.
- `live.mjs <norn> <writes> --split` runs the engine under `strace` and splits each write at its disk sync. Tracing adds time, so compare totals from the run without it.
- `live.mjs <norn> <writes> --crowd` samples 500 live subscriptions on their own, after every smaller case. A failure there fails the job and still keeps the other results.
- `reads.mjs` fills a store with 30,000 invented records and reads list pages, filtered and sorted pages and grouped totals, before and after a definitions change. `totals_measure` compares the same writes with and without kept counts, on durable commits with the count saved each time.
- The median list page and kept total must stay within 5 ms, and kept counts may add at most 1 ms to the median write of 1 or 25 records. Filtered pages, sorted pages, grouped totals and the first count are recorded without a limit. All other time samples are observational. The byte checks apply to the fixed 128-create workload only. CI wall time includes queueing and excludes cancellations.
- `idle-ws.mjs <norn> <counts> <seconds>` and `http.mjs <norn> <seconds>` measure a local server: memory and processor time per quiet live connection, and answers per second for small reads. `idle-rivet.mjs <norn-cell-rivet> <rivet-engine> <norn> <connections> <cells> <seconds>` does the same for quiet connections through a hosted server and its engine, and reports the two apart.
