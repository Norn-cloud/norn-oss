import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import {
  Arbitrary,
  Effect,
  Schema,
  checkContract,
  checkOracle,
  checkProperty,
  literals,
} from "../../tools/norn-ts/test/property.ts"
import { SHARD_1_CRATES, workspacePackages } from "./affected.ts"
import { Result } from "./lib/runtime.ts"
import { completeRivetCampaign } from "./rivet.ts"
import { activePackagesFromScope } from "./rust-nextest.ts"
import {
  REPO,
  type RustTestCase,
  buildRustNextestFilter,
  classifyRustSource,
  parseTestProfile,
  parseTestTier,
  resolveEffectiveTestTier,
  scanWorkspaceTests,
  selectTsTestFiles,
  verifyInventoryAndParity,
  verifySimulationInventory,
  verifySimulationJob,
} from "./test-tiers.ts"

function evalNextestFilter(expr: string, tc: RustTestCase): boolean {
  let pos = 0
  const len = expr.length

  const skipWs = () => {
    while (pos < len && /\s/.test(expr[pos]!)) pos += 1
  }

  const consume = (literal: string): boolean => {
    skipWs()
    if (expr.startsWith(literal, pos)) {
      pos += literal.length
      return true
    }
    return false
  }

  const parseOr = (): boolean => {
    let acc = parseAnd()
    while (consume("|")) {
      const rhs = parseAnd()
      acc = acc || rhs
    }
    return acc
  }

  const parseAnd = (): boolean => {
    let acc = parseUnary()
    while (consume("&")) {
      const rhs = parseUnary()
      acc = acc && rhs
    }
    return acc
  }

  const parseUnary = (): boolean => {
    skipWs()
    if (consume("not(")) {
      const inner = parseOr()
      assert.ok(consume(")"), `expected ')' after not(...) at ${pos}`)
      return !inner
    }
    if (consume("(")) {
      const inner = parseOr()
      assert.ok(consume(")"), `expected ')' at ${pos}`)
      return inner
    }
    return parseAtom()
  }

  const parseAtom = (): boolean => {
    skipWs()
    if (consume("all()")) return true
    if (consume("none()")) return false
    if (consume("package(=")) {
      const end = expr.indexOf(")", pos)
      assert.ok(end >= 0, "unterminated package(=...)")
      const pkg = expr.slice(pos, end)
      pos = end + 1
      return tc.package === pkg
    }
    if (consume("kind(=")) {
      const end = expr.indexOf(")", pos)
      assert.ok(end >= 0, "unterminated kind(=...)")
      const kind = expr.slice(pos, end)
      pos = end + 1
      return tc.targetKind === kind
    }
    if (consume("binary(=")) {
      const end = expr.indexOf(")", pos)
      assert.ok(end >= 0, "unterminated binary(=...)")
      const bin = expr.slice(pos, end)
      pos = end + 1
      return tc.targetName === bin
    }
    if (consume("test(/")) {
      let end = pos
      while (end < len) {
        if (expr[end] === "\\") {
          end += 2
          continue
        }
        if (expr[end] === "/" && expr[end + 1] === ")") break
        end += 1
      }
      assert.ok(end < len, "unterminated test(/.../)")
      const pattern = expr.slice(pos, end)
      pos = end + 2
      return new RegExp(pattern).test(tc.fullName)
    }
    assert.fail(`unexpected nextest filter token at ${pos}: ${expr.slice(pos, pos + 40)}`)
  }

  const result = parseOr()
  skipWs()
  assert.equal(pos, len, `trailing nextest filter text at ${pos}: ${expr.slice(pos, pos + 40)}`)
  return result
}

const inventory = Effect.runSync(scanWorkspaceTests(REPO))

