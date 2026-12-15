import { describe, expect, test } from "bun:test"
import { Duration, Effect, Exit, Random, Redacted } from "effect"
import {
  canonicalize,
  classifyRetryableError,
  collectReferences,
  computeRetryDelayMs,
  dedupeBindings,
  deepEqual,
  diffBindings,
  evaluateOutputs,
  findCycles,
  formatFqn,
  hashInput,
  havePropsChanged,
  isProtectedState,
  isResolved,
  isUnowned,
  isUnresolved,
  makeNamespace,
  mapOutput,
  materializeStableRefs,
  omitRenamePolicy,
  parseFqn,
  prop,
  refOutput,
  renamedFrom,
  resolveFormerFqns,
  resourceOutput,
  stripEffects,
  stripUnresolved,
  stripUnowned,
  Unowned,
  unownedUnlessPrevious,
  Unresolved,
  withDeployRetry,
  type BindingEntry,
} from "../src/index.ts"

describe("fqn & Tarjan SCC cycle detection", () => {
  test("formats and parses nested namespaces round-trip", () => {
    const cases: readonly { readonly segments: readonly string[]; readonly id: string; readonly fqn: string }[] = [
      { segments: [], id: "db", fqn: "db" },
      { segments: ["billing"], id: "ledger", fqn: "billing/ledger" },
      { segments: ["org", "eu", "prod"], id: "vault", fqn: "org/eu/prod/vault" },
    ]
    for (const c of cases) {
      const ns = makeNamespace(c.segments)
      const fqn = formatFqn(ns, c.id)
      expect(fqn).toBe(c.fqn)
      const parsed = parseFqn(fqn)
      expect(parsed.logicalId).toBe(c.id)
      expect(formatFqn(parsed.namespace, parsed.logicalId)).toBe(c.fqn)
    }
  })

  test("detects self-loops, multi-node SCCs, and leaves DAG nodes out", () => {
    const edges = new Map<string, ReadonlySet<string>>([
      ["a", new Set(["b"])],
      ["b", new Set(["c"])],
      ["c", new Set(["a"])],
      ["self", new Set(["self"])],
      ["leaf", new Set(["a"])],
      ["root", new Set()],
    ])
    const cycles = findCycles(edges)
    expect([...cycles.keys()].sort()).toEqual(["a", "b", "c", "self"])
    expect([...(cycles.get("a") ?? [])].sort()).toEqual(["a", "b", "c"])
    expect([...(cycles.get("self") ?? [])]).toEqual(["self"])
    expect(cycles.has("leaf")).toBe(false)
    expect(cycles.has("root")).toBe(false)
  })
})

