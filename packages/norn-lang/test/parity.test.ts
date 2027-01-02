import { describe, expect, test } from "bun:test"
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { Effect, checkContract, checkOracle, checkProperty } from "../../../tools/norn-ts/test/property.ts"
import { formatNorn } from "../src/fmt.ts"
import { printIrToNorn } from "../src/print_ir.ts"
import { checkNorn, compileNorn, compileTsFile } from "../src/runner.ts"
import { NornLangError } from "../src/span.ts"
import { KEYED_VIEW_NORN, LINKED_NORN, MARKED_NORN, ROWS_NORN, TILL_NORN, VAULT_NORN } from "./fixtures.ts"

const ROOT = resolve(import.meta.dir, "../../..")

const PARITY_FIXTURES: readonly { readonly name: string; readonly norn: string; readonly tsRelPath: string }[] = [
  { name: "vault", norn: VAULT_NORN, tsRelPath: "crates/norn-cli/tests/fixtures/v2/vault.ts" },
  { name: "till", norn: TILL_NORN, tsRelPath: "crates/norn-cli/tests/fixtures/v2/till.ts" },
  { name: "keyed_view", norn: KEYED_VIEW_NORN, tsRelPath: "crates/norn-cli/tests/fixtures/v2/keyed_view.ts" },
  { name: "linked", norn: LINKED_NORN, tsRelPath: "crates/norn-cli/tests/fixtures/v2/linked.ts" },
  { name: "rows", norn: ROWS_NORN, tsRelPath: "crates/norn-cli/tests/fixtures/v2/rows.ts" },
  { name: "marked", norn: MARKED_NORN, tsRelPath: "crates/norn-cli/tests/fixtures/v2/marked.ts" },
]

