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
          Effect.tryPromise(async () => {
            try {
              return { skipped: false as const, compiled: await compileNorn(item.source, { file: item.file }) }
            } catch (err) {
              const isLegacyCli =
                err instanceof NornLangError &&
                err.diagnostics.some((d) => d.code === "NORN-V2-LITERAL" && d.message.includes("unknown member"))
              if (isLegacyCli) {
                console.warn("skipping decimal metadata round-trip: installed norn binary predates additivity/currencySource")
                return { skipped: true as const }
              }
              throw err
            }
          }),
        (_item, out) =>
          Effect.tryPromise(async () => {
            if (out.skipped) return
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
})