describe("diff, stripping, canonical equality, and binding diffs", () => {
  test("stripUnresolved & stripEffects handle cycles, diamonds, opaque values, and Effects", () => {
    const shared = { region: "eu-central" }
    const cyclic: Record<string, unknown> = { name: "x" }
    cyclic.self = cyclic

    const expr = resourceOutput("db")
    const secret = Redacted.make("top-secret")
    const bytes = new Uint8Array([1, 2, 3])
    const dur = Duration.seconds(5)
    const now = new Date("2026-01-01T00:00:00.000Z")
    const eff = Effect.succeed(123)

    const input = {
      a: shared,
      b: shared, // diamond must survive!
      cyclic,
      expr,
      secret,
      bytes,
      dur,
      now,
      eff,
      fn: () => 42,
    }

    const stripped = stripUnresolved(input) as Record<string, unknown>
    expect(stripped.a).toEqual({ region: "eu-central" })
    expect(stripped.b).toEqual({ region: "eu-central" })
    expect(stripped.expr).toBeUndefined()
    expect(stripped.eff).toBeUndefined()
    expect(stripped.fn).toBeUndefined()
    expect(Redacted.isRedacted(stripped.secret)).toBe(true)
    expect(stripped.bytes).toBeInstanceOf(Uint8Array)
    expect(Duration.isDuration(stripped.dur)).toBe(true)
    expect(stripped.now).toBeInstanceOf(Date)
    expect((stripped.cyclic as Record<string, unknown>).self).toBeUndefined()

    // stripEffects keeps OutputExpr intact so isResolved distinguishes runtime Effects from unresolved refs
    const effectsOnly = stripEffects(input) as Record<string, unknown>
    expect(effectsOnly.eff).toBeUndefined()
    expect(effectsOnly.expr).toBe(expr)
    expect(isResolved(effectsOnly)).toBe(false)
    expect(isResolved(stripped)).toBe(true)
  })

  test("deepEqual compares key order, Redacted values, Uint8Array bytes, bigint, and stripNullish", () => {
    expect(deepEqual({ b: 2, a: 1 }, { a: 1, b: 2 })).toBe(true)
    expect(deepEqual(Redacted.make("abc"), Redacted.make("abc"))).toBe(true)
    expect(deepEqual(Redacted.make("abc"), Redacted.make("xyz"))).toBe(false)
    expect(deepEqual(new Uint8Array([7, 8]), new Uint8Array([7, 8]))).toBe(true)
    expect(deepEqual(new Uint8Array([7, 8]), new Uint8Array([7, 9]))).toBe(false)
    expect(deepEqual(10n, 10n)).toBe(true)
    expect(deepEqual(10n, 11n)).toBe(false)
    expect(deepEqual(-0, 0)).toBe(true)
    expect(deepEqual(Number.NaN, Number.NaN)).toBe(true)
    expect(deepEqual({ a: 1, b: null }, { a: 1 }, { stripNullish: true })).toBe(true)
    expect(deepEqual({ a: 1, b: null }, { a: 1 }, { stripNullish: false })).toBe(false)
    expect(havePropsChanged({ a: 1, b: undefined }, { a: 1, b: null })).toBe(true)
    expect(havePropsChanged({ a: 1 }, { a: 1, b: prop(resourceOutput("db"), "id") })).toBe(true)
    expect(havePropsChanged({ a: 1 }, { a: 1 })).toBe(false)
    expect(canonicalize({ z: 1, a: 2 })).toEqual({ a: 2, z: 1 })

    // Portable SHA-256 hashInput matches standard FIPS 180-4 output
    const expectedHash = new Bun.CryptoHasher("sha256").update('{"a":1,"b":"hello"}').digest("hex")
    expect(hashInput({ b: "hello", a: 1 })).toBe(`sha256:${expectedHash}`)

    // Computed ref preserves leaf attribute path for Drift precision
    const refs = collectReferences({
      url: mapOutput(prop<string>(resourceOutput("db"), "id"), (id) => `pg://${id}`),
    })
    expect(refs).toEqual([{ fqn: "db", attr: ["id"], path: ["url"], computed: true }])
  })

  test("dedupeBindings (last-wins, sid-sorted) and diffBindings", () => {
    const olds: readonly BindingEntry[] = [
      { sid: "b", tag: "kv", data: { id: "1" } },
      { sid: "a", tag: "db", data: { id: "2" } },
      { sid: "c", tag: "queue", data: { id: "3" } },
    ]
    const news: readonly BindingEntry[] = [
      { sid: "d", tag: "r2", data: { id: "4" } },
      { sid: "b", tag: "kv", data: { id: "1-old" } },
      { sid: "b", tag: "kv", data: { id: "1-new" } }, // last wins
      { sid: "a", tag: "db", data: { id: "2" } },
    ]
    const deduped = dedupeBindings(news)
    expect(deduped.map((e) => e.sid)).toEqual(["a", "b", "d"])
    expect((deduped[1]?.data as Record<string, unknown> | undefined)?.id).toBe("1-new")

    const diffs = diffBindings(olds, news)
    expect(diffs.map((d) => [d.sid, d.action])).toEqual([
      ["a", "noop"],
      ["b", "update"],
      ["c", "delete"],
      ["d", "create"],
    ])
  })
})

