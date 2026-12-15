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
import { SHARD_1_CRATES } from "./affected.ts"
import { Result } from "./lib/runtime.ts"
import { activePackagesFromScope } from "./rust-nextest.ts"
import {
  REPO,
  type RustTestCase,
  buildRustNextestFilter,
  parseTestProfile,
  parseTestTier,
  scanWorkspaceTests,
  selectTsTestFiles,
  verifyInventoryAndParity,
} from "./test-tiers.ts"

/**
 * Recursive-descent evaluator for the emitted cargo-nextest filterset DSL:
 *   expr   := orExpr
 *   orExpr := andExpr ( '|' andExpr )*
 *   andExpr:= unary ( '&' unary )*
 *   unary  := 'not' '(' expr ')' | '(' expr ')' | atom
 *   atom   := 'all()' | 'none()' | 'package(=' id ')' | 'kind(=' id ')' | 'binary(=' id ')' | 'test(/' regex '/)'
 */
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
        (_root, report) =>
          Effect.sync(() => {
            assert.deepEqual(report.errors, [])
            assert.equal(report.ok, true)
            assert.ok(report.summary.rustPackages >= 25)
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
      { pkg: "norn-api", kind: "lib", needle: "native_evidence" },
      { pkg: "norn-cell", kind: "lib", needle: "outbox_generations::native_tests" },
      { pkg: "norn-cell", kind: "lib", needle: "suites::reactive_query" },
      { pkg: "norn-cli", kind: "bin", needle: "" },
      { pkg: "norn-checker", kind: "lib", needle: "" },
      { pkg: "norn-kernel", kind: "lib", needle: "" },
      { pkg: "norn-olap-datafusion", kind: "lib", needle: "" },
      { pkg: "norn-cell-do", kind: "lib", needle: "" },
      { pkg: "norn-authz", kind: "lib", needle: "" },
      { pkg: "norn-canonical", kind: "lib", needle: "" },
      { pkg: "norn-ir", kind: "lib", needle: "" },
      { pkg: "norn-cell", kind: "test", needle: "vopr::" },
      { pkg: "norn-cell", kind: "test", needle: "dpor_cell_interleavings::" },
      { pkg: "norn-cell-do", kind: "test", needle: "faults::" },
      { pkg: "norn-tests-runtime", kind: "test", needle: "pack_mbt_adversarial::" },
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
        // Every release.rs evidence test must be selected by BOTH fastFilter (PR runnable-status) and heavyFilter (nightly/release)
        yield* checkProperty("release.rs rows stay active in fast and heavy tiers", releaseCases, tc =>
          Effect.sync(() => {
            assert.equal(evalNextestFilter(fastFilter, tc), true)
            assert.equal(evalNextestFilter(heavyFilter, tc), true)
          }),
        )
      }),
    )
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
})