describe("test-tiers inventory, filterset parity, and workflow wiring", () => {
  test("full workspace inventory and workflow parity pass with zero errors", () =>
    Effect.runPromise(
      checkContract(
        "workspace inventory and workflow parity",
        [REPO] as const,
        root => verifyInventoryAndParity(root, { checkWorkflows: true }),
        (root, report) =>
          Effect.map(workspacePackages(root), packages => {
            assert.deepEqual(report.errors, [])
            assert.equal(report.ok, true)
            assert.ok(packages.length > 0)
            assert.deepEqual(inventory.rustPackages, packages)
            assert.equal(report.summary.rustPackages, packages.length)
            assert.ok(report.summary.rustFastOnly > 0)
            assert.ok(report.summary.rustHeavyOnly > 0)
            assert.ok(report.summary.rustLibBinHeavy > 0)
            assert.equal(report.summary.rustReleaseEvidenceHeavy, inventory.releaseEvidence.length)
            assert.ok(report.summary.authoringFast > 0)
            assert.ok(report.summary.authoringHeavy > 0)
            assert.ok(report.summary.sdkFast > 0)
            assert.ok(report.summary.sdkHeavy > 0)
          }),
      ),
    ),
  )

  test("emitted nextest fast and heavy filters form an exact covering over every active Rust test across lib, bin, and test targets", () => {
    const active = inventory.rustTests.filter(t => !t.ignored)
    const fastFilter = buildRustNextestFilter(inventory, "fast")!
    const heavyFilter = buildRustNextestFilter(inventory, "heavy")!
    const allFilter = buildRustNextestFilter(inventory, "all")
    assert.equal(allFilter, null)

    return Effect.runPromise(
      checkOracle(
        "nextest fast/heavy filter parity on every active workspace test",
        active,
        {
          oracle: tc =>
            Effect.succeed({
              inFast: tc.bucket === "fast" || tc.bucket === "release-evidence-heavy",
              inHeavy: tc.bucket === "heavy" || tc.bucket === "release-evidence-heavy",
              covered: true,
              overlapOnlyReleaseEvidence: tc.bucket === "release-evidence-heavy",
            }),
          subject: tc =>
            Effect.sync(() => {
              const inFast = evalNextestFilter(fastFilter, tc)
              const inHeavy = evalNextestFilter(heavyFilter, tc)
              return {
                inFast,
                inHeavy,
                covered: inFast || inHeavy,
                overlapOnlyReleaseEvidence: inFast && inHeavy,
              }
            }),
        },
      ),
    )
  })

  test("heavy filter covers critical lib, bin, simulation, DPOR, VOPR, and pack_mbt properties without --test suites blind spots", () => {
    const heavyFilter = buildRustNextestFilter(inventory, "heavy")!
    const fastFilter = buildRustNextestFilter(inventory, "fast")!
    const active = inventory.rustTests.filter(t => !t.ignored)

    const requiredHeavyTargets: readonly { readonly pkg: string; readonly kind: "lib" | "bin" | "test"; readonly needle: string }[] = [
      { pkg: "norn-cell", kind: "lib", needle: "suites::reactive_query" },
      { pkg: "norn-cli", kind: "bin", needle: "" },
      { pkg: "norn-checker", kind: "lib", needle: "" },
      { pkg: "norn-kernel", kind: "lib", needle: "" },
      { pkg: "norn-authz", kind: "lib", needle: "" },
      { pkg: "norn-canonical", kind: "lib", needle: "" },
      { pkg: "norn-ir", kind: "lib", needle: "" },
      { pkg: "norn-cell", kind: "test", needle: "vopr::" },
      { pkg: "norn-cell", kind: "test", needle: "dpor_cell_interleavings::" },
    ]

    const releaseCases = active.filter(tc => tc.releaseEvidence)
    assert.equal(releaseCases.length, inventory.releaseEvidence.length)

    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty("heavy filter selects every required lib/bin/sim/DST suite", requiredHeavyTargets, req =>
          Effect.sync(() => {
            const matches = active.filter(
              tc =>
                tc.package === req.pkg &&
                tc.targetKind === req.kind &&
                (req.needle === "" || tc.fullName.includes(req.needle)) &&
                evalNextestFilter(heavyFilter, tc),
            )
            assert.ok(
              matches.length > 0,
              `heavy filter missed ${req.pkg} (${req.kind}) matching ${JSON.stringify(req.needle)}`,
            )
          }),
        )
        yield* checkProperty("release.rs rows stay active in fast and heavy tiers", releaseCases, tc =>
          Effect.sync(() => {
            assert.equal(evalNextestFilter(fastFilter, tc), true)
            assert.equal(evalNextestFilter(heavyFilter, tc), true)
          }),
        )
      }),
    )
  })

  test("simulation selectors reject missing, duplicate, mistargeted or active sweep entries", () => {
    const sweep = inventory.rustTests.find(t => t.fullName === "vopr::vopr_nightly_2000_seed_sweep")!
    for (const name of ["memory_contention_256_histories", "vopr::memory_nightly_100000_histories", "vopr::replay_contention"]) {
      const remaining = inventory.rustTests.filter(t => t.fullName !== name)
      assert.ok(verifySimulationInventory(remaining).some(e => e.includes(name)))
    }
    const rest = inventory.rustTests.filter(t => t !== sweep)
    assert.deepEqual(verifySimulationInventory(inventory.rustTests), [])
    assert.equal(buildRustNextestFilter(inventory, "heavy", []), "none()")
    assert.equal(buildRustNextestFilter({ ...inventory, rustTests: [sweep] }, "heavy"), "none()")
    const mutations = [
      [],
      [sweep, sweep],
      [{ ...sweep, ignored: false }],
      [{ ...sweep, targetName: "other" }],
      [{ ...sweep, fullName: `${sweep.fullName}_renamed` }],
    ]
    return Effect.runPromise(checkProperty("the exact ignored selector must resolve once", mutations, entries =>
      Effect.sync(() => {
        const errors = verifySimulationInventory([...rest, ...entries])
        assert.equal(errors.length, 1)
        assert.ok(errors[0]!.includes(sweep.fullName))
      }),
    ))
  })

  test("simulation workflow parity rejects silent passes and missing evidence", async () => {
    for (const [file, job] of [["nightly", "deep-property-dst"], ["release", "heavy-verify"]] as const) {
      const source = await Bun.file(REPO + "/.github/workflows/" + file + ".yml").text()
      assert.deepEqual(verifySimulationJob(source, job), [])
      const memorySetup = source.match(/id: memory\n[^\n]*\n +run: \|\n +set -euo pipefail/)?.[0]
      assert.ok(memorySetup)
      const mutations: [string, string][] = [
        [memorySetup, memorySetup + "\n          exit 0"],
        ["--no-tests fail", "--no-tests pass"],
        ["--run-ignored only", "--run-ignored all"],
        ["--success-output immediate", ""],
        ["test(/^vopr::vopr_nightly_2000_seed_sweep$/)", "test(/vopr/)"],
        ["test(/^vopr::memory_nightly_100000_histories$/)", "test(/memory/)"],
        ["id: memory", "id: memory\n        continue-on-error: true"],
        ['memory "$HEGEL_SEED"', 'vopr "$HEGEL_SEED"'],
        ["scripts/ci/crash_recovery.py", "missing.py"],
        ["steps.vopr.outcome != 'skipped'", "false"],
        ["${{ runner.temp }}/simulation", "${{ runner.temp }}/other"],
        ["id: vopr", "id: vopr\n        continue-on-error: true"],
        ["set -euo pipefail\n          bun scripts/ci/test-tiers.ts", "set -eu\n          bun scripts/ci/test-tiers.ts"],
        ['set -euo pipefail\n          mkdir -p "$RUNNER_TEMP/simulation"', 'set -eu\n          mkdir -p "$RUNNER_TEMP/simulation"'],
      ]
      if (file === "nightly") {
        mutations.push(
          ["7957704884121269101", "1"],
          ["hegel-regression", "disabled"],
          ["matrix.suite == 'vopr'", "${{ false }}"],
          ["matrix.suite == 'memory'", "${{ false }}"],
          ["vopr, memory, hegel-regression", "vopr, hegel-regression"],
          ["vopr, memory, hegel-regression", "vopr, memory, memory, hegel-regression"],
          ["matrix.suite != 'ts-heavy'", "matrix.suite != 'vopr'"],
          ['exit "$status"', "exit 0"],
          ["set -euo pipefail\n          {\n            status=0", "set -eu\n          {\n            status=0"],
          ['historical "$HEGEL_SEED"', 'heavy "$HEGEL_SEED"'],
          ["--no-tests fail --success-output immediate", "--no-tests fail"],
        )
      } else {
        mutations.push(
          ["steps.heavy.outcome != 'skipped'", "false"],
          ["if: always()", "if: success()"],
          ["startsWith(github.ref, 'refs/tags/') ||", "false ||"],
          ["inputs.run_heavy_verification != false", "true"],
        )
      }
      await Effect.runPromise(checkProperty("every broken selector or artifact step fails parity", mutations, ([before, after]) =>
        Effect.sync(() => {
          assert.ok(source.includes(before), before)
          const errors = verifySimulationJob(source.replace(before, after), job)
          assert.ok(errors.length > 0, before)
        }),
      ))
    }
  })

  test("Rivet requires one matching report and all publication, page and frame outcomes", () => {
    const plan = { seed: 1, histories: 2, frames: 256 }
    const output = "test result: ok. 1 passed; 0 failed;"
    const record = { seed: 1, pages: 12, publications: 12, accepted: 40, rejected: 216 }
    const line = (override: Partial<typeof record> = {}) => "RIVET_COVERAGE " + JSON.stringify({ ...record, ...override })
    assert.ok(completeRivetCampaign(plan, output, line()))
    assert.equal(completeRivetCampaign(plan, output.replace("1 passed", "0 passed"), line()), false)
    for (const bad of [
      "", "RIVET_COVERAGE {", line() + "\n" + line(), line({ seed: 2 }), line({ pages: 11 }),
      line({ publications: 0 }), line({ accepted: 0, rejected: 256 }), line({ rejected: 215 }),
      line({ accepted: 256, rejected: 0 }),
    ]) {
      assert.equal(completeRivetCampaign(plan, output, bad), false)
    }
  })

  test("package-scoped filters preserve complement parity for shards and arbitrary package subsets", () => {
    const shard1 = inventory.rustPackages.filter(p => SHARD_1_CRATES.has(p))
    const shard2 = inventory.rustPackages.filter(p => !SHARD_1_CRATES.has(p))
    const subsetArb = Arbitrary.array(Arbitrary.schema(Schema.Boolean), {
      minLength: inventory.rustPackages.length,
      maxLength: inventory.rustPackages.length,
    }).pipe(
      Arbitrary.map(flags => inventory.rustPackages.filter((_, idx) => flags[idx] === true)),
    )

    const verifySubset = (pkgs: readonly string[]) =>
      Effect.sync(() => {
        const pkgSet = new Set(pkgs)
        const scoped = inventory.rustTests.filter(t => !t.ignored && pkgSet.has(t.package))
        const fastFilter = buildRustNextestFilter(inventory, "fast", pkgs)!
        const heavyFilter = buildRustNextestFilter(inventory, "heavy", pkgs)!
        for (const tc of scoped) {
          assert.equal(
            evalNextestFilter(fastFilter, tc),
            tc.bucket === "fast" || tc.bucket === "release-evidence-heavy",
          )
          assert.equal(
            evalNextestFilter(heavyFilter, tc),
            tc.bucket === "heavy" || tc.bucket === "release-evidence-heavy",
          )
        }
      })

    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty("fixed CI shards preserve filter parity", [shard1, shard2], verifySubset)
        yield* checkProperty("arbitrary package subsets preserve filter parity", subsetArb, verifySubset, { runs: 24 })
      }),
    )
  })

  test("TS authoring and SDK test selections form exact disjoint partitions", () =>
    Effect.runPromise(
      checkProperty("TS package partitions are disjoint and exhaustive", ["authoring", "sdk"] as const, pkg =>
        Effect.sync(() => {
          const fast = selectTsTestFiles(inventory, pkg, "fast")
          const heavy = selectTsTestFiles(inventory, pkg, "heavy")
          const all = selectTsTestFiles(inventory, pkg, "all")
          const fastSet = new Set(fast)
          assert.deepEqual(
            heavy.filter(f => fastSet.has(f)),
            [],
          )
          assert.deepEqual([...fast, ...heavy].sort(), [...all])
          assert.ok(fast.length > 0)
          assert.ok(heavy.length > 0)
        }),
      ),
    ),
  )

  test("tier/profile parsers and scope package extraction enforce strict inputs", () => {
    const validTiers = literals(["all", "fast", "heavy", "", "FAST", "Heavy"])
    const validProfiles = literals(["default", "pr", "staging", "nightly", "release", "", "PR", "Staging"])
    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty("valid NORN_TEST_TIER values parse cleanly", validTiers, raw =>
          Effect.map(parseTestTier(raw), tier => {
            assert.ok(tier === "all" || tier === "fast" || tier === "heavy")
          }),
        )
        yield* checkProperty("valid NORN_TEST_PROFILE values parse cleanly", validProfiles, raw =>
          Effect.map(parseTestProfile(raw), profile => {
            assert.ok(["default", "pr", "staging", "nightly", "release"].includes(profile))
          }),
        )
        yield* checkProperty("invalid tier and profile inputs fail closed", ["bogus", "slow", "unit"] as const, bad =>
          Effect.sync(() => {
            assert.equal(Result.isFailure(Effect.runSync(Effect.result(parseTestTier(bad)))), true)
            assert.equal(Result.isFailure(Effect.runSync(Effect.result(parseTestProfile(bad)))), true)
            assert.equal(Result.isFailure(Effect.runSync(Effect.result(resolveEffectiveTestTier(bad, "pr")))), true)
            assert.equal(Result.isFailure(Effect.runSync(Effect.result(resolveEffectiveTestTier("all", bad)))), true)
          }),
        )
        yield* checkProperty(
          "resolveEffectiveTestTier switches PR profile default/all to fast while preserving explicit tiers and non-PR profiles",
          [
            { rawTier: "all", rawProfile: "pr", expectedTier: "fast", expectedProfile: "pr" },
            { rawTier: undefined, rawProfile: "pr", expectedTier: "fast", expectedProfile: "pr" },
            { rawTier: "", rawProfile: "pr", expectedTier: "fast", expectedProfile: "pr" },
            { rawTier: "fast", rawProfile: "pr", expectedTier: "fast", expectedProfile: "pr" },
            { rawTier: "heavy", rawProfile: "pr", expectedTier: "heavy", expectedProfile: "pr" },
            { rawTier: "all", rawProfile: "nightly", expectedTier: "all", expectedProfile: "nightly" },
            { rawTier: "heavy", rawProfile: "nightly", expectedTier: "heavy", expectedProfile: "nightly" },
            { rawTier: "fast", rawProfile: "nightly", expectedTier: "fast", expectedProfile: "nightly" },
            { rawTier: "all", rawProfile: "release", expectedTier: "all", expectedProfile: "release" },
            { rawTier: "heavy", rawProfile: "release", expectedTier: "heavy", expectedProfile: "release" },
            { rawTier: "all", rawProfile: "staging", expectedTier: "all", expectedProfile: "staging" },
            { rawTier: "all", rawProfile: "default", expectedTier: "all", expectedProfile: "default" },
            { rawTier: undefined, rawProfile: undefined, expectedTier: "all", expectedProfile: "default" },
          ] as const,
          kase =>
            Effect.map(resolveEffectiveTestTier(kase.rawTier, kase.rawProfile), resolved => {
              assert.equal(resolved.tier, kase.expectedTier)
              assert.equal(resolved.profile, kase.expectedProfile)
            }),
        )
        yield* checkProperty(
          "activePackagesFromScope strips excluded workspace packages accurately",
          [
            {
              all: ["a", "b", "c"],
              args: ["--workspace", "--exclude", "b"],
              expected: ["a", "c"],
            },
            {
              all: ["a", "b"],
              args: ["--workspace"],
              expected: ["a", "b"],
            },
          ] as const,
          kase =>
            Effect.sync(() => {
              assert.deepEqual(activePackagesFromScope(kase.all, kase.args), kase.expected)
            }),
        )
      }),
    )
  })

  test("nested generic calls keep stateful helpers in the heavy tier at every depth", () => {
    const source = [
      "#[test] fn indirect() { through::<Vec<Option<u8>>>(); }",
      "#[test] fn pointer() { let _ = drive::<u8>; let _ = drive::<Vec<u8>>; }",
      "#[test] fn later() { let _ = drive::<u8>; drive::<fn() -> Vec<u8>> (); }",
      "mod helpers { pub fn drive<T>() { run_cell_host::<T>(); } }",
      "mod tests { #[test] fn drive() { super::helpers::drive::<u8>(); } }",
      "fn through<T>() { middle::<Vec<T>>(); }",
      "fn middle<T>() { drive::<Vec<T>>(); }",
      "fn drive<T>() { run_cell_host::<T>(); }",
      "#[test] fn direct() { drive::<Option<Vec<u8>>>(); }",
      "#[test] fn plain() { test_drive::<Vec<u8>>(); drive::other(); }",
    ].join("\n")
    const entries = new Map(classifyRustSource(source).map(t => [t.name, t.reasons]))
    assert.deepEqual(entries.get("indirect"), ["helper:through"])
    assert.deepEqual(entries.get("pointer"), [])
    assert.deepEqual(entries.get("later"), ["helper:drive"])
    assert.deepEqual(entries.get("drive"), ["helper:drive"])
    assert.deepEqual(entries.get("direct"), ["helper:drive"])
    assert.deepEqual(entries.get("plain"), [])
  })

  test("heavy patterns and helpers calling them classify as heavy and stay out of PR fast tier", () => {
    const fastFilter = buildRustNextestFilter(inventory, "fast")!
    const heavyFilter = buildRustNextestFilter(inventory, "heavy")!
    const active = inventory.rustTests.filter(t => !t.ignored)
    for (const tc of active.filter(t => t.reasons.includes("proptest") || t.reasons.includes("vopr-dst"))) {
      assert.notEqual(tc.bucket, "fast")
      if (tc.bucket === "heavy") {
        assert.equal(evalNextestFilter(fastFilter, tc), false)
        assert.equal(evalNextestFilter(heavyFilter, tc), true)
      }
    }

    const heavyCases = [
      { call: "proptest!(|(x in 0..10u32)| { assert!(x < 10); });", reason: "proptest" },
      { call: "proptest_state_machine! { fn run(); }", reason: "proptest" },
      { call: "let _ = TestRunner::default();", reason: "proptest" },
      { call: "run_vopr(VoprConfig::default());", reason: "vopr-dst" },
      { call: "run_dpor(FaultedHost::new());", reason: "vopr-dst" },
    ] as const

    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty("direct and helper-wrapped heavy patterns classify as heavy", heavyCases, kase =>
          Effect.sync(() => {
            const src = [
              "fn check_heavy() {",
              `    ${kase.call}`,
              "}",
              "#[test]",
              "fn direct_heavy() {",
              `    ${kase.call}`,
              "}",
              "#[test]",
              "fn via_helper() {",
              "    check_heavy();",
              "}",
              "#[test]",
              "fn plain_unit() {",
              "    assert_eq!(1 + 1, 2);",
              "}",
            ].join("\n")
            const classified = classifyRustSource(src)
            const byName = new Map(classified.map(c => [c.name, c]))
            assert.equal(byName.get("direct_heavy")?.heavy, true)
            assert.ok(byName.get("direct_heavy")?.reasons.includes(kase.reason))
            assert.equal(byName.get("via_helper")?.heavy, true)
            assert.ok(byName.get("via_helper")?.reasons.includes("helper:check_heavy"))
            assert.equal(byName.get("plain_unit")?.heavy, false)
            assert.deepEqual(byName.get("plain_unit")?.reasons, [])
          }),
        )
      }),
    )
  })
})
