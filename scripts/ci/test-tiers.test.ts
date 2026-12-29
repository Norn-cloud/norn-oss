import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import {
  Arbitrary,
  Effect,
  Schema,
  between,
  checkContract,
  checkOracle,
  checkProperty,
  constantFrom,
  literals,
  matching,
  oneOf,
} from "../../tools/norn-ts/test/property.ts"
import { SHARD_1_CRATES, workspacePackages } from "./affected.ts"
import { Result } from "./lib/runtime.ts"
import { activePackagesFromScope } from "./rust-nextest.ts"
import {
  REPO,
  type RustTestCase,
  buildRustNextestFilter,
  classifyRustSource,
  parseChangedCrates,
  resolveEffectiveTestTier,
  scanWorkspaceTests,
  verifyInventoryAndParity,
} from "./test-tiers.ts"

function compileNextestFilter(expr: string): (tc: RustTestCase) => boolean {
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

  const parseOr = (): ((tc: RustTestCase) => boolean) => {
    const branches = [parseAnd()]
    while (consume("|")) {
      branches.push(parseAnd())
    }
    if (branches.length === 1) return branches[0]!
    return tc => branches.some(fn => fn(tc))
  }

  const parseAnd = (): ((tc: RustTestCase) => boolean) => {
    const branches = [parseUnary()]
    while (consume("&")) {
      branches.push(parseUnary())
    }
    if (branches.length === 1) return branches[0]!
    return tc => branches.every(fn => fn(tc))
  }

  const parseUnary = (): ((tc: RustTestCase) => boolean) => {
    skipWs()
    if (consume("not(")) {
      const inner = parseOr()
      assert.ok(consume(")"), `expected ')' after not(...) at ${pos}`)
      return tc => !inner(tc)
    }
    if (consume("(")) {
      const inner = parseOr()
      assert.ok(consume(")"), `expected ')' at ${pos}`)
      return inner
    }
    return parseAtom()
  }

  const parseAtom = (): ((tc: RustTestCase) => boolean) => {
    skipWs()
    if (consume("all()")) return () => true
    if (consume("none()")) return () => false
    if (consume("package(=")) {
      const end = expr.indexOf(")", pos)
      assert.ok(end >= 0, "unterminated package(=...)")
      const pkg = expr.slice(pos, end)
      pos = end + 1
      return tc => tc.package === pkg
    }
    if (consume("kind(=")) {
      const end = expr.indexOf(")", pos)
      assert.ok(end >= 0, "unterminated kind(=...)")
      const kind = expr.slice(pos, end)
      pos = end + 1
      return tc => tc.targetKind === kind
    }
    if (consume("binary(=")) {
      const end = expr.indexOf(")", pos)
      assert.ok(end >= 0, "unterminated binary(=...)")
      const bin = expr.slice(pos, end)
      pos = end + 1
      return tc => tc.targetName === bin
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
      const re = new RegExp(pattern)
      return tc => re.test(tc.fullName)
    }
    assert.fail(`unexpected nextest filter token at ${pos}: ${expr.slice(pos, pos + 40)}`)
  }

  const matcher = parseOr()
  skipWs()
  assert.equal(pos, len, `trailing nextest filter text at ${pos}: ${expr.slice(pos, pos + 40)}`)
  return matcher
}

const inventory = Effect.runSync(scanWorkspaceTests(REPO))

