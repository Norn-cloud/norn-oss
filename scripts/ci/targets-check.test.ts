import { strict as assert } from "node:assert"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { describe, test } from "bun:test"
import {
  comparePerformanceReports,
  formatComparisonMarkdown,
  parseTargetsLedger,
  resolveMetricPath,
  validateTargetsLedger,
} from "./targets-check.ts"

const REPO_ROOT = join(import.meta.dir, "../..")

function loadRepoLedger() {
  const source = readFileSync(join(REPO_ROOT, ".ael/targets.k"), "utf8")
  const parsed = parseTargetsLedger(source)
  assert.ok(parsed.ok, parsed.ok ? "" : parsed.error)
  return parsed.value
}

function loadRepoBaseline(): Record<string, unknown> {
  return JSON.parse(readFileSync(join(REPO_ROOT, "benchmarks/performance/targets-baseline.json"), "utf8")) as Record<
    string,
    unknown
  >
}

describe("master targets ledger and fail-closed performance revalidator", () => {
  test("repo .ael/targets.k parses cleanly, matches targets-baseline.json exactly, and covers all report.mjs static metrics", () => {
    const ledger = loadRepoLedger()
    assert.deepEqual(validateTargetsLedger(ledger), [])
    assert.equal(ledger.bigO.length, 10)
    assert.equal(ledger.loops.length, 7)

    const baseline = loadRepoBaseline()
    for (const kpi of ledger.rooflines) {
      if (kpi.gate === "external") continue
      if (kpi.expectedRefused) {
        assert.equal(kpi.baselineNum, -1)
        assert.equal(resolveMetricPath(baseline, kpi.reportPath), null)
        continue
      }
      const actual = resolveMetricPath(baseline, kpi.reportPath)
      assert.ok(actual !== null, `missing baseline path ${kpi.reportPath} for ${kpi.id}`)
      assert.ok(
        Math.abs(actual - kpi.baselineNum) <= 0.002,
        `baseline mismatch for ${kpi.id}: ledger=${kpi.baselineNum} json=${actual}`,
      )
    }

    const reportSource = readFileSync(join(REPO_ROOT, "benchmarks/performance/report.mjs"), "utf8")
    const blockMatch = /const metrics = \{([\s\S]*?)\n\}/.exec(reportSource)
    assert.ok(blockMatch, "could not locate metrics table in report.mjs")
    const staticPaths = new Set<string>()
    for (const m of blockMatch[1]!.matchAll(/:\s*"([^"]+)"/g)) {
      if (m[1] !== "live.readPhaseIO.read_bytes") {
        staticPaths.add(m[1]!)
      }
    }
    const ledgerPaths = new Set(ledger.rooflines.map(r => r.reportPath).filter(Boolean))
    for (const path of staticPaths) {
      assert.ok(ledgerPaths.has(path), `report.mjs metric path missing from .ael/targets.k: ${path}`)
    }

    const selfCheck = comparePerformanceReports(ledger, baseline, structuredClone(baseline))
    assert.ok(selfCheck.ok, selfCheck.ok ? "" : selfCheck.error)
    assert.equal(selfCheck.value.regressions.length, 0)
    const summary = selfCheck.value
    for (const kpi of ledger.rooflines) {
      if (kpi.gate === "external") continue
      assert.equal(summary.metricRevisions[kpi.reportPath] ?? summary.baselineRevision, kpi.baselineRev, kpi.id)
    }
    const markdown = formatComparisonMarkdown(summary)
    for (const delta of summary.deltas) {
      const expected = summary.metricRevisions[delta.reportPath] ?? summary.baselineRevision
      assert.ok(markdown.includes(`| ${delta.id} | ${delta.gate} | ${expected} |`))
    }
    for (const metricRevisions of [{ missing: baseline.revision }, { "core.simple_rule_evaluations_per_second": "bad" }, []]) {
      assert.equal(comparePerformanceReports(ledger, { ...baseline, metricRevisions }, baseline).ok, false)
    }
  })

  test("Core comparisons require the median of 31 complete native runs", () => {
    const ledger = loadRepoLedger()
    const baseline = loadRepoBaseline()
    const core = baseline.core as { simple_rule_rates: number[] }
    const rates = core.simple_rule_rates
    const invalid = [
      { simple_rule_rates: undefined },
      { simple_rule_rates: rates.slice(1) },
      { simple_rule_rates: [...rates.slice(1), Number.NaN] },
      { simple_rule_evaluations: 19_999 },
      { simple_rule_evaluations_per_second: 1 },
    ]
    for (const change of invalid) {
      const bad = { ...baseline, core: { ...core, ...change } }
      for (const result of [comparePerformanceReports(ledger, bad, baseline), comparePerformanceReports(ledger, baseline, bad)]) {
        assert.equal(result.ok, false)
        if (!result.ok) assert.match(result.error, /Core rate must be the median/)
      }
    }
    const reordered = { ...baseline, core: { ...core, simple_rule_rates: [...rates].reverse() } }
    assert.ok(comparePerformanceReports(ledger, baseline, reordered).ok)
  })

  test("string-aware KCL parser handles braces, brackets, escaped quotes, comments, and rejects unknown enums or truncated blocks", () => {
    const valid = parseTargetsLedger(`
# commented out block must be ignored
# style.PerfRoofline("ignored") { title = "x" }
import ael
style.BigOBound("b1") {
    title = "has } brace and \\"quote\\" and [bracket]"
    current_complexity = "O(N)"
    target_complexity = "O(1)"
    scale_axes = ["H", "D"]
    scaling_criterion = "ratio <= 1.5x"
    workload_fixture = "fixture"
    proof_shield = "proof {ok}"
    status = "target"
}
`)
    assert.ok(valid.ok, valid.ok ? "" : valid.error)
    assert.equal(valid.value.bigO.length, 1)
    assert.equal(valid.value.bigO[0]!.proofShield, "proof {ok}")

    const badDir = parseTargetsLedger(`
style.PerfRoofline("bad_dir") {
    title = "x"
    kpi_group = "latency"
    gate = "exact"
    tolerance = 0.0
    baseline_rev = "77bc009c78"
    baseline_num = 1.0
    unit = "ms"
    target_value = "1"
    physical_floor = "1"
    report_path = "live.postMs.p99"
    direction = "higher"
    proof_shield = "p"
    status = "target"
}
`)
    assert.equal(badDir.ok, false)
    assert.match(badDir.ok ? "" : badDir.error, /invalid direction/)

    const unterminated = parseTargetsLedger('style.BigOBound("unterminated") { title = "abc')
    assert.equal(unterminated.ok, false)
    assert.match(unterminated.ok ? "" : unterminated.error, /unterminated/)
  })

  test("comparePerformanceReports fails closed on empty objects, wrong schema, mismatched model/n, negative metrics, NaN, and unbounded tolerance", () => {
    const ledger = loadRepoLedger()
    const baseline = loadRepoBaseline()

    const emptyRes = comparePerformanceReports(ledger, {}, {})
    assert.equal(emptyRes.ok, false)
    assert.match(emptyRes.ok ? "" : emptyRes.error, /unsupported schema/)

    const oldSchema = comparePerformanceReports(ledger, { ...baseline, schema: "norn.performance/1" }, baseline)
    assert.equal(oldSchema.ok, false)
    assert.match(oldSchema.ok ? "" : oldSchema.error, /unsupported schema/)

    const shortRev = comparePerformanceReports(ledger, baseline, { ...baseline, revision: "short" })
    assert.equal(shortRev.ok, false)
    assert.match(shortRev.ok ? "" : shortRev.error, /40-char lowercase hex/)

    const hugeTol = comparePerformanceReports(ledger, baseline, baseline, 1e9)
    assert.equal(hugeTol.ok, false)
    assert.match(hugeTol.ok ? "" : hugeTol.error, /between 0 and 100/)

    const wrongModel = structuredClone(baseline)
    ;(wrongModel.live as Record<string, unknown>).modelSha256 = "0".repeat(64)
    const wrongModelRes = comparePerformanceReports(ledger, baseline, wrongModel)
    assert.equal(wrongModelRes.ok, false)
    assert.match(wrongModelRes.ok ? "" : wrongModelRes.error, /modelSha256 differ/)

    const wrongDims = structuredClone(baseline)
    ;((wrongDims.fanout as Record<string, unknown>).nonstopSaves as Array<Record<string, unknown>>)[3]!.writers = 1
    const wrongDimsRes = comparePerformanceReports(ledger, baseline, wrongDims)
    assert.equal(wrongDimsRes.ok, false)
    assert.match(wrongDimsRes.ok ? "" : wrongDimsRes.error, /records=30000, writers=4/)

    const badValues = structuredClone(baseline)
    ;((badValues.live as Record<string, unknown>).postMs as Record<string, unknown>).p99 = -5
    ;(badValues.live as Record<string, unknown>).usedBytesPerCommit = 0
    ;((badValues.reads as Record<string, unknown>).fresh as Record<string, unknown>).filtered = {
      warmMs: { p50: Number.NaN },
    }
    const res = comparePerformanceReports(ledger, baseline, badValues)
    assert.ok(res.ok, res.ok ? "" : res.error)
    const ids = res.value.regressions.map(r => r.id).sort()
    assert.ok(ids.includes("kpi_commit_p99_loopback"))
    assert.ok(ids.includes("kpi_sqlite_growth_per_commit"))
    assert.ok(ids.includes("kpi_filtered_page_30k"))
  })

  test("per-KPI gate semantics enforce exact bytes across CPUs, same-CPU timing gates, abs_max signed overhead, and 413->measured transitions", () => {
    const ledger = loadRepoLedger()
    const baseline = loadRepoBaseline()

    const diffCpu = structuredClone(baseline)
    ;(diffCpu.machine as Record<string, unknown>).cpu = "Intel Xeon Other"
    ;((diffCpu.reads as Record<string, unknown>).fresh as Record<string, unknown>).region = {
      warmMs: { p50: 1800 },
      eightReadersMs: { p50: 14000 },
    }
    const diffCpuOk = comparePerformanceReports(ledger, baseline, diffCpu)
    assert.ok(diffCpuOk.ok, diffCpuOk.ok ? "" : diffCpuOk.error)
    assert.equal(diffCpuOk.value.sameCpu, false)
    assert.equal(diffCpuOk.value.regressions.length, 0)

    ;(diffCpu.live as Record<string, unknown>).usedBytesPerCommit = 4100
    const diffCpuByteFail = comparePerformanceReports(ledger, baseline, diffCpu)
    assert.ok(diffCpuByteFail.ok, diffCpuByteFail.ok ? "" : diffCpuByteFail.error)
    assert.deepEqual(
      diffCpuByteFail.value.regressions.map(r => r.id),
      ["kpi_sqlite_growth_per_commit"],
    )

    const refused = structuredClone(baseline)
    ;((refused.reads as Record<string, unknown>).fresh as Record<string, unknown>).sorted = { refused: 413 }
    const refusing = {
      ...ledger,
      rooflines: ledger.rooflines.map(kpi =>
        kpi.id === "kpi_sorted_page_30k" ? { ...kpi, baselineNum: -1, expectedRefused: true } : kpi,
      ),
    }
    const refusedAgain = comparePerformanceReports(ledger, baseline, refused)
    assert.ok(refusedAgain.ok, refusedAgain.ok ? "" : refusedAgain.error)
    assert.deepEqual(
      refusedAgain.value.regressions.map(r => r.id),
      ["kpi_sorted_page_30k"],
    )
    const improved = structuredClone(baseline)
    ;((improved.reads as Record<string, unknown>).fresh as Record<string, unknown>).sorted = { warmMs: { p50: 3.2 } }
    ;((improved.totals as Record<string, unknown>).added_us as Record<string, unknown>)["1"] = -12.5
    const improvedRes = comparePerformanceReports(refusing, refused, improved)
    assert.ok(improvedRes.ok, improvedRes.ok ? "" : improvedRes.error)
    assert.equal(improvedRes.value.regressions.length, 0)
    assert.ok(formatComparisonMarkdown(improvedRes.value).includes("newly measured"))

    const overheadFail = structuredClone(baseline)
    ;((overheadFail.totals as Record<string, unknown>).added_us as Record<string, unknown>)["25"] = 1200
    const overheadRes = comparePerformanceReports(ledger, baseline, overheadFail)
    assert.ok(overheadRes.ok, overheadRes.ok ? "" : overheadRes.error)
    assert.deepEqual(
      overheadRes.value.regressions.map(r => r.id),
      ["kpi_kept_count_overhead_25_us"],
    )

    const releaseReport = structuredClone(baseline)
    delete releaseReport.core
    delete releaseReport.checker
    delete releaseReport.cell
    delete releaseReport.totals
    const fullFail = comparePerformanceReports(ledger, baseline, releaseReport)
    assert.ok(fullFail.ok, fullFail.ok ? "" : fullFail.error)
    assert.ok(fullFail.value.regressions.length >= 10)
    const releaseOk = comparePerformanceReports(ledger, baseline, releaseReport, { releaseBuild: true })
    assert.ok(releaseOk.ok, releaseOk.ok ? "" : releaseOk.error)
    assert.equal(releaseOk.value.regressions.length, 0)
  })
})