describe("norn-lang end-to-end semantic IR hash, SDK parity, and Unison-style IR round-trip", () => {
  test(".norn fixtures match .ts semantic IR hashes and client SDK bit-for-bit", () =>
    Effect.runPromise(
      checkOracle(
        ".norn compiles to identical definitionHashes, semanticHash, and client SDK as equivalent .ts",
        PARITY_FIXTURES,
        {
          oracle: (fixture) =>
            Effect.tryPromise(async () => {
              const fromTs = await compileTsFile(resolve(ROOT, fixture.tsRelPath), { withClient: true })
              return {
                definitionHashes: Object.fromEntries(fromTs.definitionHashes),
                semanticHash: fromTs.semanticHash,
                clientCode: fromTs.clientCode,
              }
            }),
          subject: (fixture) =>
            Effect.tryPromise(async () => {
              const fileName = `${fixture.name}.norn`
              const formatted = formatNorn(fixture.norn, fileName)
              expect(formatNorn(formatted, fileName)).toBe(formatted)
              const fromNorn = await compileNorn(formatted, { file: fileName, withClient: true })
              return {
                definitionHashes: Object.fromEntries(fromNorn.definitionHashes),
                semanticHash: fromNorn.semanticHash,
                clientCode: fromNorn.clientCode,
              }
            }),
        },
      ),
    ))

  test("Unison-style round-trip: .ts -> IR -> printIrToNorn -> compileNorn preserves exact semantic hash", () =>
    Effect.runPromise(
      checkOracle(
        "printing compiled TS IR to .norn and recompiling preserves exact semantic hashes",
        PARITY_FIXTURES,
        {
          oracle: (fixture) =>
            Effect.tryPromise(async () => {
              const fromTs = await compileTsFile(resolve(ROOT, fixture.tsRelPath))
              return {
                definitionHashes: Object.fromEntries(fromTs.definitionHashes),
                semanticHash: fromTs.semanticHash,
              }
            }),
          subject: (fixture) =>
            Effect.tryPromise(async () => {
              const fromTs = await compileTsFile(resolve(ROOT, fixture.tsRelPath))
              const printed = printIrToNorn(fromTs.artifacts)
              expect(formatNorn(printed, `${fixture.name}.ir.norn`)).toBe(printed)
              const recompiled = await compileNorn(printed, { file: `${fixture.name}.ir.norn` })
              return {
                definitionHashes: Object.fromEntries(recompiled.definitionHashes),
                semanticHash: recompiled.semanticHash,
              }
            }),
        },
      ),
    ))

  test("CLI print preserves non-default org/env scope during round-trip verification", () =>
    Effect.runPromise(
      checkContract(
        "cli print extracts scope.orgId and scope.environmentId from IR envelopes",
        [{ org: "acme", env: "prod", tsRelPath: "crates/norn-cli/tests/fixtures/v2/vault.ts" }],
        (item) =>
          Effect.tryPromise(async () => {
            const compiled = await compileTsFile(resolve(ROOT, item.tsRelPath), { org: item.org, env: item.env })
            const dir = mkdtempSync(join(tmpdir(), "norn-cli-scope-"))
            try {
              const irPath = join(dir, "ir.json")
              writeFileSync(irPath, JSON.stringify(compiled.artifacts), "utf8")
              const cliPath = resolve(import.meta.dir, "../src/cli.ts")
              const proc = Bun.spawnSync(["bun", cliPath, "print", irPath], { stdout: "pipe", stderr: "pipe" })
              return {
                exitCode: proc.exitCode,
                stdout: Buffer.from(proc.stdout).toString("utf8"),
                stderr: Buffer.from(proc.stderr).toString("utf8"),
              }
            } finally {
              rmSync(dir, { recursive: true, force: true })
            }
          }),
        (_item, out) =>
          Effect.sync(() => {
            expect(out.stderr).toBe("")
            expect(out.exitCode).toBe(0)
            expect(out.stdout).toContain("domain vault version 1.0.0")
          }),
      ),
    ))

  test("till.norn and safe-bound Integer pack pass real norn check --foundation", () => {
    const safePack = `domain safe_budget version 1.0.0
  scoped_by org, environment
  access safe_budget.desk

refusals
  | insufficient as precondition

object Budget [core.Process]
  remaining as NonNegative Integer

action spend
  pins budget as Budget
  takes
    | amount as Positive Integer
  requires
    | budget.remaining >= input.amount else insufficient
  set
    | budget.remaining = budget.remaining - input.amount

permissions desk
  role clerk
`
    return Effect.runPromise(
      checkContract(
        "valid .norn packs are admitted by norn check --foundation with zero error diagnostics",
        [
          { file: "till.norn", source: TILL_NORN },
          { file: "safe_budget.norn", source: safePack },
        ],
        (pack) => Effect.tryPromise(() => checkNorn(pack.source, { file: pack.file })),
        (pack, checked) =>
          Effect.sync(() => {
            expect(checked.admitted).toBe(true)
            expect(checked.diagnostics.filter((d) => d.severity === "error")).toEqual([])
            for (const d of checked.diagnostics) {
              expect(d.span.file).toBe(pack.file)
              expect(d.code).not.toBe("NORN-LANG-INTERNAL-UNMAPPED")
            }
          }),
      ),
    )
  })

  test("real norn-checker IFC refusal maps back to exact .norn span with zero TS leakage", () => {
    const leaky = `domain leak version 1.0.0
  scoped_by org, environment
  access leak.desk

object Box [inventory.Location]
  secret_weight as 0 to 1000, restricted to leak.secret
  public_flag as Bool

action leak_it
  pins box as Box
  set
    | box.public_flag = box.secret_weight > 500

permissions desk
  role clerk
`
    return Effect.runPromise(
      checkContract(
        "checker IFC refusals map back to the exact .norn line with zero TS leakage",
        [{ file: "leak.norn", source: leaky, expectedCode: "v2.ifc.flow", expectedLine: 12 }],
        (c) => Effect.tryPromise(() => checkNorn(c.source, { file: c.file })),
        (c, checked) =>
          Effect.sync(() => {
            expect(checked.admitted).toBe(false)
            expect(checked.diagnostics.length).toBeGreaterThan(0)
            const ifc = checked.diagnostics.find((d) => d.code === c.expectedCode)
            expect(ifc).toBeDefined()
            expect(ifc!.span.file).toBe(c.file)
            expect(ifc!.span.line).toBe(c.expectedLine)
            expect(ifc!.code).not.toBe("NORN-LANG-INTERNAL-UNMAPPED")
          }),
      ),
    )
  })

  test("R2 regressions: checkNorn surfaces compile errors, enforces bidirectional lifecycles, and preserves negative ints", () => {
    const missingProp = `domain bad version 1.0.0
  scoped_by org, environment
  access bad.desk

object Box [core.Process]
  a as 0 to 10

action touch
  pins box as Box
  set
    | box.a = box.zzz

permissions desk
  role clerk
`
    const wrongFrom = `domain lc version 1.0.0
  scoped_by org, environment
  access lc.desk

refusals
  | not_open as precondition

object Item [core.Process]
  states starts at open
    | mid -> done by go

action go
  pins item as Item
  requires
    | item.status is open else not_open
  set
    | item.status = done

permissions desk
  role clerk
`
    const negSrc = `domain neg version 1.0.0
  scoped_by org, environment
  access neg.desk

object Temp [core.Process]
  c as -100 to 100

action freeze
  pins t as Temp
  set
    | t.c = -5

permissions desk
  role clerk
`
    return Effect.runPromise(
      checkProperty(
        "compile errors, bidirectional lifecycles, and negative literals obey compiler contracts",
        ["missing_prop", "wrong_from", "neg_literal"] as const,
        (kind) =>
          Effect.tryPromise(async () => {
            if (kind === "missing_prop") {
              const badCheck = await checkNorn(missingProp, { file: "bad.norn" })
              expect(badCheck.admitted).toBe(false)
              expect(badCheck.diagnostics.length).toBeGreaterThan(0)
              expect(badCheck.diagnostics[0]!.code).toBe("NORN-V2-NAME")
              expect(badCheck.diagnostics[0]!.span.file).toBe("bad.norn")
              expect(badCheck.diagnostics[0]!.span.line).toBe(11)
            } else if (kind === "wrong_from") {
              const wrongFromCheck = await checkNorn(wrongFrom, { file: "wrong_from.norn" })
              expect(wrongFromCheck.admitted).toBe(false)
              expect(wrongFromCheck.diagnostics.some((d) => d.code === "NORN-LANG-LIFECYCLE-MISMATCH")).toBe(true)
              let compileThrew = false
              try {
                await compileNorn(wrongFrom, { file: "wrong_from.norn" })
              } catch (err) {
                compileThrew =
                  err instanceof NornLangError &&
                  err.diagnostics.some((d) => d.code === "NORN-LANG-LIFECYCLE-MISMATCH")
              }
              expect(compileThrew).toBe(true)
            } else {
              const compiledNeg = await compileNorn(negSrc, { file: "neg.norn" })
              const printedNeg = printIrToNorn(compiledNeg.artifacts)
              const recompiledNeg = await compileNorn(printedNeg, { file: "neg.ir.norn" })
              expect(recompiledNeg.semanticHash).toBe(compiledNeg.semanticHash)
            }
          }),
      ),
    )
  })

  test("R7/R8 regressions: compiled additivity, semi_additive, currencySource, Money, scale-0 additive, and optional variants round-trip to identical hash", () => {
    const decimalMetaSrc = `domain dec_meta version 1.0.0
  scoped_by org, environment
  access dec_meta.desk

object Ledger [core.Process]
  currency as EGP | USD
  add_amt as 0.00 to 5.00, additive
  semi_amt as 0.00 to 5.00, semi_additive
  curr_amt as 0.00 to 5.00 in currency
  money_amt as NonNegative Money in currency
  scale0_add as 0 to 5, additive
  opt_money as NonNegative Money?
  opt_money_curr as NonNegative Money in currency?
  opt_semi as 0.00 to 5.00?, semi_additive
  opt_scale0_add as 0 to 5?, additive

permissions desk
  role clerk
`
    return Effect.runPromise(
      checkContract(
        "compiled decimal metadata properties preserve additivity, currencySource, and optionals across IR round-trip",
        [{ file: "dec_meta.norn", source: decimalMetaSrc }],
        (item) =>
          Effect.tryPromise(async () => ({
            compiled: await compileNorn(item.source, { file: item.file }),
          })),
        (_item, out) =>
          Effect.tryPromise(async () => {
            const printed = printIrToNorn(out.compiled.artifacts)
            expect(printed).toContain("add_amt as 0.00 to 5.00, additive")
            expect(printed).toContain("semi_amt as 0.00 to 5.00, semi_additive")
            expect(printed).toContain("curr_amt as 0.00 to 5.00 in currency")
            expect(printed).toContain("money_amt as 0.00 to 999999999999.99 in currency, additive")
            expect(printed).toContain("scale0_add as 0 to 5, additive")
            expect(printed).toContain("opt_money as 0.00 to 999999999999.99?, additive")
            expect(printed).toContain("opt_money_curr as 0.00 to 999999999999.99 in currency?, additive")
            expect(printed).toContain("opt_semi as 0.00 to 5.00?, semi_additive")
            expect(printed).toContain("opt_scale0_add as 0 to 5?, additive")
            expect(formatNorn(printed, "dec_meta.ir.norn")).toBe(printed)
            const recompiled = await compileNorn(printed, { file: "dec_meta.ir.norn" })
            expect(recompiled.definitionHashes).toEqual(out.compiled.definitionHashes)
            expect(recompiled.semanticHash).toBe(out.compiled.semanticHash)
          }),
      ),
    )
  })

  test("exhaustive corpus audit: every compilable v2 TS fixture across the repo either round-trips to an identical semantic hash or explicitly refuses", () =>
    Effect.runPromise(
      checkProperty(
        "every compilable v2 TS fixture across the repo either round-trips with identical semantic hash or explicitly refuses",
        [
          [
            resolve(ROOT, "crates/norn-cli/tests/fixtures"),
            resolve(ROOT, "crates/norn-authoring/tests/fixtures"),
            resolve(ROOT, "crates/norn-api/tests/fixtures"),
            resolve(ROOT, "fixtures/authoring_v2"),
          ],
        ] as const,
        (roots) =>
          Effect.tryPromise(async () => {
            const files: string[] = []
            const walk = (dir: string): void => {
              if (!existsSync(dir)) return
              for (const entry of readdirSync(dir, { withFileTypes: true })) {
                const full = join(dir, entry.name)
                if (entry.isDirectory()) {
                  walk(full)
                } else if (entry.name.endsWith(".ts")) {
                  const text = readFileSync(full, "utf8")
                  if (text.includes("@norn/authoring/v2")) {
                    files.push(full)
                  }
                }
              }
            }
            for (const r of roots) walk(r)
            files.sort()
            expect(files.length).toBeGreaterThanOrEqual(40)

            let compiledCount = 0
            let roundTrippedCount = 0
            let refusedCount = 0

            for (const fullPath of files) {
              let compiled
              try {
                compiled = await compileTsFile(fullPath)
              } catch {
                continue
              }
              compiledCount++

              let printed: string
              try {
                printed = printIrToNorn(compiled.artifacts)
              } catch {
                refusedCount++
                continue
              }

              const recompiled = await compileNorn(printed, { file: `${fullPath}.ir.norn` })
              expect(recompiled.definitionHashes).toEqual(compiled.definitionHashes)
              expect(recompiled.semanticHash).toBe(compiled.semanticHash)
              roundTrippedCount++
            }

            expect(compiledCount).toBeGreaterThanOrEqual(30)
            expect(roundTrippedCount).toBeGreaterThanOrEqual(15)
            expect(roundTrippedCount + refusedCount).toBe(compiledCount)
          }),
      ),
    ))

  test("v1.1 parity: non_blank, intervals_overlap, through, snapshot, optional-link exists, derived aggregates, reversals, immutable/create_only/lifecycle.immutable, partitionBy, and multi-marking order match TS and round-trip bit-for-bit", () => {
    const cases: readonly { readonly name: string; readonly norn: string; readonly ts: string; readonly checkFoundation?: boolean }[] = [
      {
        name: "non_blank_and_intervals_overlap",
        checkFoundation: true,
        norn: `domain booking version 1.0.0
  scoped_by org, environment
  access booking.desk

refusals
  | overlaps as conflict

object Reservation [core.Process]
  code as Text up to 32 bytes, non_blank
  note as Text up to 64 bytes?, non_blank
  secret_ref as Text up to 32 bytes, non_blank, protected by booking.pii
  room as Text up to 32 bytes
  starts_at as Instant
  ends_at as Instant
  no overlap room_window on starts_at to ends_at per room

action check_slot
  pins existing as Reservation
  takes
    | s as Instant
    | e as Instant
  requires
    | not intervals_overlap(existing.starts_at, existing.ends_at, input.s, input.e) else overlaps
  set
    | existing.room = existing.room

permissions desk
  role clerk
`,
        ts: `import { E, Norn, T } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace: "booking", version: "1.0.0", scope: ["org", "environment"], access: "booking.desk" })
export const overlaps = Norn.refusal(d, { code: "overlaps", status: "conflict" })
export const Reservation = Norn.object(d, {
  name: "Reservation",
  implements: ["core.Process"],
  properties: {
    code: T.text({ maxBytes: 32, nonBlank: true }),
    note: T.option(T.text({ maxBytes: 64, nonBlank: true })),
    secret_ref: T.protected("booking.pii", T.text({ maxBytes: 32, nonBlank: true })),
    room: T.text({ maxBytes: 32 }),
    starts_at: T.instant(),
    ends_at: T.instant(),
  },
})
export const room_window = Norn.noOverlap(d, { id: "room_window", on: Reservation, start: "starts_at", end: "ends_at", partitionBy: ["room"] })
export const check_slot = Norn.action(d, {
  id: "check_slot",
  pins: { existing: Reservation },
  input: { s: T.instant(), e: T.instant() },
  refusal: [overlaps],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.intervalsOverlap(ctx.existing.starts_at, ctx.existing.ends_at, ctx.input.s, ctx.input.e), overlaps)],
    write: { existing: { room: ctx.existing.room } },
  }),
})
export const desk = Norn.access(d, { id: "desk", roles: ["clerk"] })
`,
      },
      {
        name: "through_snapshot_marked_currency_and_optional_exists",
        checkFoundation: true,
        norn: `domain sales version 1.0.0
  scoped_by org, environment
  access sales.desk

refusals
  | missing_reviewer as precondition

object Customer [core.Process]
  name as Text up to 64 bytes, non_blank
  currency as EGP | USD
  unit_price as 0.01 to 10000.00 in currency, restricted to sales.pricing

object Reviewer [core.Process]
  name as Text up to 64 bytes, non_blank

object Order [core.Process]
  link customer to Customer (one)
  link reviewer to Reviewer (optional)
  customer_name as through customer.name
  snap_currency as snapshot customer.currency
  snap_price as snapshot customer.unit_price, restricted to sales.audit
  reviewer_name as snapshot reviewer.name
  multi_marked as Text up to 32 bytes, restricted to sales.m1, restricted to sales.m2

object OrderLine [core.Process]
  link order to Order (one)
  cust_name_via_order as through order.customer.name
  snap_cust_name as snapshot order.customer.name

action create_order
  pins cust as Customer
  creates order as Order
  set
    | order.customer = cust
    | order.multi_marked = "ok"

action create_line
  pins order as Order
  creates line as OrderLine
  set
    | line.order = order

action check_reviewer
  pins order as Order
  requires
    | order.reviewer.name is present else missing_reviewer
  set
    | order.multi_marked = "checked"

permissions desk
  role clerk
    | can run all
    | can reveal sales.pricing, sales.audit, sales.m1, sales.m2
`,
        ts: `import { E, Norn, T, marking } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace: "sales", version: "1.0.0", scope: ["org", "environment"], access: "sales.desk" })
export const missing_reviewer = Norn.refusal(d, { code: "missing_reviewer", status: "precondition" })
export const Customer = Norn.object(d, {
  name: "Customer",
  implements: ["core.Process"],
  properties: {
    name: T.text({ maxBytes: 64, nonBlank: true }),
    currency: T.enum(["EGP", "USD"]),
    unit_price: marking("sales.pricing", T.decimal({ scale: 2, lo: "0.01", hi: "10000.00", currencySource: { property: "currency" } })),
  },
})
export const Reviewer = Norn.object(d, {
  name: "Reviewer",
  implements: ["core.Process"],
  properties: {
    name: T.text({ maxBytes: 64, nonBlank: true }),
  },
})
export const Order = Norn.object(d, {
  name: "Order",
  implements: ["core.Process"],
  properties: {
    customer_name: T.through("customer", "name"),
    snap_currency: T.snapshot("customer", "currency"),
    snap_price: marking("sales.audit", T.snapshot("customer", "unit_price")),
    reviewer_name: T.snapshot("reviewer", "name"),
    multi_marked: marking("sales.m1", marking("sales.m2", T.text({ maxBytes: 32 }))),
  },
  links: {
    customer: T.link(Customer, "one"),
    reviewer: T.link(Reviewer, "optional"),
  },
})
export const OrderLine = Norn.object(d, {
  name: "OrderLine",
  implements: ["core.Process"],
  properties: {
    cust_name_via_order: T.through(["order", "customer"], "name"),
    snap_cust_name: T.snapshot(["order", "customer"], "name"),
  },
  links: {
    order: T.link(Order, "one"),
  },
})
export const create_order = Norn.action(d, {
  id: "create_order",
  pins: { cust: Customer },
  produces: { order: Order },
  decide: (ctx) => ({
    refuse: [],
    write: { order: { customer: ctx.cust, multi_marked: "ok" } },
  }),
})
export const create_line = Norn.action(d, {
  id: "create_line",
  pins: { order: Order },
  produces: { line: OrderLine },
  decide: (ctx) => ({
    refuse: [],
    write: { line: { order: ctx.order } },
  }),
})
export const check_reviewer = Norn.action(d, {
  id: "check_reviewer",
  pins: { order: Order },
  refusal: [missing_reviewer],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.not(E.exists("order", "reviewer", "name")), missing_reviewer)],
    write: { order: { multi_marked: "checked" } },
  }),
})
export const desk = Norn.access(d, {
  id: "desk",
  roles: ["clerk"],
  reveal: { clerk: ["sales.pricing", "sales.audit", "sales.m1", "sales.m2"] },
})
`,
      },
      {
        name: "derived_aggregates_and_latest_first_reversal",
        checkFoundation: true,
        norn: `domain ledger_agg version 1.0.0
  scoped_by org, environment
  access ledger_agg.ops

object Bucket [core.Process]
  currency as USD | EUR
  entry_count as derived_count Posting via bucket
    | hi 100000
    | where not reversed
  balance as derived_sum Posting.amount via bucket as -1000000.00 to 1000000.00 in currency, additive, restricted to ledger_agg.audit
    | where active
    | negate_when is_reversal

object Posting [core.Process]
  reversible latest_first by bucket
  active as Bool
  amount as 0.01 to 100000.00 in bucket.currency, additive, restricted to ledger_agg.audit
  link bucket to Bucket (one)

object Note [core.Process]
  reversible any
  body as Text up to 64 bytes

action post
  pins bucket as Bucket
  creates posting as Posting
  takes
    | amount as 0.01 to 100000.00
  set
    | posting.active = true
    | posting.amount = input.amount
    | posting.bucket = bucket

action undo
  pins bucket as Bucket, orig as Posting
  creates rev as Posting
  reverses orig as rev
  set
    | rev.active = orig.active
    | rev.amount = orig.amount
    | rev.bucket = bucket

permissions ops
  role clerk
    | can run post, undo
    | can reveal ledger_agg.audit
`,
        ts: `import { E, Norn, T, marking } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace: "ledger_agg", version: "1.0.0", scope: ["org", "environment"], access: "ledger_agg.ops" })
export const Bucket = Norn.object(d, {
  name: "Bucket",
  implements: ["core.Process"],
  properties: {
    currency: T.enum(["USD", "EUR"]),
    entry_count: T.derivedCount({
      from: "ledger_agg.Posting",
      via: "bucket",
      hi: 100000,
      where: (row) => E.not(row.reversed),
    }),
    balance: marking("ledger_agg.audit", T.derivedSum({
      from: "ledger_agg.Posting",
      via: "bucket",
      field: "amount",
      type: T.decimal({ scale: 2, lo: "-1000000.00", hi: "1000000.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } }),
      where: (row) => row.active,
      negateWhen: (row) => row.is_reversal,
    })),
  },
})
export const Posting = Norn.object(d, {
  name: "Posting",
  implements: ["core.Process"],
  reversible: { order: "latest_first", parent: "bucket" },
  properties: {
    active: T.bool(),
    amount: marking("ledger_agg.audit", T.decimal({ scale: 2, lo: "0.01", hi: "100000.00", currencySource: { links: ["bucket"], property: "currency" }, additivity: { kind: "additive" } })),
  },
  links: {
    bucket: T.link(Bucket, "one"),
  },
})
export const Note = Norn.object(d, {
  name: "Note",
  implements: ["core.Process"],
  reversible: { order: "any" },
  properties: {
    body: T.text({ maxBytes: 64 }),
  },
})
export const post = Norn.action(d, {
  id: "post",
  pins: { bucket: Bucket },
  produces: { posting: Posting },
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "100000.00" }) },
  decide: (ctx) => ({
    refuse: [],
    write: { posting: { active: true, amount: ctx.input.amount, bucket: ctx.bucket } },
  }),
})
export const undo = Norn.action(d, {
  id: "undo",
  pins: { bucket: Bucket, orig: Posting },
  produces: { rev: Posting },
  reverses: { target: "orig", produced: "rev" },
  decide: (ctx) => ({
    refuse: [],
    write: { rev: { active: ctx.orig.active, amount: ctx.orig.amount, bucket: ctx.bucket } },
  }),
})
export const ops = Norn.access(d, {
  id: "ops",
  grants: { clerk: [post, undo] },
  reveal: { clerk: ["ledger_agg.audit"] },
})
`,
      },
      {
        name: "marked_reversible_parent_revision_inheritance",
        norn: `domain rev_mark version 1.0.0
  scoped_by org, environment
  access rev_mark.ops

object Account [core.Process]
  name as Text up to 32 bytes

object Entry [core.Process] restricted to rev_mark.secret
  reversible latest_first by account
  amount as 1 to 1000
  link account to Account (one)

permissions ops
  role clerk
    | can run all
    | can reveal rev_mark.secret
`,
        ts: `import { Norn, T } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace: "rev_mark", version: "1.0.0", scope: ["org", "environment"], access: "rev_mark.ops" })
export const Account = Norn.object(d, {
  name: "Account",
  implements: ["core.Process"],
  properties: { name: T.text({ maxBytes: 32 }) },
})
export const Entry = Norn.object(d, {
  name: "Entry",
  implements: ["core.Process"],
  markings: ["rev_mark.secret"],
  reversible: { order: "latest_first", parent: "account" },
  properties: { amount: T.int({ lo: 1, hi: 1000 }) },
  links: { account: T.link(Account, "one") },
})
export const ops = Norn.access(d, { id: "ops", roles: ["clerk"], reveal: { clerk: ["rev_mark.secret"] } })
`,
      },
      {
        name: "immutable_create_only_and_lifecycle_immutable",
        checkFoundation: true,
        norn: `domain change_rules version 1.0.0
  scoped_by org, environment
  access change_rules.desk

refusals
  | not_draft as precondition

object AuditEntry [core.Process]
  immutable
  entry_id as Text up to 32 bytes, non_blank

object Invoice [core.Process]
  number as Text up to 32 bytes, non_blank, create_only
  memo as Text up to 128 bytes
  states starts at draft
    | draft -> posted by post_invoice
    | draft -> voided by void_invoice
    | immutable voided, posted

action create_invoice
  creates inv as Invoice
  takes
    | number as Text up to 32 bytes
    | memo as Text up to 128 bytes
  set
    | inv.number = input.number
    | inv.memo = input.memo
    | inv.status = draft

action post_invoice
  pins inv as Invoice
  requires
    | inv.status is draft else not_draft
  set
    | inv.status = posted

action void_invoice
  pins inv as Invoice
  requires
    | inv.status is draft else not_draft
  set
    | inv.status = voided

permissions desk
  role clerk
`,
        ts: `import { Norn, T } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace: "change_rules", version: "1.0.0", scope: ["org", "environment"], access: "change_rules.desk" })
export const not_draft = Norn.refusal(d, { code: "not_draft", status: "precondition" })
export const AuditEntry = Norn.object(d, {
  name: "AuditEntry",
  implements: ["core.Process"],
  immutable: true,
  properties: {
    entry_id: T.text({ maxBytes: 32, nonBlank: true }),
  },
})
export const Invoice = Norn.object(d, {
  name: "Invoice",
  implements: ["core.Process"],
  properties: {
    number: T.text({ maxBytes: 32, nonBlank: true }),
    memo: T.text({ maxBytes: 128 }),
  },
  createOnly: ["number"],
  lifecycle: { states: ["draft", "posted", "voided"], initial: "draft", immutable: ["voided", "posted"] },
})
export const create_invoice = Norn.action(d, {
  id: "create_invoice",
  produces: { inv: Invoice },
  input: { number: T.text({ maxBytes: 32 }), memo: T.text({ maxBytes: 128 }) },
  decide: (ctx) => ({
    refuse: [],
    write: { inv: { number: ctx.input.number, memo: ctx.input.memo, status: "draft" } },
  }),
})
export const post_invoice = Norn.action(d, {
  id: "post_invoice",
  pins: { inv: Invoice },
  refusal: [not_draft],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.inv.status !== "draft", not_draft)],
    write: { inv: { status: "posted" } },
  }),
})
export const void_invoice = Norn.action(d, {
  id: "void_invoice",
  pins: { inv: Invoice },
  refusal: [not_draft],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.inv.status !== "draft", not_draft)],
    write: { inv: { status: "voided" } },
  }),
})
export const desk = Norn.access(d, { id: "desk", roles: ["clerk"] })
`,
      },
      {
        name: "aggregate_keyword_collision_properties",
        norn: `domain agg_kw version 1.0.0
  scoped_by org, environment
  access agg_kw.ops

object Bucket [core.Process]
  cnt_row as derived_count Entry via bucket
    | where row.row
  cnt_self as derived_count Entry via bucket
    | where row.self
  cnt_none as derived_count Entry via bucket
    | where row.none
  sum_true as derived_sum Entry.amount via bucket as -1000.00 to 1000.00
    | where row.true
    | negate_when row.false

object Entry [core.Process]
  row as Bool
  self as Bool
  none as Bool
  true as Bool
  false as Bool
  amount as 0.01 to 100.00
  link bucket to Bucket (one)

permissions ops
  role admin
    | can run all
`,
        ts: `import { Norn, T } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace: "agg_kw", version: "1.0.0", scope: ["org", "environment"], access: "agg_kw.ops" })
export const Bucket = Norn.object(d, {
  name: "Bucket",
  implements: ["core.Process"],
  properties: {
    cnt_row: T.derivedCount({ from: "agg_kw.Entry", via: "bucket", where: (row) => row.row }),
    cnt_self: T.derivedCount({ from: "agg_kw.Entry", via: "bucket", where: (row) => row.self }),
    cnt_none: T.derivedCount({ from: "agg_kw.Entry", via: "bucket", where: (row) => row.none }),
    sum_true: T.derivedSum({
      from: "agg_kw.Entry",
      via: "bucket",
      field: "amount",
      type: T.decimal({ scale: 2, lo: "-1000.00", hi: "1000.00" }),
      where: (row) => row.true,
      negateWhen: (row) => row.false,
    }),
  },
})
export const Entry = Norn.object(d, {
  name: "Entry",
  implements: ["core.Process"],
  properties: {
    row: T.bool(),
    self: T.bool(),
    none: T.bool(),
    true: T.bool(),
    false: T.bool(),
    amount: T.decimal({ scale: 2, lo: "0.01", hi: "100.00" }),
  },
  links: { bucket: T.link(Bucket, "one") },
})
export const ops = Norn.access(d, { id: "ops", roles: ["admin"] })
`,
      },
    ]

    return Effect.runPromise(
      checkOracle(
        "every v1.1 construct matches TS semantic and per-definition hashes and survives IR -> .norn -> IR round-trip",
        cases,
        {
          oracle: (c) =>
            Effect.tryPromise(async () => {
              const dir = mkdtempSync(join(tmpdir(), `norn-v11-${c.name}-`))
              try {
                const tsPath = join(dir, `${c.name}.ts`)
                writeFileSync(tsPath, c.ts, "utf8")
                const fromTs = await compileTsFile(tsPath)
                return {
                  definitionHashes: Object.fromEntries(fromTs.definitionHashes),
                  semanticHash: fromTs.semanticHash,
                }
              } finally {
                rmSync(dir, { recursive: true, force: true })
              }
            }),
          subject: (c) =>
            Effect.tryPromise(async () => {
              const formatted = formatNorn(c.norn, `${c.name}.norn`)
              expect(formatNorn(formatted, `${c.name}.norn`)).toBe(formatted)
              const fromNorn = await compileNorn(formatted, { file: `${c.name}.norn` })
              const printed = printIrToNorn(fromNorn.artifacts)
              expect(formatNorn(printed, `${c.name}.ir.norn`)).toBe(printed)
              const recompiled = await compileNorn(printed, { file: `${c.name}.ir.norn` })
              expect(recompiled.definitionHashes).toEqual(fromNorn.definitionHashes)
              expect(recompiled.semanticHash).toBe(fromNorn.semanticHash)
              if (c.checkFoundation === true) {
                const checked = await checkNorn(formatted, { file: `${c.name}.norn` })
                expect(checked.admitted).toBe(true)
                expect(checked.diagnostics.filter((d) => d.severity === "error")).toEqual([])
              }
              return {
                definitionHashes: Object.fromEntries(fromNorn.definitionHashes),
                semanticHash: fromNorn.semanticHash,
              }
            }),
        },
      ),
    )
  })
})