describe("policies (Adopt, Removal, Rename)", () => {
  test("Unowned brand is non-enumerable, stripped cleanly, and honors unownedUnlessPrevious", () => {
    const raw = { id: "bucket-1", region: "us" }
    const marked = Unowned(raw)
    expect(isUnowned(marked)).toBe(true)
    expect(Object.keys(marked)).toEqual(["id", "region"])
    expect(JSON.stringify(marked)).toBe(JSON.stringify(raw))

    const clean = stripUnowned(marked)
    expect(isUnowned(clean)).toBe(false)
    expect(clean).toEqual(raw)

    // unownedUnlessPrevious matches previous generation by key
    const sameGen = unownedUnlessPrevious(raw, { id: "bucket-1" }, "id")
    expect(isUnowned(sameGen)).toBe(false)
    const foreignGen = unownedUnlessPrevious(raw, { id: "bucket-0" }, "id")
    expect(isUnowned(foreignGen)).toBe(true)

    expect(isUnresolved(Unresolved)).toBe(true)
    expect(isUnresolved({})).toBe(false)
  })

  test("isProtectedState checks direct removalPolicy and updating.old baseline", () => {
    expect(isProtectedState({ removalPolicy: "protect", status: "created" })).toBe(true)
    expect(
      isProtectedState({
        removalPolicy: "destroy",
        status: "updating",
        old: { removalPolicy: "protect" },
      }),
    ).toBe(true)
    expect(isProtectedState({ removalPolicy: "retain", status: "created" })).toBe(false)
  })

  test("renamedFrom resolves namespace-relative and absolute FQNs and strips policy key", () => {
    const ns = makeNamespace(["billing", "eu"])
    const resolved = resolveFormerFqns(
      renamedFrom("OldBucket", { fqn: "legacy/Bucket" }, "OldBucket", "NewBucket"),
      ns,
      "billing/eu/NewBucket",
    )
    expect(resolved).toEqual(["billing/eu/OldBucket", "legacy/Bucket"])
    expect(omitRenamePolicy({ name: "x", renamedFrom: ["Old"] })).toEqual({ name: "x" })
  })
})