describe("test-tiers inventory, filterset parity, and workflow wiring", () => {
  test("full workspace inventory and workflow parity pass with zero errors", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const report = yield* verifyInventoryAndParity(REPO, { checkWorkflows: true })
        assert.deepEqual(report.errors, [])
        assert(report.ok)
        const { rustIgnoredHeavy: _, ...present } = report.summary
        yield* checkProperty("no kind of test disappears from the inventory", constantFrom(Object.values(present)), count => Effect.sync(() => assert(count > 0)))
        yield* checkContract(
          "the inventory lists exactly the workspace packages",
          Arbitrary.all({ at: between(0, inventory.rustPackages.length - 1) }),
          () => workspacePackages(REPO),
          ({ at }, packages) => Effect.sync(() => {
            assert.equal(packages.length, report.summary.rustPackages)
            assert.equal(inventory.rustPackages[at], packages[at])
          }),
        )
        assert.equal(report.summary.rustReleaseEvidenceHeavy, inventory.releaseEvidence.length)
      }),
    ),
  )

  test("emitted nextest fast and heavy filters form an exact covering over every active Rust test across lib, bin, and test targets", () => {
    const active = inventory.rustTests.filter(t => !t.ignored)
    const fastMatch = compileNextestFilter(buildRustNextestFilter(inventory, "fast")!)
    const heavyMatch = compileNextestFilter(buildRustNextestFilter(inventory, "heavy")!)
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
              const inFast = fastMatch(tc)
              const inHeavy = heavyMatch(tc)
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

  test("simulation, interleaving and release tests always run in the heavy tier", () => {
    const heavyMatch = compileNextestFilter(buildRustNextestFilter(inventory, "heavy")!)
    const fastMatch = compileNextestFilter(buildRustNextestFilter(inventory, "fast")!)
    const active = inventory.rustTests.filter(t => !t.ignored)
    const releaseCases = active.filter(tc => tc.releaseEvidence)
    assert.equal(releaseCases.length, inventory.releaseEvidence.length)
    const simulated = active.filter(tc => /(?:^|::)(?:vopr|dpor_cell_interleavings|reactive_query)::/.test(tc.fullName))
    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty("a simulated run is selected as heavy", constantFrom(simulated), tc =>
          Effect.sync(() => assert.equal(heavyMatch(tc), true, tc.fullName)),
        )
        yield* checkProperty("release rows stay active in both tiers", constantFrom(releaseCases), tc =>
          Effect.sync(() => {
            assert.equal(fastMatch(tc), true)
            assert.equal(heavyMatch(tc), true)
          }),
        )
      }),
    )
  })

  test("package-scoped filters preserve complement parity for shards and arbitrary package subsets", () => {
    const shard = Arbitrary.map(literals([true, false]), first => inventory.rustPackages.filter(p => SHARD_1_CRATES.has(p) === first))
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
        const fastMatch = compileNextestFilter(buildRustNextestFilter(inventory, "fast", pkgs)!)
        const heavyMatch = compileNextestFilter(buildRustNextestFilter(inventory, "heavy", pkgs)!)
        for (const tc of scoped) {
          assert.equal(
            fastMatch(tc),
            tc.bucket === "fast" || tc.bucket === "release-evidence-heavy",
          )
          assert.equal(
            heavyMatch(tc),
            tc.bucket === "heavy" || tc.bucket === "release-evidence-heavy",
          )
        }
      })

    const fullSubsetArb = Arbitrary.all({
      pkgs: subsetArb,
      fullPkgs: subsetArb,
    })

    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty("CI shards preserve filter parity", shard, verifySubset, { runs: 8 })
        yield* checkProperty("arbitrary package subsets preserve filter parity", subsetArb, verifySubset, { runs: 24 })
        yield* checkProperty(
          "fast tier with directly changed fullPackages runs all laws for changed crates and fast+release-evidence for others",
          fullSubsetArb,
          ({ pkgs, fullPkgs }) =>
            Effect.sync(() => {
              const pkgSet = new Set(pkgs)
              const fullSet = new Set(fullPkgs)
              const scoped = inventory.rustTests.filter(t => !t.ignored && pkgSet.has(t.package))
              const fastMatch = compileNextestFilter(buildRustNextestFilter(inventory, "fast", pkgs, fullPkgs)!)
              for (const tc of scoped) {
                const want =
                  tc.bucket === "fast" ||
                  tc.bucket === "release-evidence-heavy" ||
                  fullSet.has(tc.package)
                assert.equal(fastMatch(tc), want)
              }
            }),
          { runs: 24 },
        )
        yield* checkProperty(
          "parseChangedCrates refuses unset NORN_CI_CHANGED_CRATES in fast tier and accepts empty or populated strings",
          Arbitrary.all({
            tier: literals(["all", "fast", "heavy"] as const),
            rawKind: literals(["unset", "empty", "list"] as const),
          }),
          ({ tier, rawKind }) =>
            Effect.gen(function* () {
              const raw = rawKind === "unset" ? undefined : rawKind === "empty" ? "" : "norn-ir  norn-cell "
              const res = yield* Effect.result(parseChangedCrates(raw, tier))
              if (tier === "fast" && rawKind === "unset") {
                assert(Result.isFailure(res))
              } else {
                assert(Result.isSuccess(res))
                assert.deepEqual(res.success, rawKind === "list" ? ["norn-ir", "norn-cell"] : [])
              }
            }),
          { seed: 0x50220008, runs: 36 },
        )
      }),
    )
  })

  test("tier and profile inputs resolve by one rule and anything else fails closed", () => {
    const spelled = (names: readonly string[]) => Arbitrary.map(
      Arbitrary.all({ name: constantFrom(names), upper: literals([true, false]), pad: literals(["", " ", "\n"]) }),
      ({ name, upper, pad }) => `${pad}${upper ? name.toUpperCase() : name}${pad}`,
    )
    const junk = matching(/^x[a-z]{0,8}$/)
    const input = (names: readonly string[]) => oneOf<string | undefined>(spelled(names), Arbitrary.Constant(undefined), junk)
    const read = (raw: string | undefined, fallback: string) => {
      const word = (raw ?? "").trim().toLowerCase()
      return word.startsWith("x") ? null : word || fallback
    }
    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkOracle(
          "every profile runs the tier it was asked for",
          Arbitrary.all({ tier: input(["all", "fast", "heavy", ""]), profile: input(["default", "staging", "nightly", "release", ""]) }),
          {
            oracle: raw => Effect.sync(() => {
              const tier = read(raw.tier, "all")
              const profile = read(raw.profile, "default")
              return tier === null || profile === null ? null : { tier, profile }
            }),
            subject: raw => Effect.map(Effect.result(resolveEffectiveTestTier(raw.tier, raw.profile)), answer => Result.isFailure(answer) ? null : answer.success),
          },
          { runs: 300 },
        )
        yield* checkProperty(
          "a scope keeps every package it does not exclude",
          Arbitrary.array(Arbitrary.all({ name: matching(/^[a-z]{3,6}$/), excluded: literals([true, false]) }), { maxLength: 8 }),
          packages => Effect.sync(() => {
            const dropped = new Set(packages.filter(each => each.excluded).map(each => each.name))
            const args = ["--workspace", ...[...dropped].flatMap(name => ["--exclude", name])]
            assert.deepEqual(activePackagesFromScope(packages.map(each => each.name), args), packages.map(each => each.name).filter(name => !dropped.has(name)))
          }),
        )
      }),
    )
  })

  test("heavy patterns and helpers calling them classify as heavy and stay out of the fast tier", () => {
    const fastMatch = compileNextestFilter(buildRustNextestFilter(inventory, "fast")!)
    const heavyMatch = compileNextestFilter(buildRustNextestFilter(inventory, "heavy")!)
    const active = inventory.rustTests.filter(t => !t.ignored)
    for (const tc of active.filter(t => t.reasons.includes("proptest") || t.reasons.includes("vopr-dst"))) {
      assert.notEqual(tc.bucket, "fast")
      if (tc.bucket === "heavy") {
        assert.equal(fastMatch(tc), false)
        assert.equal(heavyMatch(tc), true)
      }
    }

    const heavyCases = oneOf(
      Arbitrary.map(Arbitrary.all({ name: literals(["proptest", "proptest_state_machine"]), open: literals(["(", " {", " ("]), body: matching(/^[a-z]{1,8}$/) }), ({ name, open, body }) => ({
        call: `${name}!${open}${body}${open.endsWith("{") ? "}" : ");"}`, reason: "proptest",
      })),
      Arbitrary.map(matching(/^[a-z]{1,8}$/), method => ({ call: `let _ = TestRunner::${method}();`, reason: "proptest" })),
      Arbitrary.map(Arbitrary.all({ name: literals(["run_vopr", "VoprConfig", "vopr_nightly", "FaultedHost", "Sabotage", "run_dpor"]), argument: matching(/^[a-z]{0,8}$/) }), ({ name, argument }) => ({
        call: `${name}(${argument});`, reason: "vopr-dst",
      })),
    )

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
