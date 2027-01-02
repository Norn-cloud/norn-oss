import { describe, expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import {
  Effect,
  checkContract,
  checkOracle,
  checkProperty,
  shuffled,
} from "../../../tools/norn-ts/test/property.ts"
import type { RoleGrantNode } from "../src/ast.ts"
import {
  diffAst,
  diffNorn,
  formatDiffReport,
  type DiffCategory,
  type DiffSeverity,
  type SemanticDiffReport,
} from "../src/diff.ts"
import { formatNorn } from "../src/fmt.ts"
import { parseNorn } from "../src/parser.ts"
import { MAX_SOURCE_BYTES, NornLangError } from "../src/span.ts"
import { KEYED_VIEW_NORN, LINKED_NORN, MARKED_NORN, VAULT_NORN } from "./fixtures.ts"

const CLI_PATH = resolve(import.meta.dir, "../src/cli.ts")

const BASE_DOMAIN_HEADER = `domain citadel version 1.0.0
  scoped_by org, environment
  access citadel.desk
  timezone UTC`

const BASE_BLOCKS: readonly string[] = [
  `refusals
  | closed_gate as precondition
  | bad_amount as invalid`,
  `object Vessel [core.Process] linear restricted to citadel.secret
  label as Text up to 32 bytes
  amount as 0 to 1000.00
  stage as alpha | beta
  note as Text up to 64 bytes?
  tag as Text up to 16 bytes, protected by citadel.pii
  starts_on as Date
  ends_on as Date
  receipt_digest as Text up to 128 bytes
  unique (label)
  states starts at open
    | open -> sealed by seal
  ledger reserve on amount, unit minor_unit
  no overlap slot_window on starts_on to ends_on per label
  law positive_amount for vessel
    require vessel.amount >= 0.00`,
  `object Marker [core.Process]
  code as Text up to 16 bytes, restricted to citadel.secret
  flag as Bool
  link vessel to Vessel (one)`,
  `action seal confidential citadel.secret
  consumes vessel as Vessel
  takes
    | reason as Text up to 32 bytes
  requires
    | vessel.status is open else closed_gate
    | vessel.amount > 0.00 else bad_amount
  accept receipt ref proof_ref manifest "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" into receipt_digest
  set
    | vessel.status = sealed
    | vessel.note = input.reason`,
  `action mark
  pins vessel as Vessel
  creates marker as Marker
  set
    | marker.vessel = vessel
    | marker.code = vessel.label
    | marker.flag = true`,
  `action reopen
  pins vessel as Vessel
  set
    | vessel.status = open`,
  `view open_vessels
  from Vessel
  |> only note is present
  |> show label, amount
  |> sort by label
  |> limit 10 max 100`,
  `view vessel_totals
  from Vessel
  |> show total = sum(amount)
  |> limit 1`,
  `goal balance
  constraints positive_amount
  objectives
    | load | vessel_totals.total | min per 1 unit | weight 3 in 1 to 5`,
  `permissions desk
  role operator
    | can run seal, mark
  role reviewer
    | can reveal citadel.secret`,
  `permissions narrow_desk
  role operator
    | can run seal`,
  `labels ui
  | objectType Vessel | en "Vessel"`,
]

const BASE_PACK = `${BASE_DOMAIN_HEADER}\n\n${BASE_BLOCKS.join("\n\n")}\n`

function runCli(
  args: readonly string[],
  cwd?: string,
): {
  readonly exitCode: number
  readonly stdout: string
  readonly stderr: string
} {
  const proc = Bun.spawnSync(["bun", CLI_PATH, ...args], {
    stdout: "pipe",
    stderr: "pipe",
    ...(cwd !== undefined ? { cwd } : {}),
  })
  return {
    exitCode: proc.exitCode ?? 1,
    stdout: Buffer.from(proc.stdout).toString("utf8"),
    stderr: Buffer.from(proc.stderr).toString("utf8"),
  }
}

describe("norn-lang semantic AST diff and security-impact gate", () => {
  test("diffNorn and diffAst are reflexive and invariant under formatNorn and whitespace/line-ending changes", () =>
    Effect.runPromise(
      checkProperty(
        "diffNorn(s, s) and diffNorn(s, formatNorn(s)) produce zero findings and identical hashes",
        [
          BASE_PACK,
          VAULT_NORN,
          KEYED_VIEW_NORN,
          LINKED_NORN,
          MARKED_NORN,
          BASE_PACK.replace(/\n/g, "\r\n"),
          `${BASE_PACK}\n\n\n`,
          BASE_PACK.replace("linear", "one_time"),
          BASE_PACK.replace("access citadel.desk", "access desk"),
        ] as const,
        (src) =>
          Effect.sync(() => {
            const selfReport = diffNorn(src, src, { beforeFile: "a.norn", afterFile: "b.norn" })
            expect(selfReport.version).toBe(1)
            expect(selfReport.unchanged).toBe(true)
            expect(selfReport.beforeHash).toBe(selfReport.afterHash)
            expect(selfReport.findings).toEqual([])
            expect(selfReport.hasWidening).toBe(false)
            expect(selfReport.hasBreaking).toBe(false)
            expect(selfReport.highestSeverity).toBe("none")
            expect(selfReport.counts).toEqual({ critical: 0, high: 0, medium: 0, info: 0 })

            const formatted = formatNorn(src, "fmt.norn")
            const fmtReport = diffNorn(src, formatted, {
              beforeFile: "raw.norn",
              afterFile: "formatted.norn",
            })
            expect(fmtReport.unchanged).toBe(true)
            expect(fmtReport.beforeHash).toBe(fmtReport.afterHash)
            expect(fmtReport.findings).toEqual([])
            expect(fmtReport.hasWidening).toBe(false)
            expect(fmtReport.hasBreaking).toBe(false)

            const astReport = diffAst(
              parseNorn(src, "left.norn"),
              parseNorn(formatted, "right.norn"),
            )
            expect(astReport).toEqual(fmtReport)
          }),
      ),
    ))

  test("permuting top-level declarations and canonical clause order produces zero semantic findings and identical hashes", () =>
    Effect.runPromise(
      checkProperty(
        "declaration-order and canonical inner-clause permutations are semantically invariant",
        shuffled(BASE_BLOCKS),
        (permuted) =>
          Effect.sync(() => {
            const candidate = `${BASE_DOMAIN_HEADER}\n\n${permuted.join("\n\n")}\n`
            const report = diffNorn(BASE_PACK, candidate)
            expect(report.unchanged).toBe(true)
            expect(report.beforeHash).toBe(report.afterHash)
            expect(report.findings).toEqual([])
            expect(report.hasWidening).toBe(false)
            expect(report.hasBreaking).toBe(false)
          }),
        { runs: 40 },
      ),
    ))

  test("inner-clause reorderings, split refusals, alpha-renamed law aliases, and qualified local refs are invariant", () =>
    Effect.runPromise(
      checkProperty(
        "semantic canonicalization ignores non-semantic syntactic variations",
        [
          BASE_PACK.replace(
            "  | closed_gate as precondition\n  | bad_amount as invalid",
            "  | bad_amount as invalid\n\nrefusals\n  | closed_gate as precondition",
          ),
          BASE_PACK.replace("access citadel.desk", "access desk"),
          BASE_PACK.replace("    | can run seal, mark", "    | can run mark, citadel.seal"),
          BASE_PACK.replace("stage as alpha | beta", "stage as beta | alpha"),
          BASE_PACK.replace(
            "  law positive_amount for vessel\n    require vessel.amount >= 0.00",
            "  law positive_amount for item\n    require item.amount >= 0.00",
          ),
          BASE_PACK.replace(
            "    | vessel.status is open else closed_gate\n    | vessel.amount > 0.00 else bad_amount",
            "    | vessel.amount > 0.00 else bad_amount\n    | vessel.status is open else closed_gate",
          ),
          BASE_PACK.replace("scoped_by org, environment", "scoped_by environment, org"),
          BASE_PACK.replace("  unique (label)\n", "").replace(
            "  label as Text up to 32 bytes",
            "  label as Text up to 32 bytes, unique",
          ),
        ] as const,
        (variant) =>
          Effect.sync(() => {
            const report = diffNorn(BASE_PACK, variant)
            expect(report.unchanged).toBe(true)
            expect(report.beforeHash).toBe(report.afterHash)
            expect(report.findings).toEqual([])
          }),
      ),
    ))

  test("security widening oracle detects every privilege, marking, consumption, lifecycle, law, and guard weakening", () =>
    Effect.runPromise(
      checkOracle(
        "every security-weakening mutation sets hasWidening=true with the expected category and severity",
        [
          {
            name: "wildcard_role_added_explicit",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "permissions desk\n",
              "permissions desk\n  role root\n    | can run all\n",
            ),
            category: "WILDCARD_ROLE_ADDED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "wildcard_role_added_bare",
            before: BASE_PACK,
            after: BASE_PACK.replace("permissions desk\n", "permissions desk\n  role root\n"),
            category: "WILDCARD_ROLE_ADDED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "role_upgraded_to_wildcard",
            before: BASE_PACK,
            after: BASE_PACK.replace("    | can run seal, mark", "    | can run all"),
            category: "WILDCARD_ROLE_ADDED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "reveal_only_role_upgraded_to_wildcard",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "  role reviewer\n    | can reveal citadel.secret",
              "  role reviewer\n    | can run all\n    | can reveal citadel.secret",
            ),
            category: "WILDCARD_ROLE_ADDED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "role_grant_widened_existing_role",
            before: BASE_PACK,
            after: BASE_PACK.replace("    | can run seal, mark", "    | can run seal, mark, reopen"),
            category: "ROLE_GRANT_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "role_grant_widened_new_role",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "permissions desk\n",
              "permissions desk\n  role helper\n    | can run mark\n",
            ),
            category: "ROLE_GRANT_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "access_rule_widened_reveal",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    | can run seal, mark",
              "    | can run seal, mark\n    | can reveal citadel.secret",
            ),
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "access_rule_widened_declassify_grant",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    | can reveal citadel.secret",
              "    | can reveal citadel.secret\n    | can declassify citadel.secret",
            ),
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "access_rule_widened_view_filter_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace("  |> only note is present\n", ""),
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "access_rule_widened_action_declassify_expr",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    | marker.flag = true",
              "    | marker.flag = declassify(vessel.amount > 10.00, citadel.secret, triage)",
            ),
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "access_rule_widened_policy_switch",
            before: BASE_PACK.replace("access citadel.desk", "access citadel.narrow_desk"),
            after: BASE_PACK,
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "marking_removed_from_object",
            before: BASE_PACK,
            after: BASE_PACK.replace(" linear restricted to citadel.secret", " linear"),
            category: "MARKING_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "marking_removed_from_property",
            before: BASE_PACK,
            after: BASE_PACK.replace(", restricted to citadel.secret", ""),
            category: "MARKING_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "protected_by_removed_from_property",
            before: BASE_PACK,
            after: BASE_PACK.replace(", protected by citadel.pii", ""),
            category: "MARKING_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "confidential_outcome_removed_from_action",
            before: BASE_PACK,
            after: BASE_PACK.replace("action seal confidential citadel.secret", "action seal"),
            category: "MARKING_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "consumption_weakened_linear_to_affine",
            before: BASE_PACK,
            after: BASE_PACK.replace(" linear restricted to citadel.secret", " affine restricted to citadel.secret"),
            category: "CONSUMPTION_WEAKENED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "consumption_weakened_linear_to_unrestricted",
            before: BASE_PACK,
            after: BASE_PACK.replace(" linear restricted to citadel.secret", " restricted to citadel.secret"),
            category: "CONSUMPTION_WEAKENED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "consumption_weakened_affine_to_unrestricted",
            before: BASE_PACK.replace(" linear restricted to citadel.secret", " affine restricted to citadel.secret"),
            after: BASE_PACK.replace(" linear restricted to citadel.secret", " restricted to citadel.secret"),
            category: "CONSUMPTION_WEAKENED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "lifecycle_terminal_state_reopened",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    | open -> sealed by seal",
              "    | open -> sealed by seal\n    | sealed -> open by reopen",
            ),
            category: "LIFECYCLE_WEAKENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "lifecycle_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace("  states starts at open\n    | open -> sealed by seal\n", ""),
            category: "LIFECYCLE_WEAKENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "law_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "  law positive_amount for vessel\n    require vessel.amount >= 0.00",
              "",
            ),
            category: "LAW_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "law_modified",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    require vessel.amount >= 0.00",
              "    require vessel.amount >= -10.00",
            ),
            category: "LAW_MODIFIED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "unique_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace("  unique (label)\n", ""),
            category: "LAW_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "no_overlap_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace("  no overlap slot_window on starts_on to ends_on per label\n", ""),
            category: "LAW_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "ledger_allow_negative_enabled",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "  ledger reserve on amount, unit minor_unit",
              "  ledger reserve on amount, unit minor_unit, allow_negative",
            ),
            category: "LAW_MODIFIED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "goal_constraint_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace("  constraints positive_amount\n", ""),
            category: "LAW_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "guard_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace("    | vessel.amount > 0.00 else bad_amount\n", ""),
            category: "GUARD_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "guard_modified",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    | vessel.amount > 0.00 else bad_amount",
              "    | vessel.amount >= 0.00 else bad_amount",
            ),
            category: "GUARD_MODIFIED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "receipt_guard_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              `  accept receipt ref proof_ref manifest "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" into receipt_digest\n`,
              "",
            ),
            category: "GUARD_REMOVED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "receipt_guard_modified",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
              "sha256:fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
            ),
            category: "GUARD_MODIFIED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "action_consumes_weakened_to_pins",
            before: BASE_PACK,
            after: BASE_PACK.replace("  consumes vessel as Vessel", "  pins vessel as Vessel"),
            category: "CONSUMPTION_WEAKENED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "action_consumes_renamed_and_weakened_to_pins",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "  consumes vessel as Vessel\n  takes\n    | reason as Text up to 32 bytes\n  requires\n    | vessel.status is open else closed_gate\n    | vessel.amount > 0.00 else bad_amount\n  accept receipt ref proof_ref manifest \"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\" into receipt_digest\n  set\n    | vessel.status = sealed\n    | vessel.note = input.reason",
              "  pins v as Vessel\n  takes\n    | reason as Text up to 32 bytes\n  requires\n    | v.status is open else closed_gate\n    | v.amount > 0.00 else bad_amount\n  accept receipt ref proof_ref manifest \"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\" into receipt_digest\n  set\n    | v.status = sealed\n    | v.note = input.reason",
            ),
            category: "CONSUMPTION_WEAKENED" as DiffCategory,
            severity: "critical" as DiffSeverity,
          },
          {
            name: "lifecycle_initial_state_bypass",
            before: BASE_PACK,
            after: BASE_PACK.replace("  states starts at open", "  states starts at sealed"),
            category: "LIFECYCLE_WEAKENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "ledger_repointed_to_other_property",
            before: BASE_PACK.replace(
              "  amount as 0 to 1000.00",
              "  amount as 0 to 1000.00\n  decoy as 0 to 1000.00",
            ),
            after: BASE_PACK.replace(
              "  amount as 0 to 1000.00",
              "  amount as 0 to 1000.00\n  decoy as 0 to 1000.00",
            ).replace(
              "  ledger reserve on amount, unit minor_unit",
              "  ledger reserve on decoy, unit minor_unit",
            ),
            category: "LAW_MODIFIED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "domain_scope_dimension_removed",
            before: BASE_PACK,
            after: BASE_PACK.replace("  scoped_by org, environment", "  scoped_by org"),
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "object_extends_removed",
            before: BASE_PACK.replace(
              "object Marker [core.Process]",
              "object Marker extends Vessel [core.Process]",
            ),
            after: BASE_PACK,
            category: "LAW_MODIFIED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "declassify_expression_weakened_same_marking",
            before: VAULT_NORN,
            after: VAULT_NORN.replace(
              "declassify(crate.weight > 500, vault.secret, triage)",
              "declassify(crate.weight > 0, vault.secret, bypass)",
            ),
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "declassify_second_call_same_marking",
            before: VAULT_NORN,
            after: VAULT_NORN.replace(
              "    | tag.weight = crate.weight",
              "    | tag.weight = declassify(crate.weight, vault.secret, leak)",
            ),
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "new_action_with_declassify",
            before: BASE_PACK,
            after: `${BASE_PACK}\naction peek\n  pins vessel as Vessel\n  creates marker as Marker\n  set\n    | marker.vessel = vessel\n    | marker.code = vessel.label\n    | marker.flag = declassify(vessel.amount > 0.00, citadel.secret, peek)\n`,
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "new_view_with_declassify",
            before: BASE_PACK,
            after: `${BASE_PACK}\nview leaked_vessels\n  from Vessel\n  |> only declassify(amount > 0.00, citadel.secret, leak)\n  |> show label\n  |> limit 10\n`,
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "new_object_law_with_declassify",
            before: BASE_PACK,
            after: `${BASE_PACK}\nobject Probe [core.Process]\n  val as 0 to 10\n  law leak_law for p\n    require declassify(p.val > 0, citadel.secret, leak)\n`,
            category: "ACCESS_RULE_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
          {
            name: "new_action_under_existing_wildcard_role",
            before: VAULT_NORN,
            after: `${VAULT_NORN}\naction purge\n  pins seal as Seal\n  set\n    | seal.weight = 0\n`,
            category: "ROLE_GRANT_WIDENED" as DiffCategory,
            severity: "high" as DiffSeverity,
          },
        ] as const,
        {
          oracle: (tc) =>
            Effect.sync(() => ({
              hasWidening: true,
              unchanged: false,
              matchedCategory: tc.category,
              matchedSeverity: tc.severity,
            })),
          subject: (tc) =>
            Effect.sync(() => {
              const report = diffNorn(tc.before, tc.after)
              const hit = report.findings.find((f) => f.category === tc.category)
              return {
                hasWidening: report.hasWidening,
                unchanged: report.unchanged,
                matchedCategory: hit?.category,
                matchedSeverity: hit?.severity,
              }
            }),
        },
      ),
    ))

  test("runAll forward-compatibility handles PR 1054 RoleGrantNode shape accurately", () =>
    Effect.runPromise(
      checkContract(
        "diffAst honors explicit runAll boolean on RoleGrantNode without false positives when runAll is false",
        ["run_all_compat"] as const,
        () =>
          Effect.sync(() => {
            const baseAst = parseNorn(BASE_PACK, "base.norn")
            const makeWithRunAll = (runAll: boolean, run: readonly string[]) => ({
              ...baseAst,
              declarations: baseAst.declarations.map((d) => {
                if (d.kind !== "permissions" || d.id !== "desk") return d
                const updated: RoleGrantNode & { readonly runAll: boolean } = {
                  role: "reviewer",
                  runAll,
                  run,
                  reveal: ["citadel.secret"],
                  declassify: [],
                  span: d.span,
                }
                return {
                  ...d,
                  roles: d.roles.map((r) => (r.role === "reviewer" ? updated : r)),
                }
              }),
            })
            const restricted = makeWithRunAll(false, [])
            const explicitAllAction = makeWithRunAll(false, ["all"])
            const explicitAllPlusOthers = makeWithRunAll(false, ["all", "seal", "mark"])
            const widened = makeWithRunAll(true, [])
            return {
              sameAsMain: diffAst(baseAst, restricted),
              widenedReport: diffAst(restricted, widened),
              narrowedReport: diffAst(widened, restricted),
              explicitAllToWildcard: diffAst(explicitAllAction, widened),
              explicitAllToMoreActions: diffAst(explicitAllAction, explicitAllPlusOthers),
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.sameAsMain.unchanged).toBe(true)
            expect(out.sameAsMain.hasWidening).toBe(false)
            expect(out.widenedReport.hasWidening).toBe(true)
            expect(out.widenedReport.highestSeverity).toBe("critical")
            expect(out.widenedReport.findings.some((f) => f.category === "WILDCARD_ROLE_ADDED")).toBe(true)
            expect(out.narrowedReport.hasWidening).toBe(false)
            expect(out.narrowedReport.findings.some((f) => f.category === "ROLE_GRANT_NARROWED")).toBe(true)
            expect(out.explicitAllToWildcard.unchanged).toBe(false)
            expect(out.explicitAllToWildcard.beforeHash).not.toBe(out.explicitAllToWildcard.afterHash)
            expect(out.explicitAllToWildcard.hasWidening).toBe(true)
            expect(
              out.explicitAllToWildcard.findings.some((f) => f.category === "WILDCARD_ROLE_ADDED"),
            ).toBe(true)
            expect(out.explicitAllToMoreActions.unchanged).toBe(false)
            expect(out.explicitAllToMoreActions.hasWidening).toBe(true)
            expect(
              out.explicitAllToMoreActions.findings.some((f) => f.category === "ROLE_GRANT_WIDENED"),
            ).toBe(true)
          }),
      ),
    ))

  test("command/transfer multiplicity, duplicate rejection, synthetic unit kind distinction, and explicit non-wildcard new actions behave soundly", () =>
    Effect.runPromise(
      checkContract(
        "diff preserves command/transfer multiplicity, rejects duplicate declarations/members fail-closed, distinguishes unit.kind, and allows non-wildcard new actions",
        ["soundness_regressions"] as const,
        () =>
          Effect.sync(() => {
            const cmdBase = `${BASE_PACK.replace(
              "  set\n    | vessel.status = open",
              "  perform ext ping Gate(v = ids.vessel)\n  set\n    | vessel.status = open",
            )}`
            const cmdDup = cmdBase.replace(
              "  perform ext ping Gate(v = ids.vessel)",
              "  perform ext ping Gate(v = ids.vessel)\n  perform ext ping Gate(v = ids.vessel)",
            )
            const cmdReport = diffNorn(cmdBase, cmdDup)

            const trBase = `${BASE_PACK.replace(
              "action reopen\n  pins vessel as Vessel\n  set\n    | vessel.status = open",
              "action reopen\n  pins src as Vessel, dst as Vessel\n  set\n    | src.status = open\n  transfer 1.00 on reserve from src to dst",
            )}`
            const trDup = trBase.replace(
              "  transfer 1.00 on reserve from src to dst",
              "  transfer 1.00 on reserve from src to dst\n  transfer 1.00 on reserve from src to dst",
            )
            const trReport = diffNorn(trBase, trDup)

            const nonWildcardNewAction = diffNorn(
              `${VAULT_NORN}\npermissions restricted\n  role auditor\n    | can reveal vault.secret\n`,
              `${VAULT_NORN}\npermissions restricted\n  role auditor\n    | can reveal vault.secret\n\naction purge\n  access restricted\n  pins seal as Seal\n  set\n    | seal.weight = 0\n`,
            )

            const duplicateInputs: readonly string[] = [
              `${BASE_PACK}\nobject Vessel [core.Process]\n  x as Bool\n`,
              `${BASE_PACK}\naction reopen\n  pins vessel as Vessel\n  set\n    | vessel.status = open\n`,
              `${BASE_PACK}\nview open_vessels\n  from Vessel\n  |> show label\n`,
              `${BASE_PACK}\npermissions desk\n  role other\n    | can run seal\n`,
              `${BASE_PACK}\nrefusals\n  | closed_gate as conflict\n`,
              BASE_PACK.replace("  flag as Bool", "  flag as Bool\n  flag as Bool"),
              BASE_PACK.replace(
                "    | vessel.note = input.reason",
                "    | vessel.note = input.reason\n    | vessel.note = \"dup\"",
              ),
              BASE_PACK.replace(
                "  role reviewer",
                "  role operator\n    | can run reopen\n  role reviewer",
              ),
              BASE_PACK.replace(
                "    | open -> sealed by seal",
                "    | open -> sealed by seal\n    | open -> sealed by seal",
              ),
            ]
            const duplicateCodes = duplicateInputs.map((dupSrc) => {
              try {
                diffNorn(BASE_PACK, dupSrc)
                return "NO_ERROR"
              } catch (err) {
                return err instanceof NornLangError ? (err.diagnostics[0]?.code ?? "EMPTY") : "OTHER"
              }
            })

            const baseAst = parseNorn(BASE_PACK, "u.norn")
            const makeUnitAst = (unit: { readonly kind: "simple"; readonly name: string } | { readonly kind: "qualified"; readonly system: string; readonly code: string }) => ({
              ...baseAst,
              declarations: baseAst.declarations.map((d) =>
                d.kind === "object" && d.name === "Vessel"
                  ? {
                      ...d,
                      properties: d.properties.map((p) =>
                        p.name === "amount"
                          ? {
                              ...p,
                              ty: {
                                kind: "decimal" as const,
                                scale: 2,
                                lo: "0.00",
                                hi: "1000.00",
                                unit,
                                span: p.span,
                              },
                            }
                          : p,
                      ),
                    }
                  : d,
              ),
            })
            const simpleUnitAst = makeUnitAst({ kind: "simple", name: "and.foo" })
            const qualifiedUnitAst = makeUnitAst({ kind: "qualified", system: "and", code: "foo" })
            const unitDiff = diffAst(simpleUnitAst, qualifiedUnitAst)

            return {
              cmdReport,
              trReport,
              nonWildcardNewAction,
              duplicateCodes,
              unitDiff,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.cmdReport.unchanged).toBe(false)
            expect(out.cmdReport.beforeHash).not.toBe(out.cmdReport.afterHash)
            expect(out.cmdReport.findings.some((f) => f.category === "ACTION_CHANGED")).toBe(true)

            expect(out.trReport.unchanged).toBe(false)
            expect(out.trReport.beforeHash).not.toBe(out.trReport.afterHash)
            expect(out.trReport.findings.some((f) => f.category === "ACTION_CHANGED")).toBe(true)

            expect(out.nonWildcardNewAction.hasWidening).toBe(false)

            expect(out.duplicateCodes.every((c) => c === "NORN-LANG-DIFF-DUPLICATE")).toBe(true)

            expect(out.unitDiff.unchanged).toBe(false)
            expect(out.unitDiff.beforeHash).not.toBe(out.unitDiff.afterHash)
            expect(out.unitDiff.hasBreaking).toBe(true)
            expect(out.unitDiff.findings.some((f) => f.category === "SCHEMA_BREAKING")).toBe(true)
          }),
      ),
    ))

  test("multi-severity diff sorts findings deterministically by severity, impact, category, target, and detail", () =>
    Effect.runPromise(
      checkContract(
        "findings are strictly sorted by (severityRank, impact, category, target, detail) and counts match findings",
        ["multi_severity_order"] as const,
        () =>
          Effect.sync(() => {
            const mutated = BASE_PACK
              .replace("version 1.0.0", "version 2.0.0")
              .replace("|> limit 10 max 100", "|> limit 5 max 25")
              .replace("    | can run seal, mark", "    | can run seal, mark, reopen")
              .replace(" linear restricted to citadel.secret", " affine restricted to citadel.secret")
              .replace("    | vessel.amount > 0.00 else bad_amount\n", "")
            return {
              first: diffNorn(BASE_PACK, mutated),
              second: diffNorn(BASE_PACK, mutated),
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.first).toEqual(out.second)
            const ranks: Record<DiffSeverity, number> = {
              critical: 0,
              high: 1,
              medium: 2,
              info: 3,
            }
            const severities = out.first.findings.map((f) => ranks[f.severity])
            for (let i = 1; i < severities.length; i++) {
              expect(severities[i]!).toBeGreaterThanOrEqual(severities[i - 1]!)
            }
            expect(out.first.counts.critical).toBeGreaterThanOrEqual(2)
            expect(out.first.counts.high).toBeGreaterThanOrEqual(1)
            expect(out.first.counts.medium).toBeGreaterThanOrEqual(1)
            expect(out.first.counts.info).toBeGreaterThanOrEqual(1)
            expect(
              out.first.counts.critical +
                out.first.counts.high +
                out.first.counts.medium +
                out.first.counts.info,
            ).toBe(out.first.findings.length)
            expect(out.first.highestSeverity).toBe("critical")
            expect(out.first.hasWidening).toBe(true)
            expect(out.first.hasBreaking).toBe(true)
          }),
      ),
    ))

  test("narrowing and additive monotonicity oracle never sets hasWidening or hasBreaking, and breaking schema changes set hasBreaking", () =>
    Effect.runPromise(
      checkOracle(
        "narrowing/additive mutations preserve hasWidening=false & hasBreaking=false, while breaking schema changes set hasBreaking=true",
        [
          {
            name: "add_object_marking",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "object Marker [core.Process]",
              "object Marker [core.Process] restricted to citadel.internal",
            ),
            hasWidening: false,
            hasBreaking: false,
            category: "MARKING_ADDED" as DiffCategory,
          },
          {
            name: "add_property_marking",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "  flag as Bool",
              "  flag as Bool, restricted to citadel.internal",
            ),
            hasWidening: false,
            hasBreaking: false,
            category: "MARKING_ADDED" as DiffCategory,
          },
          {
            name: "add_law",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    require vessel.amount >= 0.00",
              "    require vessel.amount >= 0.00\n  law upper_bound for vessel\n    require vessel.amount <= 1000.00",
            ),
            hasWidening: false,
            hasBreaking: false,
            category: "LAW_ADDED" as DiffCategory,
          },
          {
            name: "add_guard",
            before: BASE_PACK,
            after: BASE_PACK.replace(
              "    | vessel.amount > 0.00 else bad_amount",
              "    | vessel.amount > 0.00 else bad_amount\n    | vessel.amount <= 500.00 else bad_amount",
            ),
            hasWidening: false,
            hasBreaking: false,
            category: "GUARD_ADDED" as DiffCategory,
          },
          {
            name: "strengthen_affine_to_linear",
            before: BASE_PACK.replace(
              " linear restricted to citadel.secret",
              " affine restricted to citadel.secret",
            ),
            after: BASE_PACK,
            hasWidening: false,
            hasBreaking: false,
            category: "CONSUMPTION_STRENGTHENED" as DiffCategory,
          },
          {
            name: "narrow_role_grants",
            before: BASE_PACK,
            after: BASE_PACK.replace("    | can run seal, mark", "    | can run seal"),
            hasWidening: false,
            hasBreaking: false,
            category: "ROLE_GRANT_NARROWED" as DiffCategory,
          },
          {
            name: "narrow_domain_access_policy",
            before: BASE_PACK,
            after: BASE_PACK.replace("access citadel.desk", "access citadel.narrow_desk"),
            hasWidening: false,
            hasBreaking: false,
            category: "ACCESS_RULE_NARROWED" as DiffCategory,
          },
          {
            name: "add_new_object_and_view",
            before: BASE_PACK,
            after: `${BASE_PACK}\nobject Beacon [core.Process]\n  code as Text up to 16 bytes\n\nview beacons\n  from Beacon\n  |> show code\n  |> limit 10\n`,
            hasWidening: false,
            hasBreaking: false,
            category: "SCHEMA_ADDITIVE" as DiffCategory,
          },
          {
            name: "add_enum_variant",
            before: BASE_PACK,
            after: BASE_PACK.replace("stage as alpha | beta", "stage as alpha | beta | gamma"),
            hasWidening: false,
            hasBreaking: false,
            category: "SCHEMA_ADDITIVE" as DiffCategory,
          },
          {
            name: "version_bump",
            before: BASE_PACK,
            after: BASE_PACK.replace("version 1.0.0", "version 1.1.0"),
            hasWidening: false,
            hasBreaking: false,
            category: "PACK_METADATA_CHANGED" as DiffCategory,
          },
          {
            name: "remove_property_breaking",
            before: BASE_PACK,
            after: BASE_PACK.replace("  flag as Bool\n", ""),
            hasWidening: false,
            hasBreaking: true,
            category: "SCHEMA_BREAKING" as DiffCategory,
          },
          {
            name: "tighten_optional_breaking",
            before: BASE_PACK,
            after: BASE_PACK.replace("note as Text up to 64 bytes?", "note as Text up to 64 bytes"),
            hasWidening: false,
            hasBreaking: true,
            category: "SCHEMA_BREAKING" as DiffCategory,
          },
          {
            name: "remove_enum_variant_breaking",
            before: BASE_PACK,
            after: BASE_PACK.replace("stage as alpha | beta", "stage as alpha"),
            hasWidening: false,
            hasBreaking: true,
            category: "SCHEMA_BREAKING" as DiffCategory,
          },
          {
            name: "change_view_limit_breaking",
            before: BASE_PACK,
            after: BASE_PACK.replace("|> limit 10 max 100", "|> limit 10 max 50"),
            hasWidening: false,
            hasBreaking: true,
            category: "SCHEMA_BREAKING" as DiffCategory,
          },
          {
            name: "change_namespace_breaking",
            before: BASE_PACK,
            after: BASE_PACK.replace("domain citadel version", "domain fortress version").replace(
              "access citadel.desk",
              "access fortress.desk",
            ),
            hasWidening: false,
            hasBreaking: true,
            category: "PACK_METADATA_CHANGED" as DiffCategory,
          },
        ] as const,
        {
          oracle: (tc) =>
            Effect.sync(() => ({
              hasWidening: tc.hasWidening,
              hasBreaking: tc.hasBreaking,
              hasCategory: true,
            })),
          subject: (tc) =>
            Effect.sync(() => {
              const report = diffNorn(tc.before, tc.after)
              const formatted = formatDiffReport(report)
              expect(formatted).toContain(report.beforeHash)
              expect(formatted).toContain(report.afterHash)
              return {
                hasWidening: report.hasWidening,
                hasBreaking: report.hasBreaking,
                hasCategory: report.findings.some((f) => f.category === tc.category),
              }
            }),
        },
      ),
    ))

  test("CLI diff subcommand enforces exit codes, JSON output, flag validation, and bounded file reads", () =>
    Effect.runPromise(
      checkContract(
        "norn-lang diff CLI exits 0 on safe changes, 2 on triggered gates, and 1 on parse/IO/flag/size errors",
        [{ maxBytes: MAX_SOURCE_BYTES }],
        ({ maxBytes }) =>
          Effect.sync(() => {
            const dir = mkdtempSync(join(tmpdir(), "norn-cli-diff-"))
            try {
              const basePath = join(dir, "base.norn")
              const additivePath = join(dir, "additive.norn")
              const wideningPath = join(dir, "widening.norn")
              const breakingPath = join(dir, "breaking.norn")
              const badSyntaxPath = join(dir, "bad.norn")
              const oversizePath = join(dir, "oversize.norn")
              const missingPath = join(dir, "does_not_exist.norn")
              const dashBeforePath = join(dir, "-before.norn")
              const dashAfterPath = join(dir, "-after.norn")
              const dupPath = join(dir, "dup.norn")

              writeFileSync(basePath, BASE_PACK, "utf8")
              writeFileSync(dashBeforePath, BASE_PACK, "utf8")
              writeFileSync(dashAfterPath, BASE_PACK, "utf8")
              writeFileSync(dupPath, `${BASE_PACK}\nobject Vessel [core.Process]\n  x as Bool\n`, "utf8")
              writeFileSync(
                additivePath,
                `${BASE_PACK}\nobject Beacon [core.Process]\n  code as Text up to 16 bytes\n`,
                "utf8",
              )
              writeFileSync(
                wideningPath,
                BASE_PACK.replace("    | can run seal, mark", "    | can run all"),
                "utf8",
              )
              writeFileSync(
                breakingPath,
                BASE_PACK.replace("|> limit 10 max 100", "|> limit 5 max 25"),
                "utf8",
              )
              writeFileSync(badSyntaxPath, "not valid norn syntax\n", "utf8")
              writeFileSync(oversizePath, "x".repeat(maxBytes + 1), "utf8")

              return {
                sameHuman: runCli(["diff", basePath, basePath]),
                additiveGate: runCli([
                  "diff",
                  basePath,
                  additivePath,
                  "--json",
                  "--fail-on-widening",
                  "--fail-on-breaking",
                ]),
                wideningNoGate: runCli(["diff", basePath, wideningPath]),
                wideningGate: runCli(["diff", "--json", "--fail-on-widening", basePath, wideningPath]),
                breakingUnderWideningGate: runCli([
                  "diff",
                  basePath,
                  breakingPath,
                  "--fail-on-widening",
                ]),
                breakingGate: runCli([
                  "diff",
                  basePath,
                  breakingPath,
                  "--json",
                  "--fail-on-breaking",
                ]),
                missingFile: runCli(["diff", missingPath, basePath]),
                oversizeFile: runCli(["diff", oversizePath, basePath]),
                badSyntax: runCli(["diff", badSyntaxPath, basePath]),
                badFlag: runCli(["diff", basePath, basePath, "--unknown"]),
                missingArg: runCli(["diff", basePath]),
                noArgs: runCli(["diff"]),
                dirPath: runCli(["diff", dir, basePath]),
                doubleDash: runCli(["diff", "--json", "--", "-before.norn", "-after.norn"], dir),
                dashWithoutDoubleDash: runCli(["diff", "-before.norn", "-after.norn"], dir),
                diffHelp: runCli(["diff", "--help"]),
                duplicateCli: runCli(["diff", basePath, dupPath]),
              }
            } finally {
              rmSync(dir, { recursive: true, force: true })
            }
          }),
        (_input, out) =>
          Effect.sync(() => {
            expect(out.sameHuman.exitCode).toBe(0)
            expect(out.sameHuman.stdout).toContain("No semantic differences.")

            expect(out.additiveGate.exitCode).toBe(0)
            const addJson = JSON.parse(out.additiveGate.stdout) as SemanticDiffReport
            expect(addJson.version).toBe(1)
            expect(addJson.unchanged).toBe(false)
            expect(addJson.hasWidening).toBe(false)
            expect(addJson.hasBreaking).toBe(false)

            expect(out.wideningNoGate.exitCode).toBe(0)
            expect(out.wideningNoGate.stdout).toContain("WILDCARD_ROLE_ADDED")

            expect(out.wideningGate.exitCode).toBe(2)
            const wideJson = JSON.parse(out.wideningGate.stdout) as SemanticDiffReport
            expect(wideJson.hasWidening).toBe(true)
            expect(wideJson.highestSeverity).toBe("critical")
            expect(wideJson.findings[0]?.category).toBe("WILDCARD_ROLE_ADDED")

            expect(out.breakingUnderWideningGate.exitCode).toBe(0)

            expect(out.breakingGate.exitCode).toBe(2)
            const breakJson = JSON.parse(out.breakingGate.stdout) as SemanticDiffReport
            expect(breakJson.hasBreaking).toBe(true)
            expect(breakJson.hasWidening).toBe(false)

            expect(out.missingFile.exitCode).toBe(1)
            expect(out.oversizeFile.exitCode).toBe(1)
            expect(out.oversizeFile.stderr).toContain("exceeds")
            expect(out.badSyntax.exitCode).toBe(1)
            expect(out.badFlag.exitCode).toBe(1)
            expect(out.missingArg.exitCode).toBe(1)
            expect(out.noArgs.exitCode).toBe(1)
            expect(out.dirPath.exitCode).toBe(1)
            expect(out.dirPath.stderr.toLowerCase()).toContain("regular file")
            expect(out.doubleDash.exitCode).toBe(0)
            const ddJson = JSON.parse(out.doubleDash.stdout) as SemanticDiffReport
            expect(ddJson.unchanged).toBe(true)
            expect(out.dashWithoutDoubleDash.exitCode).toBe(1)
            expect(out.diffHelp.exitCode).toBe(0)
            expect(out.diffHelp.stderr).toContain("usage: norn-lang diff")
            expect(out.duplicateCli.exitCode).toBe(1)
            expect(out.duplicateCli.stderr).toContain("NORN-LANG-DIFF-DUPLICATE")
          }),
      ),
    ), 30_000)
})
