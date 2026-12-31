import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { generateKeyPairSync } from "node:crypto"
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  DEEP_PROPERTY_ENCRYPTED_FORMAT,
  DEFAULT_SHARD_COUNT,
  DEFAULT_UNMEASURED_BULK_WEIGHT_SECONDS,
  ESTIMATED_TEST_WEIGHT_SECONDS,
  HEAVY_TEST_SLICE_SPECS,
  MAX_NIGHTLY_CONCURRENT_MACHINES,
  MAX_PLANNED_SHARD_WALL_SECONDS,
  type CompiledHeavyTest,
  type DeepPropertyManifest,
  type PrivateShardReport,
  type PrivateSliceRunRecord,
  type PublicShardResult,
  type ShardAttemptEntry,
  buildBulkUnslicedChildEnv,
  buildMeasuredRuntimeWarnings,
  buildPlannedWallWarning,
  buildPublicShardProjection,
  buildShardFilterExpr,
  buildSliceChildEnv,
  buildUnitNextestConfig,
  collectShardAttemptDirs,
  commitSliceSeed,
  computeWorkflowMaxConcurrency,
  estimateShardWallSeconds,
  extractDeclaredBudgetsFromSource,
  findJunitXmlPath,
  findUnexecutedRunMainCallsInDir,
  findUnexecutedRunMainCallsInSource,
  generateRandomSliceSeed,
  parseJunitTimings,
  parseNextestListJson,
  planShardsAndSlices,
  renderDeepPropertyMarkdown,
  replanManifest,
  runDeepPropertyCli,
  runToPrivateLogFileWithSoftTimeout,
  sanitizeMeasurementChildEnv,
  verifyArchiveBuildProfileFlags,
  verifyCargoTomlNightlyTestOverrides,
  verifyDeepPropertyResults,
} from "./deep-property.ts"
import { Effect, isRegularFile } from "./lib/runtime.ts"
import {
  ENCRYPTED_REPORT_ALG,
  REPO_REPORT_PUBLIC_KEY_FINGERPRINT,
  encryptPrivateReport,
  parseSpkiPublicKeyPem,
  sha256Hex,
} from "./mutants.ts"
import { interopImporterCommand } from "./task-env.ts"
import { REPO } from "./test-tiers.ts"

const TEST_SHA = "4d31e1508b2291ee154f61ec616068f344cd454a"
const TEST_RUN_ID = "52300112233"

function stubPrivateMeta(shard: number): PublicShardResult["privateReport"] {
  return {
    filename: `private-shard-${shard}.enc.json`,
    format: DEEP_PROPERTY_ENCRYPTED_FORMAT,
    alg: ENCRYPTED_REPORT_ALG,
    keyFingerprint: REPO_REPORT_PUBLIC_KEY_FINGERPRINT,
    sha256: "a".repeat(64),
    bytes: 256,
  }
}

function singleAttemptMap(results: readonly PublicShardResult[]): ReadonlyMap<number, readonly ShardAttemptEntry[]> {
  const out = new Map<number, ShardAttemptEntry[]>()
  for (const r of results) {
    const list = out.get(r.shard) ?? []
    list.push({ attempt: 1, result: r })
    out.set(r.shard, list)
  }
  return out
}

function makeCompiledFromId(id: string): CompiledHeavyTest {
  const [binaryId, testName] = id.split(" ") as [string, string]
  if (binaryId.includes("::bin/")) {
    const [pkg, bin] = binaryId.split("::bin/") as [string, string]
    return {
      id,
      binaryId,
      packageName: pkg,
      kind: "bin",
      binaryName: bin,
      testName,
      declaredBaseCases: 4,
    }
  }
  if (binaryId.includes("::")) {
    const [pkg, bin] = binaryId.split("::") as [string, string]
    return {
      id,
      binaryId,
      packageName: pkg,
      kind: "test",
      binaryName: bin,
      testName,
      declaredBaseCases: 12,
    }
  }
  return {
    id,
    binaryId,
    packageName: binaryId,
    kind: "lib",
    binaryName: binaryId,
    testName,
    declaredBaseCases: 16,
  }
}