describe("distilled-compatible DeployRetry policy", () => {
  test("classifies distilled categories, retryable metadata, HTTP statuses, and non-retryables", () => {
    const table: readonly {
      readonly label: string
      readonly error: unknown
      readonly retryable: boolean
      readonly throttled: boolean
      readonly retryAfterMs?: number
    }[] = [
      {
        label: "distilled ThrottlingError",
        error: { "@distilled.cloud/error/categories": ["ThrottlingError"] },
        retryable: true,
        throttled: true,
      },
      {
        label: "distilled ServerError + Retry-After header",
        error: {
          "@distilled.cloud/error/categories": ["ServerError"],
          headers: { "Retry-After": "3" },
        },
        retryable: true,
        throttled: false,
        retryAfterMs: 3000,
      },
      {
        label: "distilled retryable object with throttling",
        error: {
          "@distilled.cloud/error/retryable": { retryable: true, throttling: true, retryAfter: 2 },
        },
        retryable: true,
        throttled: true,
        retryAfterMs: 2000,
      },
      {
        label: "distilled explicit retryable=false overrides",
        error: {
          "@distilled.cloud/error/retryable": { retryable: false },
          status: 503,
        },
        retryable: false,
        throttled: false,
      },
      {
        label: "TransportError 429",
        error: { _tag: "TransportError", status: 429 },
        retryable: true,
        throttled: true,
      },
      {
        label: "Validation 400 (non-retryable)",
        error: { _tag: "ValidationError", status: 400 },
        retryable: false,
        throttled: false,
      },
    ]

    for (const row of table) {
      const cls = classifyRetryableError(row.error)
      expect(cls.retryable).toBe(row.retryable)
      expect(cls.throttled).toBe(row.throttled)
      if (row.retryAfterMs !== undefined) {
        expect(cls.retryAfterMs).toBe(row.retryAfterMs)
      }
    }

    // Verify cyclic `cause` and `response` never stack-overflow, empty `{}` distilled retryable is retryable,
    // and boolean `retryable: true` preserves `ThrottlingError` / HTTP 429 throttle floor!
    const cyclicA: Record<string, unknown> = { message: "a" }
    const cyclicB: Record<string, unknown> = { message: "b", cause: cyclicA }
    cyclicA.cause = cyclicB
    cyclicA.response = cyclicA
    expect(classifyRetryableError(cyclicA).retryable).toBe(false)

    const emptyMarker = classifyRetryableError({ "@distilled.cloud/error/retryable": {} })
    expect(emptyMarker.retryable).toBe(true)

    const boolPlusThrottle = classifyRetryableError({
      "@distilled.cloud/error/retryable": true,
      "@distilled.cloud/error/categories": ["ThrottlingError"],
    })
    expect(boolPlusThrottle.retryable).toBe(true)
    expect(boolPlusThrottle.throttled).toBe(true)

    // Real `@distilled.cloud/*` plain-object categories map + Effect HttpClientError `.reason`
    const mapCategories = classifyRetryableError({
      "@distilled.cloud/error/categories": { ThrottlingError: true, RetryableError: true },
    })
    expect(mapCategories.retryable).toBe(true)
    expect(mapCategories.throttled).toBe(true)

    const httpClientTransport = classifyRetryableError({
      _tag: "HttpClientError",
      reason: { _tag: "TransportError" },
    })
    expect(httpClientTransport.retryable).toBe(true)

    // Verify materializeStableRefs does NOT over-resolve bare ResourceExpr or unstable props,
    // and evaluateOutputs fails closed on missing unbound RefExpr.
    const withStable = resourceOutput("db", { id: "db-1" })
    expect(materializeStableRefs(prop(withStable, "id")) as unknown).toBe("db-1")
    expect(isResolved(materializeStableRefs(prop(withStable, "unstableUrl")))).toBe(false)
    expect(isResolved(materializeStableRefs({ db: withStable }))).toBe(false)
    expect(
      isResolved(materializeStableRefs(mapOutput(withStable, (r) => r.unstableUrl))),
    ).toBe(false)

    const missingUnbound = evaluateOutputs({ ref: refOutput("missing-fqn") }, new Map())
    expect(missingUnbound.ok).toBe(false)
  })

  test("computeRetryDelayMs enforces throttle floor, exponential cap, and 60s Retry-After cap", () => {
    expect(
      computeRetryDelayMs(0, { retryable: true, throttled: true, retryAfterMs: undefined }, 0),
    ).toBe(500)
    expect(
      computeRetryDelayMs(10, { retryable: true, throttled: false, retryAfterMs: undefined }, 1),
    ).toBe(5050)
    expect(
      computeRetryDelayMs(0, { retryable: true, throttled: true, retryAfterMs: 120_000 }, 0),
    ).toBe(60_000)
  })

  test("withDeployRetry retries transient distilled errors and stops immediately on fatal errors", async () => {
    let attempts = 0
    const retryNotices: number[] = []
    const ok = await Effect.runPromise(
      withDeployRetry(
        Effect.suspend(() => {
          attempts += 1
          if (attempts < 3) {
            return Effect.fail({ "@distilled.cloud/error/categories": ["NetworkError"] })
          }
          return Effect.succeed("recovered")
        }),
        {
          baseDelayMs: 1,
          maxDelayMs: 5,
          jitterMs: 1,
          maxRetries: 4,
          onRetry: (info) =>
            Effect.sync(() => {
              retryNotices.push(info.attempt)
            }),
        },
      ).pipe(Random.withSeed(42)),
    )
    expect(ok).toBe("recovered")
    expect(attempts).toBe(3)
    expect(retryNotices).toEqual([1, 2])

    let fatalCalls = 0
    const exit = await Effect.runPromiseExit(
      withDeployRetry(
        Effect.suspend(() => {
          fatalCalls += 1
          return Effect.fail({ _tag: "BadRequest", status: 400 })
        }),
        { baseDelayMs: 1, maxRetries: 4 },
      ),
    )
    expect(Exit.isFailure(exit)).toBe(true)
    expect(fatalCalls).toBe(1)
  })
})
