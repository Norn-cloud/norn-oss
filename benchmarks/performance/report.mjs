import { cpus, arch, platform, availableParallelism } from "node:os"
import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { strict as assert } from "node:assert"
import { createHash } from "node:crypto"

const read = (file) => JSON.parse(readFileSync(file, "utf8"))
const schema = "norn.performance/2"
const metrics = {
  "CLI startup median (ms)": "cli.start.wallMs.p50",
  "Ready (ms)": "live.readyMs",
  "First committed action (ms)": "live.firstCommitMs",
  "First object (ms)": "live.firstReadMs",
  "Idle PSS (KiB)": "live.idle.pssKiB",
  "Active PSS (KiB)": "live.active.pssKiB",
  "Sequential commits/s": "live.writesPerSecond",
  "Sequential reads/s": "live.readsPerSecond",
  "Commit p99 (ms)": "live.postMs.p99",
  "GET p99 (ms)": "live.getMs.p99",
  "SQLite growth/commit (B)": "live.usedBytesPerCommit",
  "Process write I/O during commits (B)": "live.writePhaseIO.write_bytes",
  "Process read I/O during GETs (B)": "live.readPhaseIO.read_bytes",
  "List body (B)": "live.payloadBytes.list",
  "WS page change (B)": "live.payloadBytes.wsChange",
  "WS row change (B)": "live.payloadBytes.wsSingle",
  "WS new row (B)": "live.payloadBytes.wsInsert",
  "Write to page snapshot (ms)": "live.wsWriteToUpdateMs",
  "Cold check median (ms)": "cli.cold.wallMs.p50",
  "Admission median (ms)": "cli.cold.phasesMs.checker_admission.p50",
  "Warm check median (ms)": "cli.warm.wallMs.p50",
  "Publish median (ms)": "publish.publishMs.p50",
  "Private memory before publishing (KiB)": "publish.idlePrivateKiB",
  "Highest sampled private memory while publishing (KiB)": "publish.peakPrivateKiB",
  "Private memory 10 s after 10 publishes (KiB)": "publish.settledPrivateKiB",
  "Resident memory 10 s after 10 publishes (KiB)": "publish.settledRssKiB",
  "Core rule eval/s": "core.simple_rule_evaluations_per_second",
  "Octagon domains/s": "checker.octagon_domains_per_second",
  "Bounded models/s": "checker.model_checks_per_second",
  "Cell commits/s": "cell.commits_per_second",
  "Cell reads/s": "cell.reads_per_second",
  "Fork (ms)": "cell.fork_create_ms",
  "Fork (B)": "cell.fork_bytes",
  "List page of 50 in 30,000 median (ms)": "reads.fresh.page.warmMs.p50",
  "Same after each commit (ms)": "reads.fresh.page.afterCommitMs.p50",
  "Same after a definitions change (ms)": "reads.revised.page.warmMs.p50",
  "Same with eight readers (ms)": "reads.fresh.page.eightReadersMs.p50",
  "Filtered page median (ms)": "reads.fresh.filtered.warmMs.p50",
  "Sorted page median (ms)": "reads.fresh.sorted.warmMs.p50",
  "Grouped total median (ms)": "reads.fresh.region.warmMs.p50",
  "First count of 30,000 (µs)": "totals.first_count_us",
  "Kept total median (µs)": "totals.kept_total_us.p50",
  "Kept counts per write of 1 record (µs)": "totals.added_us.1",
  "Kept counts per write of 25 records (µs)": "totals.added_us.25",
}
const [mode, ...files] = process.argv.slice(2)
if (mode === "collect") {
  const [revision, binary, examples] = files
  assert.match(revision, /^[a-f0-9]{40}$/)
  const crowd = readFileSync("live-crowd.json", "utf8")
  const data = {
    schema,
    revision,
    date: new Date().toISOString(),
    binarySha256: createHash("sha256").update(readFileSync(binary)).digest("hex"),
    machine: {
      os: platform(),
      arch: arch(),
      cpu: cpus()[0].model,
      parallelism: availableParallelism(),
      bun: Bun.version,
    },
    ...read("loopback.json"),
    fanout: read("live.json"),
    crowd: crowd.trim() ? JSON.parse(crowd) : null,
    split: read("live-split.json"),
    slowLink: read("slow-link.json"),
  }
  if (existsSync("reads.json")) {
    const { sizes } = read("reads.json")
    assert.equal(sizes.length, 1)
    data.reads = sizes[0]
  }
  if (examples) {
    function measure(name) {
      const run = Bun.spawnSync(
        ["/usr/bin/time", "-f", "%M %U %S", "-o", name + ".time", examples + "/" + name + "_measure"],
        { stdout: "pipe", stderr: "inherit", timeout: 180000 },
      )
      assert.equal(run.exitCode, 0, name)
      const [peakRssKiB, userSeconds, systemSeconds] = readFileSync(name + ".time", "utf8")
        .trim()
        .split(/\s+/)
        .map(Number)
      assert.ok(peakRssKiB > 0 && Number.isFinite(userSeconds + systemSeconds))
      return {
        ...JSON.parse(run.stdout.toString()),
        process: { peakRssKiB, userSeconds, systemSeconds },
      }
    }
    const samples = Array.from({ length: 31 }, () => measure("core"))
    const rate = (sample) => sample.simple_rule_evaluations_per_second
    for (const sample of samples) {
      assert.equal(sample.simple_rule_evaluations, 20_000)
      assert.ok(Number.isFinite(rate(sample)) && rate(sample) > 0)
    }
    const median = samples.toSorted((a, b) => rate(a) - rate(b))[Math.floor(samples.length / 2)]
    data.core = { ...median, simple_rule_rates: samples.map(rate) }
    for (const name of ["checker", "cell", "totals"]) data[name] = measure(name)
    data.totals.added_us = Object.fromEntries(
      data.totals.writes_us.map(({ records, counted, uncounted }) => [records, counted.p50 - uncounted.p50]),
    )
  }
  if (existsSync("ci-runs.json")) {
    data.ci = read("ci-runs.json").workflow_runs.map(
      ({ id, head_sha, created_at, updated_at, conclusion }) => ({
        id,
        revision: head_sha,
        date: created_at,
        conclusion,
        wallSeconds: (Date.parse(updated_at) - Date.parse(created_at)) / 1000,
      }),
    )
  }
  writeFileSync("performance.json", JSON.stringify(data, null, 2) + "\n")
} else if (mode === "summary") {
  assert.ok(files.length)
  const reports = files.map(read).sort((a, b) => a.date.localeCompare(b.date))
  const ref = reports[0]
  assert.equal(ref.schema, schema)
  const line = (fields) => console.log("| " + fields.join(" | ") + " |")
  for (const run of reports) {
    assert.equal(run.schema, schema)
    assert.equal(run.live.modelSha256, ref.live.modelSha256)
    assert.equal(run.live.n, ref.live.n)
    console.log(run.revision.slice(0, 10), run.date, run.machine.cpu, "×", run.machine.parallelism, "\n")
  }
  line(["Metric", ...reports.map((r) => r.revision.slice(0, 10))])
  line(["---", ...reports.map(() => "---:")])
  const fanout = reports.find((run) => run.fanout)?.fanout
  const sizes = fanout?.ownRecord[0].records
  for (const [index, level] of (fanout?.largeType ?? []).entries())
    for (const p of ["p50", "p99"])
      metrics["Write to last update, same page × " + level.subscriptions + ", " + level.records + " records " + p + " (ms)"] =
        "fanout.largeType." + index + ".lastUpdateMs." + p
  for (const [name, label] of [["ownRecord", "own record"], ["samePage", "same page"], ["pagePerPerson", "page, one reader per 8 screens"]])
    for (const [path, count] of [["fanout." + name + ".0", 1], ["fanout." + name + ".1", 50], ["crowd." + name + ".0", 500]])
      for (const p of ["p50", "p99"])
        metrics["Write to last update, " + label + " × " + count + ", " + sizes + " records " + p + " (ms)"] =
          path + ".lastUpdateMs." + p
  for (const [name, label] of [["ownRecord", "own record"], ["samePage", "same page"], ["pagePerPerson", "page, one reader per 8 screens"]])
    for (const [field, what] of [["frameBytes", "Largest update frame (B)"], ["heldKiB.before", "Memory before subscribing (KiB)"], ["heldKiB.afterWrites", "Memory with subscribers after writes (KiB)"]])
      metrics[what + ", " + label + " × 500"] = "crowd." + name + ".0." + field
  for (const [name, label] of [["ownRecord", "own record"], ["samePage", "same page"]])
    for (const [index, count] of [1, 50].entries())
      for (const [part, what] of [["beforeSync", "Before the disk sync"], ["diskSync", "Disk sync"], ["afterSync", "Disk sync to reply"], ["syncedToLastScreen", "Disk sync to last screen"]])
        for (const p of ["p50", "p99"])
          metrics[what + ", " + label + " × " + count + " " + p + " (ms)"] = "split." + name + "." + index + ".splitMs." + part + "." + p
  Object.assign(metrics, {
    "Request without rules or saving p50 (ms)": "split.withoutSavingMs.requestOnly.p50",
    "Request with rules and access, not saved p50 (ms)": "split.withoutSavingMs.requestRulesAndAccess.p50",
    "Slow link, wire bytes per write": "slowLink.bytesPerWrite",
    "Slow link, write to update median (ms)": "slowLink.updateMs.p50",
    "Slow link, caught up after the last write (ms)": "slowLink.settledMs",
    "Slow link, full answers sent": "slowLink.messages.snapshot",
  })
  for (const name of ["core", "checker", "cell", "totals"])
    metrics[name + " peak RSS (KiB)"] = name + ".process.peakRssKiB"
  for (const [label, path] of Object.entries(metrics)) {
    const values = reports.map((r) => path.split(".").reduce((o, k) => o?.[k], r))
    if (values.some(Number.isFinite))
      line([label, ...values.map((v) => (v == null ? "—" : Number(v.toPrecision(5))))])
  }
  const ci = reports.at(-1).ci
  if (ci?.length) {
    const times = ci
      .filter((r) => ["success", "failure"].includes(r.conclusion))
      .map((r) => r.wallSeconds)
      .sort((a, b) => a - b)
    const q = (p) => times[Math.ceil(p * times.length) - 1]
    if (times.length)
      console.log(
        "\nRecent PR CI wall time including queue,",
        times.length,
        "success/failure runs. Median",
        q(0.5),
        "s, p95",
        q(0.95),
        "s.",
      )
  }
} else if (mode === "budget") {
  const { live, fanout, crowd, slowLink, publish, reads, totals } = read(files[0])
  assert.equal(live.n, 128)
  assert.ok(
    live.usedBytesPerCommit > 0 && live.usedBytesPerCommit <= 8192,
    "SQLite growth exceeds 8192 B/commit or is missing",
  )
  for (const [key, limit] of Object.entries({
    definitions: 5400,
    list: 8000,
    wsChange: 8100,
    wsSingle: 256,
    wsInsert: 400,
    post: 192,
    get: 160,
  })) {
    assert.ok(
      live.payloadBytes[key] > 0 && live.payloadBytes[key] <= limit,
      key + " payload exceeds " + limit + " B or is missing",
    )
  }
  for (const level of [fanout, crowd ?? {}].flatMap((run) => Object.values(run)).flat())
    assert.ok(level.frameBytes > 0 && level.frameBytes <= 400, "one record change exceeds 400 B for " + level.subscriptions + " subscribers")
  assert.ok(slowLink.bytesPerWrite > 0 && slowLink.bytesPerWrite <= 400, "one write exceeds 400 B on the slow link")
  assert.equal(publish.publications, 10)
  const limits = { peakPrivateKiB: 160 * 1024, settledPrivateKiB: 48 * 1024, settledRssKiB: 100 * 1024 }
  const heavy = Object.entries(limits)
    .filter(([key, limit]) => !(publish[key] > 0 && publish[key] <= limit))
    .map(([key, limit]) => `${key} missed: ${publish[key]} of ${limit} KiB`)
  assert.deepEqual(heavy, [])
  assert.equal(reads?.count, 30000)
  const times = {
    "list page": [reads.fresh.page.warmMs?.p50, 5],
    "list page after a commit": [reads.fresh.page.afterCommitMs?.p50, 5],
    "list page after a definitions change": [reads.revised.page?.warmMs?.p50, 5],
  }
  if (totals) {
    assert.equal(totals.workload.records, 30000)
    times["kept total"] = [totals.kept_total_us.p50 / 1000, 5]
    for (const records of [1, 25])
      times["kept counts in a write of " + records] = [totals.added_us[records] / 1000, 1]
  }
  const missed = Object.entries(times).filter(([, [ms, limit]]) => !(ms <= limit))
  assert.deepEqual(missed, [], "Median over its limit, as [milliseconds, limit], or missing")
} else throw new Error("Use collect <revision> <binary> [examples], summary <reports...> or budget <report>")