describe("deep-property", () => {
  test("planShardsAndSlices plans 10 shards with 50x40 startup, 8x250 carried, 10x200 oracle (106 slices), >= 300 measured bulk weights, <= 60m planned wall per shard, and 86s default for unmeasured tests", () => {
    const bulkIds = Object.keys(ESTIMATED_TEST_WEIGHT_SECONDS)
    assert(bulkIds.length >= 300)
    assert.equal(DEFAULT_UNMEASURED_BULK_WEIGHT_SECONDS, 86)

    const tests: CompiledHeavyTest[] = [
      ...HEAVY_TEST_SLICE_SPECS.map(s => makeCompiledFromId(s.id)),
      ...bulkIds.map(id => makeCompiledFromId(id)),
    ]
    const shards = planShardsAndSlices(tests, DEFAULT_SHARD_COUNT)
    assert.equal(shards.length, 10)

    const seenBulk = new Set<string>()
    const sliceCountsByTest = new Map<string, number>()
    const sliceCasesByTest = new Map<string, number>()
    const shardsByFullWidthTest = new Map<string, Set<number>>()

    for (const s of shards) {
      const wall = estimateShardWallSeconds(s)
      assert(
        wall <= MAX_PLANNED_SHARD_WALL_SECONDS,
        `shard ${s.shard} exceeds 60m planned wall: ${wall.toFixed(1)}s > ${MAX_PLANNED_SHARD_WALL_SECONDS}s`,
      )
      for (const t of s.unslicedTests) {
        assert.equal(seenBulk.has(t.id), false)
        seenBulk.add(t.id)
      }
      for (const sl of s.slices) {
        assert.equal(seenBulk.has(sl.testId), false)
        sliceCountsByTest.set(sl.testId, (sliceCountsByTest.get(sl.testId) ?? 0) + 1)
        sliceCasesByTest.set(sl.testId, (sliceCasesByTest.get(sl.testId) ?? 0) + sl.plannedCases)
        if (sl.sliceCount >= DEFAULT_SHARD_COUNT) {
          const set = shardsByFullWidthTest.get(sl.testId) ?? new Set<number>()
          set.add(s.shard)
          shardsByFullWidthTest.set(sl.testId, set)
        }
      }
    }

    assert.equal(seenBulk.size, bulkIds.length)
    assert.equal(sliceCountsByTest.size, HEAVY_TEST_SLICE_SPECS.length)
    for (const spec of HEAVY_TEST_SLICE_SPECS) {
      assert.equal(sliceCountsByTest.get(spec.id), spec.slices)
      assert.equal(sliceCasesByTest.get(spec.id), 2000)
      if (spec.slices >= DEFAULT_SHARD_COUNT) {
        assert.equal(shardsByFullWidthTest.get(spec.id)?.size, 10)
      }
    }
    const startupSpec = HEAVY_TEST_SLICE_SPECS.find(s =>
      s.id.includes("an_installed_pack_starts_with_a_marking_wherever_it_is_stated"),
    )
    assert.equal(startupSpec?.slices, 50)
    const carriedSpec = HEAVY_TEST_SLICE_SPECS.find(s =>
      s.id.includes("carried_markings::a_marking_answers_the_same_wherever_it_is_stated"),
    )
    assert.equal(carriedSpec?.slices, 8)
    const oracleSpec = HEAVY_TEST_SLICE_SPECS.find(s =>
      s.id.includes("oracle_batched_scenarios_match_isolated_cells"),
    )
    assert.equal(oracleSpec?.slices, 10)

    const unmeasuredShard = {
      shard: 0,
      unslicedTests: [makeCompiledFromId("norn-cell::suites brand_new::unmeasured_test")],
      slices: [],
    }
    assert.equal(estimateShardWallSeconds(unmeasuredShard), DEFAULT_UNMEASURED_BULK_WEIGHT_SECONDS)

    const overloadedShard = {
      shard: 0,
      unslicedTests: [
        makeCompiledFromId("norn-cell::suites huge::over_limit"),
        makeCompiledFromId("norn-cell::suites brand_new::unmeasured_test"),
      ],
      slices: [],
    }
    const overloadedWall = estimateShardWallSeconds(overloadedShard, { "norn-cell::suites huge::over_limit": 4000 })
    assert(overloadedWall > MAX_PLANNED_SHARD_WALL_SECONDS)
    assert.equal(buildPlannedWallWarning(shards), null)
    const warnLine = buildPlannedWallWarning([overloadedShard], { "norn-cell::suites huge::over_limit": 4000 })
    assert(warnLine !== null && warnLine.startsWith("::warning::"))
    assert(warnLine.includes("exceeds 60m target"))
    assert(warnLine.includes("unmeasured bulk tests: 1"))
    assert(!warnLine.includes("over_limit") && !warnLine.includes("unmeasured_test"))

    const baseVerifiedReport = {
      ok: true,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      buildSeconds: 2668.3,
      maxShardWallSeconds: 3800,
      profile: "nightly-test",
      debugAssertionsVerified: true,
      overflowChecksVerified: true,
      totalExpectedTests: 2,
      totalExpectedBulk: 2,
      totalExecutedBulk: 2,
      totalPassedBulk: 2,
      totalFailedBulk: 0,
      totalSkippedBulk: 0,
      totalMissingBulk: 0,
      totalDuplicateBulk: 0,
      totalUnexpectedBulk: 0,
      totalExpectedSlices: 0,
      totalExecutedSlices: 0,
      totalPassedSlices: 0,
      totalFailedSlices: 0,
      redactedShards: [],
      shards: [],
      passedRankedTests: [
        { id: "norn-cell::suites measured::heavy_one", durationSeconds: 1500, declaredBaseCases: 16 },
        { id: "norn-cell::suites brand_new::fast_one", durationSeconds: 300, declaredBaseCases: 16 },
      ],
      passedSliceTimings: [],
      errors: [],
    }
    assert.deepEqual(
      buildMeasuredRuntimeWarnings(baseVerifiedReport, { "norn-cell::suites measured::heavy_one": 1400 }),
      [],
    )
    const measuredWarns = buildMeasuredRuntimeWarnings(
      {
        ...baseVerifiedReport,
        maxShardWallSeconds: 4320,
        passedRankedTests: [
          { id: "norn-cell::suites measured::heavy_one", durationSeconds: 1500, declaredBaseCases: 16 },
          { id: "norn-cell::suites brand_new::slow_unmeasured_alpha", durationSeconds: 1200, declaredBaseCases: 16 },
          { id: "norn-cell::suites brand_new::slow_unmeasured_beta", durationSeconds: 2400, declaredBaseCases: 16 },
        ],
      },
      { "norn-cell::suites measured::heavy_one": 1400 },
    )
    assert.equal(measuredWarns.length, 2)
    assert(measuredWarns[0]!.startsWith("::warning::") && measuredWarns[0]!.includes("exceeding 70m threshold"))
    assert(measuredWarns[1]!.startsWith("::warning::") && measuredWarns[1]!.includes("2 unmeasured bulk test(s) exceeding 15m"))
    assert(!measuredWarns.join("\n").includes("slow_unmeasured"))

    const oldManifest: DeepPropertyManifest = {
      schemaVersion: 2,
      commitSha: TEST_SHA,
      buildSeconds: 2668.3,
      buildWorkspaceDir: REPO,
      profile: "nightly-test",
      debugAssertionsVerified: true,
      overflowChecksVerified: true,
      shardCount: DEFAULT_SHARD_COUNT,
      totalTests: tests.length,
      totalUnslicedTests: bulkIds.length,
      totalSlicedTests: HEAVY_TEST_SLICE_SPECS.length,
      totalSlices: shards.reduce((sum, s) => sum + s.slices.length, 0),
      shards,
    }
    const replanned = replanManifest(oldManifest, DEFAULT_SHARD_COUNT)
    assert.equal(replanned.commitSha, TEST_SHA)
    assert.equal(replanned.buildSeconds, 2668.3)
    assert.equal(replanned.totalTests, tests.length)
    assert.equal(replanned.totalSlices, 106)

    assert.throws(
      () => planShardsAndSlices(tests.slice(1), DEFAULT_SHARD_COUNT),
      /configured sliced test not found/,
    )
  })

  test("random slice seeds are distinct non-zero u64 values, commitments hide raw seeds, and HEGEL_SEED is stripped from unsliced bulk runs", () => {
    const seeds = new Set<string>()
    for (let i = 0; i < 32; i++) {
      const s = generateRandomSliceSeed()
      assert(/^[1-9][0-9]*$/.test(s))
      assert(BigInt(s) >= 1n && BigInt(s) <= 18446744073709551615n)
      seeds.add(s)
    }
    assert.equal(seeds.size, 32)

    const [s0, s1] = [...seeds] as [string, string]
    const c0 = commitSliceSeed(s0)
    const c1 = commitSliceSeed(s1)
    assert(/^[0-9a-f]{64}$/.test(c0))
    assert.notEqual(c0, c1)
    assert(!c0.includes(s0))

    const bulkEnv = buildBulkUnslicedChildEnv(
      { PATH: "/usr/bin", HEGEL_SEED: "99999", GITHUB_TOKEN: "secret", NORN_TEST_PROFILE: "nightly" },
      "/tmp/fix",
      2000,
    )
    assert.equal(bulkEnv.HEGEL_SEED, undefined)
    assert.equal(bulkEnv.GITHUB_TOKEN, undefined)
    assert.equal(bulkEnv.HEGEL_TEST_CASES, "2000")
    assert.equal(bulkEnv.NORN_TEST_PROFILE, "nightly")

    const sliceEnv = buildSliceChildEnv(
      { PATH: "/usr/bin", GITHUB_TOKEN: "secret", NORN_TEST_PROFILE: "nightly" },
      "/tmp/fix",
      250,
      s0,
    )
    assert.equal(sliceEnv.HEGEL_SEED, s0)
    assert.equal(sliceEnv.HEGEL_TEST_CASES, "250")
    assert.equal(sliceEnv.GITHUB_TOKEN, undefined)
  })

  test("isolated nextest config and junit discovery find workspace store path and accept complete while refusing missing, cut-off, and duplicate results", () => {
    const tmp = mkdtempSync(join(tmpdir(), "norn-deep-prop-junit-"))
    try {
      const fakeCwd = join(tmp, "repo")
      const fakeExtract = join(tmp, "extract")
      const storeRel = "target/nextest-units/shard-0-bulk"
      mkdirSync(join(fakeCwd, storeRel, "ci"), { recursive: true })
      mkdirSync(fakeExtract, { recursive: true })

      const cfg = buildUnitNextestConfig("[profile.ci]\nfail-fast = false\n[profile.ci.junit]\npath = \"junit.xml\"\n", storeRel)
      assert(cfg.startsWith(`[store]\ndir = "${storeRel}"`))
      assert(cfg.includes("[profile.ci.junit]"))

      const straySharedDir = join(fakeCwd, "target", "nextest", "ci")
      mkdirSync(straySharedDir, { recursive: true })
      writeFileSync(join(straySharedDir, "junit.xml"), "<testsuites/>", "utf8")
      assert.equal(findJunitXmlPath(fakeCwd, storeRel, fakeExtract), null)
      const wsJunit = join(fakeCwd, storeRel, "ci", "junit.xml")
      const completeXml = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        "<testsuites>",
        '  <testsuite name="norn-api" tests="2">',
        '    <testcase classname="norn-api" name="alpha::one" time="1.25"/>',
        '    <testcase classname="norn-api" name="alpha::two" time="2.50"/>',
        "  </testsuite>",
        "</testsuites>",
      ].join("\n")
      writeFileSync(wsJunit, completeXml, "utf8")
      assert.equal(findJunitXmlPath(fakeCwd, storeRel, fakeExtract), wsJunit)

      const bulkTests = [makeCompiledFromId("norn-api alpha::one"), makeCompiledFromId("norn-api alpha::two")]
      const manifest: DeepPropertyManifest = {
        schemaVersion: 2,
        commitSha: TEST_SHA,
        buildSeconds: 120,
        buildWorkspaceDir: fakeCwd,
        profile: "nightly-test",
        debugAssertionsVerified: true,
        overflowChecksVerified: true,
        shardCount: 1,
        totalTests: 2,
        totalUnslicedTests: 2,
        totalSlicedTests: 0,
        totalSlices: 0,
        shards: [{ shard: 0, unslicedTests: bulkTests, slices: [] }],
      }

      const evalBulkXml = (xml: string | null) => {
        const parsed = xml === null ? { outcomes: [], error: "missing" } : parseJunitTimings(xml)
        const proj = buildPublicShardProjection({
          shard: 0,
          shardCount: 1,
          commitSha: TEST_SHA,
          runId: TEST_RUN_ID,
          expectedBulk: bulkTests,
          bulkOutcomes: parsed.error === null ? parsed.outcomes : [],
          bulkExitCode: 0,
          bulkSoftTimedOut: false,
          bulkJunitValid: parsed.error === null,
          expectedSlices: [],
          sliceRecords: [],
          wallSeconds: 10,
          minFreeDiskMiB: 20480,
          privateMeta: stubPrivateMeta(0),
        })
        return { proj, report: verifyDeepPropertyResults(manifest, singleAttemptMap([proj.publicResult]), TEST_RUN_ID) }
      }

      const complete = evalBulkXml(readFileSync(wsJunit, "utf8"))
      assert.equal(complete.proj.publicResult.junitValid, true)
      assert.equal(complete.proj.publicResult.exactShardCoverageOk, true)
      assert.equal(complete.report.ok, true)
      assert.equal(complete.report.totalPassedBulk, 2)

      const missingFile = evalBulkXml(null)
      assert.equal(missingFile.proj.publicResult.junitValid, false)
      assert.equal(missingFile.report.ok, false)

      const missingTest = evalBulkXml(
        '<?xml version="1.0"?><testsuites><testsuite name="norn-api"><testcase classname="norn-api" name="alpha::one" time="1.0"/></testsuite></testsuites>',
      )
      assert.equal(missingTest.proj.publicResult.missingBulkCount, 1)
      assert.equal(missingTest.report.ok, false)

      const cutoff = evalBulkXml(
        '<?xml version="1.0"?><testsuites><testsuite name="norn-api"><testcase classname="norn-api" name="alpha::one" time="1.0"/><testcase classname="norn-api" name="alpha::two" time="2.0"',
      )
      assert.equal(cutoff.proj.publicResult.junitValid, false)
      assert.equal(cutoff.report.ok, false)

      const dup = evalBulkXml(
        '<?xml version="1.0"?><testsuites><testsuite name="norn-api"><testcase classname="norn-api" name="alpha::one" time="1.0"/><testcase classname="norn-api" name="alpha::one" time="1.0"/><testcase classname="norn-api" name="alpha::two" time="2.0"/></testsuite></testsuites>',
      )
      assert.equal(dup.proj.publicResult.duplicateBulkCount, 1)
      assert.equal(dup.report.ok, false)
    } finally {
      rmSync(tmp, { recursive: true, force: true })
    }
  })

  test("verifier refuses a slice with fewer requested cases than planned, two slices with the same seed, and a slice whose filter matched no test", () => {
    const splitTest = makeCompiledFromId("norn-api::suites carried_markings::a_marking_answers_the_same_wherever_it_is_stated")
    const bulkTest = makeCompiledFromId("norn-api alpha::bulk_ok")
    const shards = planShardsAndSlices(
      [splitTest, bulkTest],
      2,
      [{ id: splitTest.id, slices: 2, totalCases: 2000, estTotalSec: 3800 }],
      {},
    )
    const manifest: DeepPropertyManifest = {
      schemaVersion: 2,
      commitSha: TEST_SHA,
      buildSeconds: 180,
      buildWorkspaceDir: "/w",
      profile: "nightly-test",
      debugAssertionsVerified: true,
      overflowChecksVerified: true,
      shardCount: 2,
      totalTests: 2,
      totalUnslicedTests: 1,
      totalSlicedTests: 1,
      totalSlices: 2,
      shards,
    }

    const seed0 = "1000000000000000001"
    const seed1 = "1000000000000000002"
    const buildShardResults = (overrides?: {
      readonly slice0Cases?: number
      readonly duplicateSeed?: boolean
      readonly slice1MatchedTests?: number
      readonly slice1ExitCode?: number
      readonly tamperPublicSlice0Cases?: number
    }): PublicShardResult[] => {
      const s1 = overrides?.duplicateSeed ? seed0 : seed1
      return manifest.shards.map(entry => {
        const bulkOutcomes = entry.unslicedTests.map(t => ({
          id: t.id,
          status: "passed" as const,
          durationSeconds: 5.0,
        }))
        const sliceRecords: PrivateSliceRunRecord[] = entry.slices.map(sl => {
          const isSlice0 = sl.sliceIndex === 0
          const seed = isSlice0 ? seed0 : s1
          const requestedCases = isSlice0 ? (overrides?.slice0Cases ?? sl.plannedCases) : sl.plannedCases
          const matchedTests = !isSlice0 ? (overrides?.slice1MatchedTests ?? 1) : 1
          const exitCode = !isSlice0 ? (overrides?.slice1ExitCode ?? 0) : 0
          return {
            sliceId: sl.sliceId,
            testId: sl.testId,
            sliceIndex: sl.sliceIndex,
            sliceCount: sl.sliceCount,
            plannedCases: sl.plannedCases,
            requestedCases,
            seed,
            seedCommitment: commitSliceSeed(seed),
            matchedTests,
            exitCode,
            softTimedOut: false,
            cleanupFailed: false,
            junitValid: true,
            junitError: null,
            wallSeconds: 15.0,
            outcomes:
              matchedTests === 1
                ? [{ id: sl.testId, status: "passed", durationSeconds: 14.5 }]
                : [],
            junitXml: "<testsuites><testsuite/></testsuites>",
            logTail: "",
          }
        })
        const proj = buildPublicShardProjection({
          shard: entry.shard,
          shardCount: 2,
          commitSha: TEST_SHA,
          runId: TEST_RUN_ID,
          expectedBulk: entry.unslicedTests,
          bulkOutcomes,
          bulkExitCode: 0,
          bulkSoftTimedOut: false,
          bulkJunitValid: true,
          expectedSlices: entry.slices,
          sliceRecords,
          wallSeconds: 20,
          minFreeDiskMiB: 25000,
          privateMeta: stubPrivateMeta(entry.shard),
        })
        if (overrides?.tamperPublicSlice0Cases !== undefined && entry.slices.some(s => s.sliceIndex === 0)) {
          return {
            ...proj.publicResult,
            sliceResults: proj.publicResult.sliceResults.map(sr =>
              sr.sliceIndex === 0 ? { ...sr, requestedCases: overrides.tamperPublicSlice0Cases! } : sr,
            ),
          }
        }
        return proj.publicResult
      })
    }

    const okResults = buildShardResults()
    const okReport = verifyDeepPropertyResults(manifest, singleAttemptMap(okResults), TEST_RUN_ID)
    assert.equal(okReport.ok, true)
    assert.equal(okReport.totalPassedBulk, 1)
    assert.equal(okReport.totalPassedSlices, 2)
    const md = renderDeepPropertyMarkdown(okReport)
    assert(md.includes("Requested Cases"))
    assert(md.includes("Min Free Disk (MiB)"))
    const pubJson = JSON.stringify(okResults) + JSON.stringify(okReport) + md
    assert(!pubJson.includes(seed0))
    assert(!pubJson.includes(seed1))

    const fewerCasesRunner = verifyDeepPropertyResults(manifest, singleAttemptMap(buildShardResults({ slice0Cases: 500 })), TEST_RUN_ID)
    assert.equal(fewerCasesRunner.ok, false)

    const fewerCasesTampered = verifyDeepPropertyResults(
      manifest,
      singleAttemptMap(buildShardResults({ tamperPublicSlice0Cases: 500 })),
      TEST_RUN_ID,
    )
    assert.equal(fewerCasesTampered.ok, false)
    assert(fewerCasesTampered.errors.some(e => e.includes("requested 500 cases < planned 1000")))

    const dupSeedReport = verifyDeepPropertyResults(manifest, singleAttemptMap(buildShardResults({ duplicateSeed: true })), TEST_RUN_ID)
    assert.equal(dupSeedReport.ok, false)
    assert(dupSeedReport.errors.some(e => e.includes("duplicate slice seed detected")))

    const zeroMatchRunner = verifyDeepPropertyResults(
      manifest,
      singleAttemptMap(buildShardResults({ slice1MatchedTests: 0, slice1ExitCode: 4 })),
      TEST_RUN_ID,
    )
    assert.equal(zeroMatchRunner.ok, false)

    const zeroMatchTampered = buildShardResults().map(r => ({
      ...r,
      sliceResults: r.sliceResults.map(sr => (sr.sliceIndex === 1 ? { ...sr, matchedTests: 0 } : sr)),
    }))
    const zeroMatchVerify = verifyDeepPropertyResults(manifest, singleAttemptMap(zeroMatchTampered), TEST_RUN_ID)
    assert.equal(zeroMatchVerify.ok, false)
    assert(zeroMatchVerify.errors.some(e => e.includes("matched 0 tests (expected 1)")))
  })

  test("reruns stay red if an earlier attempt had a real test or slice failure, while broken-off timeout or lost-machine attempts may be replaced", () => {
    const bulkTest = makeCompiledFromId("norn-api alpha::bulk_one")
    const splitTest = makeCompiledFromId("norn-api::suites carried_markings::a_marking_answers_the_same_wherever_it_is_stated")
    const shards = planShardsAndSlices(
      [splitTest, bulkTest],
      1,
      [{ id: splitTest.id, slices: 2, totalCases: 2000, estTotalSec: 3800 }],
      {},
    )
    const manifest: DeepPropertyManifest = {
      schemaVersion: 2,
      commitSha: TEST_SHA,
      buildSeconds: 180,
      buildWorkspaceDir: "/w",
      profile: "nightly-test",
      debugAssertionsVerified: true,
      overflowChecksVerified: true,
      shardCount: 1,
      totalTests: 2,
      totalUnslicedTests: 1,
      totalSlicedTests: 1,
      totalSlices: 2,
      shards,
    }
    const entry = shards[0]!

    const makeCleanPass = (seedA: string, seedB: string): PublicShardResult =>
      buildPublicShardProjection({
        shard: 0,
        shardCount: 1,
        commitSha: TEST_SHA,
        runId: TEST_RUN_ID,
        expectedBulk: entry.unslicedTests,
        bulkOutcomes: [{ id: bulkTest.id, status: "passed", durationSeconds: 4.0 }],
        bulkExitCode: 0,
        bulkSoftTimedOut: false,
        bulkJunitValid: true,
        expectedSlices: entry.slices,
        sliceRecords: entry.slices.map((sl, idx) => {
          const seed = idx === 0 ? seedA : seedB
          return {
            sliceId: sl.sliceId,
            testId: sl.testId,
            sliceIndex: sl.sliceIndex,
            sliceCount: sl.sliceCount,
            plannedCases: sl.plannedCases,
            requestedCases: sl.plannedCases,
            seed,
            seedCommitment: commitSliceSeed(seed),
            matchedTests: 1,
            exitCode: 0,
            softTimedOut: false,
            cleanupFailed: false,
            junitValid: true,
            junitError: null,
            wallSeconds: 10,
            outcomes: [{ id: sl.testId, status: "passed", durationSeconds: 9.5 }],
            junitXml: "<testsuites><testsuite/></testsuites>",
            logTail: "",
          }
        }),
        wallSeconds: 20,
        minFreeDiskMiB: 22000,
        privateMeta: stubPrivateMeta(0),
      }).publicResult

    const attempt1RealBulkFail = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [{ id: bulkTest.id, status: "failed", durationSeconds: 4.0 }],
      bulkExitCode: 100,
      bulkSoftTimedOut: false,
      bulkJunitValid: true,
      expectedSlices: entry.slices,
      sliceRecords: [],
      wallSeconds: 20,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    const attempt2Pass = makeCleanPass("2000000000000000001", "2000000000000000002")
    const realFailRerun = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1RealBulkFail }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(attempt1RealBulkFail.recordedFailureCount, 1)
    assert.equal(realFailRerun.ok, false)
    assert(realFailRerun.errors.some(e => e.includes("earlier attempt 1 recorded 1 test/slice failure")))

    const attempt1RealSliceFailPlusBulkTimeout = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [],
      bulkExitCode: 124,
      bulkSoftTimedOut: true,
      bulkJunitValid: false,
      expectedSlices: entry.slices,
      sliceRecords: entry.slices.map((sl, idx) => {
        const seed = idx === 0 ? "3000000000000000001" : "3000000000000000002"
        return {
          sliceId: sl.sliceId,
          testId: sl.testId,
          sliceIndex: sl.sliceIndex,
          sliceCount: sl.sliceCount,
          plannedCases: sl.plannedCases,
          requestedCases: sl.plannedCases,
          seed,
          seedCommitment: commitSliceSeed(seed),
          matchedTests: 1,
          exitCode: idx === 0 ? 100 : 0,
          softTimedOut: false,
          cleanupFailed: false,
          junitValid: true,
          junitError: null,
          wallSeconds: 10,
          outcomes: [{ id: sl.testId, status: idx === 0 ? "failed" : "passed", durationSeconds: 9.5 }],
          junitXml: "<testsuites><testsuite/></testsuites>",
          logTail: "",
        }
      }),
      wallSeconds: 4800,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    assert.equal(attempt1RealSliceFailPlusBulkTimeout.softTimedOut, true)
    assert.equal(attempt1RealSliceFailPlusBulkTimeout.recordedFailureCount, 1)
    const sliceFailPlusTimeoutRerun = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1RealSliceFailPlusBulkTimeout }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(sliceFailPlusTimeoutRerun.ok, false)
    assert(sliceFailPlusTimeoutRerun.errors.some(e => e.includes("earlier attempt 1 recorded 1 test/slice failure")))

    const attempt1RealBulkFailPlusSliceTimeout = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [{ id: bulkTest.id, status: "failed", durationSeconds: 4.0 }],
      bulkExitCode: 100,
      bulkSoftTimedOut: false,
      bulkJunitValid: true,
      expectedSlices: entry.slices,
      sliceRecords: entry.slices.map((sl, idx) => {
        const seed = idx === 0 ? "4000000000000000001" : "4000000000000000002"
        return {
          sliceId: sl.sliceId,
          testId: sl.testId,
          sliceIndex: sl.sliceIndex,
          sliceCount: sl.sliceCount,
          plannedCases: sl.plannedCases,
          requestedCases: sl.plannedCases,
          seed,
          seedCommitment: commitSliceSeed(seed),
          matchedTests: idx === 0 ? 0 : 1,
          exitCode: idx === 0 ? 124 : 0,
          softTimedOut: idx === 0,
          cleanupFailed: false,
          junitValid: idx !== 0,
          junitError: idx === 0 ? "junit.xml was not produced" : null,
          wallSeconds: 4800,
          outcomes: idx === 0 ? [] : [{ id: sl.testId, status: "passed", durationSeconds: 9.5 }],
          junitXml: idx === 0 ? null : "<testsuites><testsuite/></testsuites>",
          logTail: "",
        }
      }),
      wallSeconds: 4800,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    assert.equal(attempt1RealBulkFailPlusSliceTimeout.softTimedOut, true)
    assert.equal(attempt1RealBulkFailPlusSliceTimeout.recordedFailureCount, 1)
    const bulkFailPlusTimeoutRerun = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1RealBulkFailPlusSliceTimeout }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(bulkFailPlusTimeoutRerun.ok, false)
    assert(bulkFailPlusTimeoutRerun.errors.some(e => e.includes("earlier attempt 1 recorded 1 test/slice failure")))

    const attempt1BulkTimeoutWithRecordedFailure = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [{ id: bulkTest.id, status: "failed", durationSeconds: 4.0 }],
      bulkExitCode: 100,
      bulkSoftTimedOut: true,
      bulkJunitValid: true,
      expectedSlices: entry.slices,
      sliceRecords: [],
      wallSeconds: 4800,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    assert.equal(attempt1BulkTimeoutWithRecordedFailure.softTimedOut, true)
    assert.equal(attempt1BulkTimeoutWithRecordedFailure.recordedFailureCount, 1)
    const bulkTimeoutFailRerun = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1BulkTimeoutWithRecordedFailure }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(bulkTimeoutFailRerun.ok, false)
    assert(bulkTimeoutFailRerun.errors.some(e => e.includes("earlier attempt 1 recorded 1 test/slice failure")))

    const attempt1SoftTimeout = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [],
      bulkExitCode: 124,
      bulkSoftTimedOut: true,
      bulkJunitValid: false,
      expectedSlices: entry.slices,
      sliceRecords: entry.slices.map((sl, idx) => {
        const seed = idx === 0 ? "5000000000000000001" : "5000000000000000002"
        return {
          sliceId: sl.sliceId,
          testId: sl.testId,
          sliceIndex: sl.sliceIndex,
          sliceCount: sl.sliceCount,
          plannedCases: sl.plannedCases,
          requestedCases: sl.plannedCases,
          seed,
          seedCommitment: commitSliceSeed(seed),
          matchedTests: 0,
          exitCode: 124,
          softTimedOut: true,
          cleanupFailed: false,
          junitValid: false,
          junitError: "junit.xml was not produced",
          wallSeconds: 4800,
          outcomes: [],
          junitXml: null,
          logTail: "",
        }
      }),
      wallSeconds: 4800,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    assert.equal(attempt1SoftTimeout.recordedFailureCount, 0)
    const timeoutReplaced = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1SoftTimeout }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(timeoutReplaced.ok, true)
    assert.equal(timeoutReplaced.shards[0]!.attempt, 2)
    assert.equal(timeoutReplaced.shards[0]!.priorAttemptsChecked, 1)

    const attempt1SliceExit100MissingJunit = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [{ id: bulkTest.id, status: "passed", durationSeconds: 4.0 }],
      bulkExitCode: 0,
      bulkSoftTimedOut: false,
      bulkJunitValid: true,
      expectedSlices: entry.slices,
      sliceRecords: entry.slices.map((sl, idx) => {
        const seed = idx === 0 ? "6000000000000000001" : "6000000000000000002"
        return {
          sliceId: sl.sliceId,
          testId: sl.testId,
          sliceIndex: sl.sliceIndex,
          sliceCount: sl.sliceCount,
          plannedCases: sl.plannedCases,
          requestedCases: sl.plannedCases,
          seed,
          seedCommitment: commitSliceSeed(seed),
          matchedTests: idx === 0 ? 0 : 1,
          exitCode: idx === 0 ? 100 : 0,
          softTimedOut: false,
          cleanupFailed: false,
          junitValid: idx !== 0,
          junitError: idx === 0 ? "junit.xml was not produced" : null,
          wallSeconds: 10,
          outcomes: idx === 0 ? [] : [{ id: sl.testId, status: "passed", durationSeconds: 9.5 }],
          junitXml: idx === 0 ? null : "<testsuites><testsuite/></testsuites>",
          logTail: "",
        }
      }),
      wallSeconds: 20,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    assert.equal(attempt1SliceExit100MissingJunit.recordedFailureCount, 1)
    const sliceExit100Rerun = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1SliceExit100MissingJunit }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(sliceExit100Rerun.ok, false)
    assert(sliceExit100Rerun.errors.some(e => e.includes("earlier attempt 1 recorded 1 test/slice failure")))

    const attempt1BulkExit100MissingJunit = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [],
      bulkExitCode: 100,
      bulkSoftTimedOut: false,
      bulkJunitValid: false,
      expectedSlices: entry.slices,
      sliceRecords: [],
      wallSeconds: 20,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    assert.equal(attempt1BulkExit100MissingJunit.recordedFailureCount, 1)
    const bulkExit100Rerun = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1BulkExit100MissingJunit }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(bulkExit100Rerun.ok, false)
    assert(bulkExit100Rerun.errors.some(e => e.includes("earlier attempt 1 recorded 1 test/slice failure")))

    const attempt1InfraCrashNoJunit = buildPublicShardProjection({
      shard: 0,
      shardCount: 1,
      commitSha: TEST_SHA,
      runId: TEST_RUN_ID,
      expectedBulk: entry.unslicedTests,
      bulkOutcomes: [],
      bulkExitCode: 1,
      bulkSoftTimedOut: false,
      bulkJunitValid: false,
      expectedSlices: entry.slices,
      sliceRecords: [],
      wallSeconds: 20,
      privateMeta: stubPrivateMeta(0),
    }).publicResult

    assert.equal(attempt1InfraCrashNoJunit.recordedFailureCount, 0)
    const infraReplaced = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 1, result: attempt1InfraCrashNoJunit }, { attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(infraReplaced.ok, true)

    const lostMachineReplaced = verifyDeepPropertyResults(
      manifest,
      new Map([[0, [{ attempt: 2, result: attempt2Pass }]]]),
      TEST_RUN_ID,
    )
    assert.equal(lostMachineReplaced.ok, true)
    assert.equal(lostMachineReplaced.shards[0]!.attempt, 2)
  })

  test("failing slice keeps its raw random seed and test name encrypted-only and CLI verify reads all attempts", async () => {
    const tmp = mkdtempSync(join(tmpdir(), "norn-deep-prop-enc-"))
    try {
      const { publicKey, privateKey } = generateKeyPairSync("rsa", {
        modulusLength: 3072,
        publicKeyEncoding: { type: "spki", format: "pem" },
        privateKeyEncoding: { type: "pkcs8", format: "pem" },
      })
      const parsedPub = await parseSpkiPublicKeyPem(publicKey)
      const pubPath = join(tmp, "pub.pem")
      const privPath = join(tmp, "priv.pem")
      writeFileSync(pubPath, publicKey, "utf8")
      writeFileSync(privPath, privateKey, "utf8")

      const splitTest = makeCompiledFromId("norn-api runtime::startup::tests::secret_fail_canary")
      const shards = planShardsAndSlices(
        [splitTest],
        1,
        [{ id: splitTest.id, slices: 2, totalCases: 2000, estTotalSec: 4000 }],
        {},
      )
      const manifest: DeepPropertyManifest = {
        schemaVersion: 2,
        commitSha: TEST_SHA,
        buildSeconds: 180,
        buildWorkspaceDir: tmp,
        profile: "nightly-test",
        debugAssertionsVerified: true,
        overflowChecksVerified: true,
        shardCount: 1,
        totalTests: 1,
        totalUnslicedTests: 0,
        totalSlicedTests: 1,
        totalSlices: 2,
        shards,
      }
      const manifestPath = join(tmp, "manifest.json")
      writeFileSync(manifestPath, JSON.stringify(manifest), "utf8")

      const failSeed = generateRandomSliceSeed()
      const passSeed = generateRandomSliceSeed()
      const sliceRecords: PrivateSliceRunRecord[] = [
        {
          sliceId: shards[0]!.slices[0]!.sliceId,
          testId: splitTest.id,
          sliceIndex: 0,
          sliceCount: 2,
          plannedCases: 1000,
          requestedCases: 1000,
          seed: failSeed,
          seedCommitment: commitSliceSeed(failSeed),
          matchedTests: 1,
          exitCode: 100,
          softTimedOut: false,
          cleanupFailed: false,
          junitValid: true,
          junitError: null,
          wallSeconds: 12.0,
          outcomes: [{ id: splitTest.id, status: "failed", durationSeconds: 11.2 }],
          junitXml: "<testsuites><testsuite/></testsuites>",
          logTail: "PANIC_CANARY_42",
        },
        {
          sliceId: shards[0]!.slices[1]!.sliceId,
          testId: splitTest.id,
          sliceIndex: 1,
          sliceCount: 2,
          plannedCases: 1000,
          requestedCases: 1000,
          seed: passSeed,
          seedCommitment: commitSliceSeed(passSeed),
          matchedTests: 1,
          exitCode: 0,
          softTimedOut: false,
          cleanupFailed: false,
          junitValid: true,
          junitError: null,
          wallSeconds: 10.0,
          outcomes: [{ id: splitTest.id, status: "passed", durationSeconds: 9.5 }],
          junitXml: "<testsuites><testsuite/></testsuites>",
          logTail: "",
        },
      ]

      const privPayload: PrivateShardReport = {
        schemaVersion: 2,
        shard: 0,
        shardCount: 1,
        commitSha: TEST_SHA,
        runId: TEST_RUN_ID,
        exitCode: 100,
        softTimedOut: false,
        cleanupFailed: false,
        junitValid: true,
        wallSeconds: 22.0,
        bulk: {
          expectedIds: [],
          missingIds: [],
          duplicateIds: [],
          unexpectedIds: [],
          exitCode: 0,
          softTimedOut: false,
          cleanupFailed: false,
          junitValid: true,
          junitError: null,
          wallSeconds: 0,
          outcomes: [],
          junitXml: null,
          logTail: "",
        },
        slices: sliceRecords,
      }

      const aad = `${DEEP_PROPERTY_ENCRYPTED_FORMAT}:shard-0:${TEST_SHA}:${TEST_RUN_ID}`
      const inner = await encryptPrivateReport(privPayload, publicKey, aad)
      const envJson = `${JSON.stringify({ ...inner.envelope, format: DEEP_PROPERTY_ENCRYPTED_FORMAT }, null, 2)}\n`
      const proj = buildPublicShardProjection({
        shard: 0,
        shardCount: 1,
        commitSha: TEST_SHA,
        runId: TEST_RUN_ID,
        expectedBulk: [],
        bulkOutcomes: [],
        bulkExitCode: 0,
        bulkSoftTimedOut: false,
        bulkJunitValid: true,
        expectedSlices: shards[0]!.slices,
        sliceRecords,
        wallSeconds: 22.0,
        minFreeDiskMiB: 21000,
        privateMeta: {
          filename: "private-shard-0.enc.json",
          format: DEEP_PROPERTY_ENCRYPTED_FORMAT,
          alg: ENCRYPTED_REPORT_ALG,
          keyFingerprint: parsedPub.keyFingerprint,
          sha256: sha256Hex(envJson),
          bytes: Buffer.byteLength(envJson, "utf8"),
        },
      })

      assert.equal(proj.publicResult.timingsRedacted, true)
      assert.deepEqual(proj.publicResult.sliceResults, [])
      const pubText = JSON.stringify(proj.publicResult)
      assert(!pubText.includes("secret_fail_canary"))
      assert(!pubText.includes(failSeed))
      assert(!pubText.includes(passSeed))
      assert(!pubText.includes("PANIC_CANARY_42"))

      const shardsDir = join(tmp, "shards")
      const attempt1Dir = join(shardsDir, "deep-property-shard-0-attempt-1")
      mkdirSync(attempt1Dir, { recursive: true })
      const encPath = join(attempt1Dir, "private-shard-0.enc.json")
      writeFileSync(encPath, envJson, "utf8")
      writeFileSync(join(attempt1Dir, "shard-0.json"), JSON.stringify(proj.publicResult), "utf8")

      const collected = collectShardAttemptDirs(shardsDir)
      assert.equal(collected.get(0)?.length, 1)
      assert.equal(collected.get(0)?.[0]?.attempt, 1)

      const reportOut = join(tmp, "report.json")
      const summaryOut = join(tmp, "summary.md")
      const rc = await Effect.runPromise(
        runDeepPropertyCli([
          "verify",
          "--manifest",
          manifestPath,
          "--shards-dir",
          shardsDir,
          "--public-key",
          pubPath,
          "--run-id",
          TEST_RUN_ID,
          "--out",
          reportOut,
          "--summary",
          summaryOut,
        ]),
      )
      assert.equal(rc, 1)
      const reportRaw = readFileSync(reportOut, "utf8")
      const summaryRaw = readFileSync(summaryOut, "utf8")
      for (const forbidden of ["secret_fail_canary", failSeed, passSeed, "PANIC_CANARY_42"]) {
        assert(!reportRaw.includes(forbidden))
        assert(!summaryRaw.includes(forbidden))
      }

      const prevGh = process.env.GITHUB_ACTIONS
      try {
        process.env.GITHUB_ACTIONS = "true"
        const blocked = await Effect.runPromise(
          runDeepPropertyCli(["decrypt", "--in", encPath, "--key", privPath]),
        )
        assert.equal(blocked, 1)

        delete process.env.GITHUB_ACTIONS
        const origWrite = process.stdout.write.bind(process.stdout)
        let captured = ""
        process.stdout.write = ((chunk: string | Uint8Array) => {
          captured += typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8")
          return true
        }) as typeof process.stdout.write
        try {
          const decCode = await Effect.runPromise(
            runDeepPropertyCli(["decrypt", "--in", encPath, "--key", privPath]),
          )
          assert.equal(decCode, 0)
        } finally {
          process.stdout.write = origWrite
        }
        const decObj = JSON.parse(captured) as PrivateShardReport
        assert.equal(decObj.slices[0]!.seed, failSeed)
        assert.equal(decObj.slices[0]!.logTail, "PANIC_CANARY_42")
      } finally {
        if (prevGh !== undefined) process.env.GITHUB_ACTIONS = prevGh
        else delete process.env.GITHUB_ACTIONS
      }
    } finally {
      rmSync(tmp, { recursive: true, force: true })
    }
  })

  test("soft timeout escalates SIGINT to SIGKILL and nightly.yml enforces 10 shards, separate manifest artifact, and peak concurrency <= 20", async () => {
    const tmp = mkdtempSync(join(tmpdir(), "norn-deep-prop-timeout-"))
    try {
      const log = join(tmp, "coop.log")
      const res = await Effect.runPromise(
        runToPrivateLogFileWithSoftTimeout(
          ["sh", "-c", "trap 'echo GOT_INT; exit 0' INT; while true; do sleep 0.05; done"],
          tmp,
          { PATH: process.env.PATH ?? "/usr/bin:/bin", GITHUB_TOKEN: "strip-me" },
          log,
          { softTimeoutMs: 120, interruptGraceMs: 1500, termGraceMs: 300, killGraceMs: 500 },
        ),
      )
      assert.equal(res.softTimedOut, true)
      assert.notEqual(res.exitCode, 0)
      assert(readFileSync(log, "utf8").includes("GOT_INT"))
    } finally {
      rmSync(tmp, { recursive: true, force: true })
    }

    const cleaned = sanitizeMeasurementChildEnv({ PATH: "/bin", GITHUB_TOKEN: "a", ACTIONS_ID_TOKEN_REQUEST_URL: "b" })
    assert.equal(cleaned.GITHUB_TOKEN, undefined)
    assert.equal(cleaned.ACTIONS_ID_TOKEN_REQUEST_URL, undefined)

    const listParsed = parseNextestListJson(
      {
        "rust-suites": {
          "norn-api": {
            "binary-id": "norn-api",
            "package-name": "norn-api",
            "binary-name": "norn-api",
            kind: "lib",
            testcases: { "m::t1": { ignored: false, "filter-match": { status: "matches" } } },
          },
        },
      },
      new Map(),
    )
    assert.equal(listParsed.length, 1)
    assert(buildShardFilterExpr(listParsed).includes("package(=norn-api)"))

    const startupSrc = readFileSync(join(REPO, "crates/norn-api/src/runtime/startup.rs"), "utf8")
    assert.equal(extractDeclaredBudgetsFromSource(startupSrc).get("an_installed_pack_starts_and_a_change_is_checked_in_full"), 16)

    const cargoToml = readFileSync(join(REPO, "Cargo.toml"), "utf8")
    assert(cargoToml.includes("[profile.nightly-test]"))
    assert(cargoToml.includes("debug-assertions = true"))
    assert(cargoToml.includes("overflow-checks = true"))
    const testPkgOverrides = [...cargoToml.matchAll(/^\[profile\.test\.package\.([A-Za-z0-9_-]+)\]$/gm)].map(m => m[1]!)
    assert(testPkgOverrides.length >= 11)
    for (const pkg of testPkgOverrides) {
      const escaped = pkg.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
      const match = new RegExp(`^\\[profile\\.nightly-test\\.package\\.${escaped}\\]\\n([^\\[]*)`, "m").exec(cargoToml)
      assert(match !== null, `Cargo.toml missing [profile.nightly-test.package.${pkg}] override`)
      assert(match[1]!.includes("opt-level = 2"), `nightly-test override for ${pkg} must set opt-level = 2`)
      assert(!match[1]!.includes("debug-assertions = false"))
      assert(!match[1]!.includes("overflow-checks = false"))
    }

    const nightly = readFileSync(join(REPO, ".github/workflows/nightly.yml"), "utf8")
    assert(nightly.includes("deep-property-build:"))
    assert(nightly.includes("deep-property-shard:"))
    assert(nightly.includes("deep-property-verify:"))
    assert(nightly.includes("deep-property-manifest-attempt-"))
    assert(nightly.includes("deep-property-archive-attempt-"))
    assert(nightly.includes("needs: [deep-property-build, group]"))
    assert(nightly.includes("max-parallel: 10"))
    assert(nightly.includes("shard: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]"))
    assert(nightly.includes('--run-id "${{ github.run_id }}"'))
    assert(nightly.includes("private-shard-${{ matrix.shard }}.enc.json"))
    assert(nightly.includes("deep-property-verify, spock-protocols"))
    assert(!nightly.includes(".xml"))

    const verifySection = nightly.slice(nightly.indexOf("  deep-property-verify:"), nightly.indexOf("  spock-protocols:"))
    assert(verifySection.includes("deep-property-manifest-attempt-*"))
    assert(!verifySection.includes("deep-property-archive-attempt"))

    const concurrency = computeWorkflowMaxConcurrency(nightly)
    assert.equal(concurrency.jobWidths["deep-property-shard"], 10)
    assert.equal(concurrency.jobWidths["mutants-shard"], 5)
    assert.equal(concurrency.jobWidths["group"], 6)
    assert(
      concurrency.maxConcurrentJobs <= MAX_NIGHTLY_CONCURRENT_MACHINES,
      `nightly.yml peak concurrent machines ${concurrency.maxConcurrentJobs} exceeds ${MAX_NIGHTLY_CONCURRENT_MACHINES} (${concurrency.criticalJobs.join(", ")})`,
    )
    const tooManyShardsYaml = nightly
      .replace("max-parallel: 10", "max-parallel: 11")
      .replace("shard: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]", "shard: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]")
    assert(computeWorkflowMaxConcurrency(tooManyShardsYaml).maxConcurrentJobs > MAX_NIGHTLY_CONCURRENT_MACHINES)
    const missingGroupGateYaml = nightly.replace("needs: [deep-property-build, group]", "needs: [deep-property-build]")
    assert(computeWorkflowMaxConcurrency(missingGroupGateYaml).maxConcurrentJobs > MAX_NIGHTLY_CONCURRENT_MACHINES)
    const uncappedDynamicYaml = nightly.replace("      max-parallel: 5\n      matrix:\n        shard: ${{ fromJSON(", "      matrix:\n        shard: ${{ fromJSON(")
    assert(computeWorkflowMaxConcurrency(uncappedDynamicYaml).maxConcurrentJobs > MAX_NIGHTLY_CONCURRENT_MACHINES)

    assert.deepEqual(verifyCargoTomlNightlyTestOverrides(cargoToml), [])
    const badCargo = "[profile.test.package.norn-foo]\nopt-level = 1\n[profile.nightly-test]\ninherits = \"test\"\n"
    assert(verifyCargoTomlNightlyTestOverrides(badCargo).some(e => e.includes("missing [profile.nightly-test.package.norn-foo]")))

    const goodVerbose = [
      "Running `rustc --crate-name norn_canonical src/lib.rs -C opt-level=2 -C debug-assertions=on`",
      "Running `rustc --crate-name norn_api src/lib.rs -C opt-level=2 -C debug-assertions=on -C overflow-checks=on`",
    ].join("\n")
    assert.deepEqual(verifyArchiveBuildProfileFlags(goodVerbose, ["norn-canonical", "norn-api"]), [])
    const badVerbose = [
      "Running `rustc --crate-name norn_canonical src/lib.rs -C opt-level=3 -C debug-assertions=on`",
      "Running `rustc --crate-name norn_api src/lib.rs -C opt-level=1 -C debug-assertions=on -C overflow-checks=off`",
    ].join("\n")
    const flagErrs = verifyArchiveBuildProfileFlags(badVerbose, ["norn-canonical", "norn-api", "norn-cell"])
    assert(flagErrs.some(e => e.includes("norn-canonical") && e.includes("opt-level=2")))
    assert(flagErrs.some(e => e.includes("norn-api") && e.includes("overflow-checks disabled")))
    assert(flagErrs.some(e => e.includes("missing rustc invocation") && e.includes("norn-cell")))
  })

  test("no script under scripts/ leaves an unexecuted runMain(...) call", () => {
    const repoViolations = findUnexecutedRunMainCallsInDir(join(REPO, "scripts"))
    assert.deepEqual(repoViolations, [])

    const bareHit = findUnexecutedRunMainCallsInSource(
      "synthetic.ts",
      "if (import.meta.main) {\n  runMain(runCli(process.argv.slice(2)))\n}\n",
    )
    assert.equal(bareHit.length, 1)
    assert(bareHit[0]!.includes("unexecuted runMain"))

    const awaitBareHit = findUnexecutedRunMainCallsInSource(
      "synthetic.ts",
      "if (import.meta.main) {\n  await runMain(runCli(process.argv.slice(2)))\n}\n",
    )
    assert.equal(awaitBareHit.length, 1)

    const lineCommentApostrophe = findUnexecutedRunMainCallsInSource(
      "synthetic.ts",
      "// don't ignore unexecuted calls\nif (import.meta.main) {\n  runMain(runCli())\n}\nconst after = 'ok'\n",
    )
    assert.equal(lineCommentApostrophe.length, 1)
    assert(lineCommentApostrophe[0]!.includes(":3:"))

    const blockCommentApostrophe = findUnexecutedRunMainCallsInSource(
      "synthetic.ts",
      "/* it's a comment */\nif (import.meta.main) {\n  runMain(runCli())\n}\nconst after = 'ok'\n",
    )
    assert.equal(blockCommentApostrophe.length, 1)
    assert(blockCommentApostrophe[0]!.includes(":3:"))

    const commentedAndQuoted = findUnexecutedRunMainCallsInSource(
      "synthetic.ts",
      "// runMain(ignored())\n/* runMain(alsoIgnored()) */\nconst label = \"runMain(inString())\"\n",
    )
    assert.deepEqual(commentedAndQuoted, [])
  })

  test("every repo script and static file referenced by deep-property exists in the real checkout", () => {
    const importerCmd = interopImporterCommand(REPO, "/tmp/out")
    const importerScript = importerCmd[1]!
    assert(isRegularFile(importerScript), `missing interop importer script: ${importerScript}`)

    const requiredRepoFiles = [
      "Cargo.toml",
      ".config/nextest.toml",
      "scripts/ci/deep-property.ts",
      "scripts/ci/task-env.ts",
      "scripts/ci/test-tiers.ts",
      "scripts/ci/mutants-report.pub.pem",
      "scripts/importers/erpnext-runtime.ts",
      "scripts/importers/erpnext-runtime.lock.json",
    ]
    for (const rel of requiredRepoFiles) {
      assert(isRegularFile(join(REPO, rel)), `missing required repo file: ${rel}`)
    }

    const scriptSrc = readFileSync(join(REPO, "scripts/ci/deep-property.ts"), "utf8")
    assert(scriptSrc.includes('from "./task-env.ts"'))
    assert(!scriptSrc.includes("function prepareInterop("))
    for (const match of scriptSrc.matchAll(/["'`]((?:scripts|\.config|\.github)\/[A-Za-z0-9._/-]+)["'`]/g)) {
      const rel = match[1]!
      assert(isRegularFile(join(REPO, rel)), `deep-property.ts references non-existent repo file: ${rel}`)
    }
  })

  test("subprocess CLI invocation covers build, run, verify (empty, recorded-failure, complete), and decrypt (CI guard + offline)", async () => {
    const tmp = mkdtempSync(join(tmpdir(), "norn-deep-prop-cli-e2e-"))
    try {
      const cliScript = join(REPO, "scripts/ci/deep-property.ts")
      const runSub = (args: readonly string[], envOverrides?: Readonly<Record<string, string | undefined>>, cwd = tmp) => {
        const env: Record<string, string> = {}
        for (const [k, v] of Object.entries(process.env)) {
          if (v !== undefined) env[k] = v
        }
        delete env.GITHUB_ACTIONS
        delete env.GITHUB_STEP_SUMMARY
        if (envOverrides) {
          for (const [k, v] of Object.entries(envOverrides)) {
            if (v === undefined) delete env[k]
            else env[k] = v
          }
        }
        return Bun.spawnSync(["bun", cliScript, ...args], { cwd, env, stdout: "pipe", stderr: "pipe" })
      }

      const buildMissingFlag = runSub(["build"])
      assert.equal(buildMissingFlag.exitCode, 2)

      const { publicKey, privateKey } = generateKeyPairSync("rsa", {
        modulusLength: 3072,
        publicKeyEncoding: { type: "spki", format: "pem" },
        privateKeyEncoding: { type: "pkcs8", format: "pem" },
      })
      const pubPath = join(tmp, "pub.pem")
      const privPath = join(tmp, "priv.pem")
      writeFileSync(pubPath, publicKey, "utf8")
      writeFileSync(privPath, privateKey, "utf8")

      const fakeRepo = join(tmp, "repo")
      mkdirSync(join(fakeRepo, ".config"), { recursive: true })
      copyFileSync(join(REPO, ".config/nextest.toml"), join(fakeRepo, ".config/nextest.toml"))
      const preseededFixtureDir = join(tmp, "interop-fixture")
      mkdirSync(preseededFixtureDir, { recursive: true })
      const fakeArchive = join(tmp, "fake-archive.tar.zst")
      writeFileSync(fakeArchive, "stub-archive", "utf8")

      const bulkTest = makeCompiledFromId("norn-api alpha::bulk_cli")
      const splitTest = makeCompiledFromId("norn-api::suites carried_markings::a_marking_answers_the_same_wherever_it_is_stated")
      const shards = planShardsAndSlices(
        [splitTest, bulkTest],
        1,
        [{ id: splitTest.id, slices: 2, totalCases: 2000, estTotalSec: 3800 }],
        {},
      )
      const manifest: DeepPropertyManifest = {
        schemaVersion: 2,
        commitSha: TEST_SHA,
        buildSeconds: 10,
        buildWorkspaceDir: fakeRepo,
        profile: "nightly-test",
        debugAssertionsVerified: true,
        overflowChecksVerified: true,
        shardCount: 1,
        totalTests: 2,
        totalUnslicedTests: 1,
        totalSlicedTests: 1,
        totalSlices: 2,
        shards,
      }
      const manifestPath = join(tmp, "manifest.json")
      writeFileSync(manifestPath, JSON.stringify(manifest), "utf8")

      const emptyShardsDir = join(tmp, "empty-shards")
      mkdirSync(emptyShardsDir, { recursive: true })
      const emptyVerify = runSub([
        "verify",
        "--manifest",
        manifestPath,
        "--shards-dir",
        emptyShardsDir,
        "--public-key",
        pubPath,
        "--run-id",
        TEST_RUN_ID,
        "--out",
        join(tmp, "empty-report.json"),
      ])
      assert.equal(emptyVerify.exitCode, 1)

      const fakeBinDir = join(tmp, "bin")
      mkdirSync(fakeBinDir, { recursive: true })
      const observedEnvLog = join(tmp, "observed-env.jsonl")
      const fakeNextestPath = join(fakeBinDir, "cargo-nextest")
      writeFileSync(
        fakeNextestPath,
        [
          "#!/usr/bin/env bun",
          'import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"',
          'import { join } from "node:path"',
          "const argv = process.argv.slice(2)",
          'if (argv[0] === "--version") {',
          '  console.log("cargo-nextest 0.9.152")',
          "  process.exit(0)",
          "}",
          'const cfgIdx = argv.indexOf("--config-file")',
          "const cfgPath = argv[cfgIdx + 1]!",
          'const cfgText = readFileSync(cfgPath, "utf8")',
          'const dirMatch = /dir\\s*=\\s*"([^"]+)"/.exec(cfgText)',
          "const storeRel = dirMatch![1]!",
          'const exprIdx = argv.indexOf("-E")',
          "const expr = argv[exprIdx + 1]!",
          'const ttIdx = argv.indexOf("--test-threads")',
          "const testThreads = ttIdx >= 0 ? argv[ttIdx + 1] : null",
          'const isSlice = expr.includes("carried_markings")',
          "const startedAtMs = Date.now()",
          "await Bun.sleep(150)",
          "const finishedAtMs = Date.now()",
          `appendFileSync(${JSON.stringify(observedEnvLog)}, JSON.stringify({ isSlice, seed: process.env.HEGEL_SEED ?? null, cases: process.env.HEGEL_TEST_CASES ?? null, fixtureDir: process.env.NORN_UPSTREAM_FIXTURE_DIR ?? null, testThreads, startedAtMs, finishedAtMs }) + "\\n")`,
          'const junitDir = join(process.cwd(), storeRel, "ci")',
          "mkdirSync(junitDir, { recursive: true })",
          "const tc = isSlice",
          '  ? \'<testcase classname="norn-api::suites" name="carried_markings::a_marking_answers_the_same_wherever_it_is_stated" time="0.25"/>\'',
          '  : \'<testcase classname="norn-api" name="alpha::bulk_cli" time="0.15"/>\'',
          'writeFileSync(join(junitDir, "junit.xml"), `<?xml version="1.0"?><testsuites><testsuite name="s">${tc}</testsuite></testsuites>`)',
          "process.exit(0)",
        ].join("\n"),
        "utf8",
      )
      chmodSync(fakeNextestPath, 0o755)

      const runShardsRoot = join(tmp, "run-shards")
      const attempt2Dir = join(runShardsRoot, "deep-property-shard-0-attempt-2")
      const runRes = runSub(
        [
          "run",
          "--shard",
          "0",
          "--manifest",
          manifestPath,
          "--archive",
          fakeArchive,
          "--public-key",
          pubPath,
          "--run-id",
          TEST_RUN_ID,
          "--out-dir",
          attempt2Dir,
        ],
        {
          PATH: `${fakeBinDir}:${process.env.PATH ?? "/usr/bin:/bin"}`,
          HEGEL_SEED: "9999999",
          NORN_UPSTREAM_FIXTURE_DIR: preseededFixtureDir,
        },
        fakeRepo,
      )
      assert.equal(runRes.exitCode, 0, new TextDecoder().decode(runRes.stderr))

      const observed = readFileSync(observedEnvLog, "utf8")
        .trim()
        .split("\n")
        .map(
          line =>
            JSON.parse(line) as {
              isSlice: boolean
              seed: string | null
              cases: string | null
              fixtureDir: string | null
              testThreads: string | null
              startedAtMs: number
              finishedAtMs: number
            },
        )
      const observedSlices = observed.filter(o => o.isSlice)
      const observedBulk = observed.filter(o => !o.isSlice)
      assert.equal(observedSlices.length, 2)
      assert.equal(observedBulk.length, 1)
      assert.equal(observedBulk[0]!.seed, null)
      assert.equal(observedBulk[0]!.cases, "2000")
      assert.equal(observedBulk[0]!.fixtureDir, preseededFixtureDir)
      assert.equal(observedBulk[0]!.testThreads, "1")
      assert(observedSlices[0]!.seed !== null && observedSlices[1]!.seed !== null)
      assert.notEqual(observedSlices[0]!.seed, observedSlices[1]!.seed)
      assert.equal(observedSlices[0]!.cases, "1000")
      assert.equal(observedSlices[0]!.fixtureDir, preseededFixtureDir)
      assert.equal(observedSlices[0]!.testThreads, null)
      const earliestSliceFinish = Math.min(...observedSlices.map(s => s.finishedAtMs))
      assert(
        observedBulk[0]!.startedAtMs < earliestSliceFinish,
        "bulk run must start concurrently alongside slices rather than waiting for all slices to finish",
      )

      const replanOutDir = join(tmp, "replanned")
      const replanRes = runSub([
        "replan",
        "--in-manifest",
        manifestPath,
        "--out-dir",
        replanOutDir,
        "--shards",
        "1",
      ])
      assert.equal(replanRes.exitCode, 1)

      const goodVerify = runSub([
        "verify",
        "--manifest",
        manifestPath,
        "--shards-dir",
        runShardsRoot,
        "--public-key",
        pubPath,
        "--run-id",
        TEST_RUN_ID,
        "--out",
        join(tmp, "good-report.json"),
      ])
      assert.equal(goodVerify.exitCode, 0, new TextDecoder().decode(goodVerify.stderr))

      const encPath = join(attempt2Dir, "private-shard-0.enc.json")
      const decryptInCi = runSub(["decrypt", "--in", encPath, "--key", privPath], { GITHUB_ACTIONS: "true" })
      assert.equal(decryptInCi.exitCode, 1)

      const decryptOffline = runSub(["decrypt", "--in", encPath, "--key", privPath])
      assert.equal(decryptOffline.exitCode, 0, new TextDecoder().decode(decryptOffline.stderr))
      const decReport = JSON.parse(new TextDecoder().decode(decryptOffline.stdout)) as PrivateShardReport
      const decSeeds = decReport.slices.map(s => s.seed).sort()
      assert.deepEqual(decSeeds, observedSlices.map(s => s.seed!).sort())

      const parsedPub = await parseSpkiPublicKeyPem(publicKey)
      const failPriv: PrivateShardReport = {
        ...decReport,
        exitCode: 100,
        bulk: { ...decReport.bulk, exitCode: 100, outcomes: [{ id: bulkTest.id, status: "failed", durationSeconds: 0.2 }] },
      }
      const aad = `${DEEP_PROPERTY_ENCRYPTED_FORMAT}:shard-0:${TEST_SHA}:${TEST_RUN_ID}`
      const failEnc = await encryptPrivateReport(failPriv, publicKey, aad)
      const failEnvJson = `${JSON.stringify({ ...failEnc.envelope, format: DEEP_PROPERTY_ENCRYPTED_FORMAT }, null, 2)}\n`
      const failProj = buildPublicShardProjection({
        shard: 0,
        shardCount: 1,
        commitSha: TEST_SHA,
        runId: TEST_RUN_ID,
        expectedBulk: shards[0]!.unslicedTests,
        bulkOutcomes: [{ id: bulkTest.id, status: "failed", durationSeconds: 0.2 }],
        bulkExitCode: 100,
        bulkSoftTimedOut: false,
        bulkJunitValid: true,
        expectedSlices: shards[0]!.slices,
        sliceRecords: [],
        wallSeconds: 1,
        privateMeta: {
          filename: "private-shard-0.enc.json",
          format: DEEP_PROPERTY_ENCRYPTED_FORMAT,
          alg: ENCRYPTED_REPORT_ALG,
          keyFingerprint: parsedPub.keyFingerprint,
          sha256: sha256Hex(failEnvJson),
          bytes: Buffer.byteLength(failEnvJson, "utf8"),
        },
      })
      const attempt1Dir = join(runShardsRoot, "deep-property-shard-0-attempt-1")
      mkdirSync(attempt1Dir, { recursive: true })
      writeFileSync(join(attempt1Dir, "private-shard-0.enc.json"), failEnvJson, "utf8")
      writeFileSync(join(attempt1Dir, "shard-0.json"), JSON.stringify(failProj.publicResult), "utf8")

      const failVerify = runSub([
        "verify",
        "--manifest",
        manifestPath,
        "--shards-dir",
        runShardsRoot,
        "--public-key",
        pubPath,
        "--run-id",
        TEST_RUN_ID,
        "--out",
        join(tmp, "fail-report.json"),
      ])
      assert.equal(failVerify.exitCode, 1)
    } finally {
      rmSync(tmp, { recursive: true, force: true })
    }
  })
})
