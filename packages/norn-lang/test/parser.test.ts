import { describe, expect, test } from "bun:test"
import { emitTs } from "../src/emit_ts.ts"
import { formatNorn } from "../src/fmt.ts"
import { definitionHashes, semanticArtifactHash } from "../src/hash.ts"
import { lex } from "../src/lexer.ts"
import { parseNorn } from "../src/parser.ts"
import { printIrToNorn } from "../src/print_ir.ts"
import { NornLangError } from "../src/span.ts"

function expectParseErrorCode(source: string, expectedCode: string): void {
  try {
    parseNorn(source, "test.norn")
    throw new Error(`expected parse error ${expectedCode}, but parsed successfully`)
  } catch (err) {
    expect(err).toBeInstanceOf(NornLangError)
    const codes = (err as NornLangError).diagnostics.map((d) => d.code)
    expect(codes).toContain(expectedCode)
  }
}

function expectEmitErrorCode(source: string, expectedCode: string): void {
  try {
    emitTs(parseNorn(source, "test.norn"))
    throw new Error(`expected emit error ${expectedCode}, but emitted successfully`)
  } catch (err) {
    expect(err).toBeInstanceOf(NornLangError)
    const codes = (err as NornLangError).diagnostics.map((d) => d.code)
    expect(codes).toContain(expectedCode)
  }
}

describe("norn-lang lexer, parser, G1-G7 rules, and fail-closed Tier-2 gating", () => {
  test("rejects tabs with exact code and span", () => {
    expectParseErrorCode("domain a version 1.0.0\n\taccess desk\n", "NORN-LANG-TAB")
  })

  test("rejects two-part semver and missing domain access", () => {
    expectParseErrorCode("domain a version 1.0\n  access desk\n", "NORN-LANG-VERSION")
    expectParseErrorCode("domain a version 1.0.0\n  scoped_by org\n", "NORN-LANG-DOMAIN-ACCESS")
  })

  test("enforces G1 (as Date at tz, not in), G4 (is vs ==), and G7 (one refusal rail)", () => {
    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object O
  day as Text up to 16 bytes
action run
  pins o as O
  set
    | o.day = o.day as Date in tz.Cairo
`,
      "NORN-LANG-CAST-TIMEZONE",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object O
  day as Instant
action run
  pins o as O
  set
    | o.day = o.day as Date at tz.Cairo
`,
      "NORN-LANG-TIER2-TIMEZONE-CAST",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
refusals
  | bad as permission
object O
  owner as Text up to 32 bytes
action run
  pins o as O
  requires
    | actor is o.owner else bad
  set
    | o.owner = o.owner
`,
      "NORN-LANG-IS-IDENTITY",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object O
  x as 0 to 10
action run
  pins o as O
  requires
    | o.x > 0
  set
    | o.x = 1
`,
      "NORN-LANG-REFUSAL-CODE-REQUIRED",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object O
  x as 0 to 10
action run
  pins o as O
  refuse
    | bad when o.x == 0
`,
      "NORN-LANG-ONE-REFUSAL-RAIL",
    )
  })

  test("fails closed on every Tier-2 construct including non_blank, intervals_overlap, and state endings", () => {
    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
workflow refund_order
  steps
    | 1 | perform stripe.refund
`,
      "NORN-LANG-TIER2-WORKFLOW",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
law one_writer for a as CacheLine, b as CacheLine
  require b.status is empty
`,
      "NORN-LANG-TIER2-MULTI-INSTANCE-LAW",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object Tank
  water as 0 to 100
  law conserved
    never changes self.water
`,
      "NORN-LANG-TIER2-TWO-STATE-LAW",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object CacheLine
  address as 0 to 100
action write
  pins line as CacheLine
  others = each c in CacheLine
`,
      "NORN-LANG-TIER2-QUANTIFIED-WRITE",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object Order
  x as 0 to 10
view sales for from_day as Date
  from Order
`,
      "NORN-LANG-TIER2-VIEW-PARAMS",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object Order formerly OldOrder
  x as 0 to 10
`,
      "NORN-LANG-TIER2-RENAME",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object O
  name as Text up to 32 bytes, non_blank
`,
      "NORN-LANG-TIER2-NONBLANK",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
refusals
  | overlap as conflict
object Slot
  s as Instant
  e as Instant
action book
  pins existing as Slot
  takes
    | s as Instant
    | e as Instant
  requires
    | not intervals_overlap(existing.s, existing.e, input.s, input.e) else overlap
  set
    | existing.s = existing.s
`,
      "NORN-LANG-TIER2-INTERVALS-OVERLAP",
    )

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object Order
  states starts at open
    | open (completed)
`,
      "NORN-LANG-TIER2-STATE-ENDINGS",
    )
  })

  test("P0 regression: unresolved identifiers and enum shadowing fail closed instead of becoming strings", () => {
    expectEmitErrorCode(
      `domain a version 1.0.0
  access desk
object O
  owner as Text up to 32 bytes
action run
  pins o as O
  set
    | o.owner = ownr_name
`,
      "NORN-LANG-UNKNOWN-IDENT",
    )

    expectEmitErrorCode(
      `domain a version 1.0.0
  access desk
refusals
  | bad as permission
object O
  owner as Text up to 32 bytes
action run
  pins o as O
  requires
    | o.owner != actr else bad
  set
    | o.owner = o.owner
`,
      "NORN-LANG-UNKNOWN-IDENT",
    )

    expectEmitErrorCode(
      `domain a version 1.0.0
  access desk
object O
  tier as gold | silver
action set_tier
  pins o as O
  takes
    | gold as Text up to 16 bytes
  set
    | o.tier = gold
`,
      "NORN-LANG-SHADOW",
    )
  })

  test("P1 regression: declared lifecycle transitions must match action status writes", () => {
    expectEmitErrorCode(
      `domain a version 1.0.0
  access desk
object Order
  states starts at open
    | open -> closed by nobody
`,
      "NORN-LANG-LIFECYCLE-MISMATCH",
    )

    expectEmitErrorCode(
      `domain a version 1.0.0
  access desk
object Order
  x as 0 to 10
  states starts at open
    | open -> closed by noop
action noop
  pins order as Order
  set
    | order.x = 1
`,
      "NORN-LANG-LIFECYCLE-MISMATCH",
    )
  })

  test("P0/P1 regression: semantic hash preserves __proto__ own keys and rejects duplicate artifactIds", () => {
    const clean = JSON.parse('{"artifactId":"a.B.entity","payload":{"x":1}}') as Record<string, unknown>
    const polluted = JSON.parse('{"artifactId":"a.B.entity","__proto__":{"evil":1},"payload":{"x":1}}') as Record<string, unknown>
    expect(semanticArtifactHash(polluted)).not.toBe(semanticArtifactHash(clean))
    expect(() => definitionHashes([clean, clean])).toThrow(/duplicate artifactId/)
  })

  test("P1 regression: fmt preserves precedence, unicode escapes, slash timezones, and refuses to strip comments", () => {
    const src = `domain tz_demo version 1.0.0
  scoped_by org
  access tz_demo.desk
  timezone "Africa/Cairo"

refusals
  | bad as precondition

object Item
  a as Bool
  b as Bool
  tag as Text up to 16 bytes

action check_expr
  pins item as Item
  requires
    | (item.a == item.b) == true else bad
  set
    | item.tag = "\\u0001"
`
    const formatted = formatNorn(src, "expr.norn")
    expect(formatted).toContain('(item.a == item.b) == true')
    expect(formatted).toContain('timezone "Africa/Cairo"')
    expect(formatNorn(formatted, "expr.norn")).toBe(formatted)

    const withIsPresent = `domain p version 1.0.0
  access p.desk

object Box
  a as Bool
  b as Bool

view v
  from Box
  |> only (a or b) is present
  |> show a
`
    const fmtPresent = formatNorn(withIsPresent, "present.norn")
    expect(fmtPresent).toContain("(a or b) is present")
    expect(formatNorn(fmtPresent, "present.norn")).toBe(fmtPresent)

    const withAssocParens = `domain assoc version 1.0.0
  access assoc.desk

object Calc
  a as 0 to 100
  b as 0 to 100
  c as 0 to 100
  x as Bool
  y as Bool
  z as Bool

action run
  pins calc as Calc
  set
    | calc.a = calc.a + (calc.b + calc.c)
    | calc.b = calc.a + (calc.b - calc.c)
    | calc.x = calc.x and (calc.y and calc.z)
`
    const fmtAssoc = formatNorn(withAssocParens, "assoc.norn")
    expect(fmtAssoc).toContain("calc.a + (calc.b + calc.c)")
    expect(fmtAssoc).toContain("calc.a + (calc.b - calc.c)")
    expect(fmtAssoc).toContain("calc.x and (calc.y and calc.z)")
    expect(formatNorn(fmtAssoc, "assoc.norn")).toBe(fmtAssoc)

    expect(() => formatNorn("# user comment\ndomain a version 1.0.0\n  access desk\n", "c.norn")).toThrow(
      NornLangError,
    )
  })

  test("P0/P1 regression: printIrToNorn preserves confidentiality, view eq, decimal scale, and rejects invalid/unsupported IR", () => {
    const basePolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk", timezone: "Africa/Cairo" },
            access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
          },
        },
      },
    }

    const entityWithViewEqAndDecimal = {
      artifactId: "d.Item.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Item",
              properties: {
                a: { type: { kind: "text", maxBytes: 16 } },
                b: { type: { kind: "text", maxBytes: 16 } },
                price: { type: { kind: "decimal", scale: 2, lo: "0", hi: "1000.00" } },
              },
            },
            views: [
              {
                viewId: "d.same",
                from: "d.Item",
                filter: {
                  program: {
                    params: [],
                    body: {
                      lets: [
                        { id: 0, op: { kind: "read", path: { alias: "r", property: "a" } } },
                        { id: 1, op: { kind: "read", path: { alias: "r", property: "b" } } },
                        { id: 2, op: { kind: "bin", fun: "eq", lhs: 0, rhs: 1 } },
                      ],
                      result: 2,
                    },
                  },
                },
                select: [{ name: "a", value: { kind: "field", path: { property: "a" } } }],
              },
            ],
          },
        },
      },
    }

    const confidentialAction = {
      artifactId: "d.touch.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              confidentialOutcome: ["d.secret"],
              contract: { actionId: "d.touch", bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }] },
              writes: [],
            },
          },
        },
      },
    }

    const printed = printIrToNorn([basePolicy, entityWithViewEqAndDecimal, confidentialAction])
    expect(printed).toContain('timezone "Africa/Cairo"')
    expect(printed).toContain("price as 0 to 1000.00")
    expect(printed).toContain("|> only a == b")
    expect(printed).not.toContain("|> only a is b")
    expect(printed).toContain("action touch confidential d.secret")
    expect(formatNorn(printed, "printed.norn")).toBe(printed)

    const badEnumEntity = {
      artifactId: "d.Bad.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Bad",
              properties: { mode: { type: { kind: "enum", values: ["a | b"] } } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, badEnumEntity])).toThrow(/not a valid \.norn identifier/)

    const sodPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        separationOfDuties: [{ id: "sod1" }],
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
          },
        },
      },
    }
    expect(() => printIrToNorn([sodPolicy])).toThrow(/separationOfDuties/)

    const labelsArtifact = { artifactId: "d.ui.labels", kind: "labels", payload: {} }
    expect(() => printIrToNorn([basePolicy, labelsArtifact])).toThrow(/unsupported kind 'labels'/)

    const siblingExtArtifact = {
      artifactId: "d.Item.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": { object: { name: "d.Item", properties: {} } },
          "future/1.0.0": { extra: true },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, siblingExtArtifact])).toThrow(/unsupported extension namespace/)

    const hopViewArtifact = {
      artifactId: "d.Item.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: { name: "d.Item", properties: { a: { type: { kind: "bool" } } } },
            views: [
              {
                viewId: "d.joined",
                from: "d.Item",
                select: [{ name: "price", value: { kind: "field", path: { hops: ["item"], property: "price" } } }],
              },
            ],
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, hopViewArtifact])).toThrow(/hops/)

    const hopActionArtifact = {
      artifactId: "d.hop.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              contract: { actionId: "d.hop", bindings: [{ mode: "pin", name: "t", objectType: "d.Item" }] },
              writes: [
                {
                  binding: "t",
                  property: "flag",
                  rule: {
                    program: {
                      params: [],
                      body: {
                        lets: [{ id: 0, op: { kind: "read", path: { alias: "t", hops: ["item"], property: "flag" } } }],
                        result: 0,
                      },
                    },
                  },
                },
              ],
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, hopActionArtifact])).toThrow(/hops/)

    const overlapRolesPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], grants: { clerk: ["d.a"] }, version: "1.0.0" },
          },
        },
      },
    }
    expect(() => printIrToNorn([overlapRolesPolicy])).toThrow(/combines both wildcard/)

    const emptyGrantPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], grants: { outsider: [] }, version: "1.0.0" },
          },
        },
      },
    }
    expect(() => printIrToNorn([emptyGrantPolicy])).toThrow(/empty grants list/)

    const emptyRevealPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], reveal: { outsider: [] }, version: "1.0.0" },
          },
        },
      },
    }
    expect(() => printIrToNorn([emptyRevealPolicy])).toThrow(/empty reveal list/)

    const emptyDeclassifyPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], declassify: { outsider: [] }, version: "1.0.0" },
          },
        },
      },
    }
    expect(() => printIrToNorn([emptyDeclassifyPolicy])).toThrow(/empty declassify list/)

    const actionNamedAllPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], grants: { viewer: ["d.all"] }, version: "1.0.0" },
          },
        },
      },
    }
    const printedAllGrant = printIrToNorn([actionNamedAllPolicy])
    expect(printedAllGrant).toContain("| can run d.all")
    expect(printedAllGrant).not.toContain("| can run all\n")
    const emittedAllGrant = emitTs(parseNorn(printedAllGrant, "all_grant.norn"))
    expect(emittedAllGrant.code).toContain('grants: { "viewer": ["d.all"] }')
    expect(emittedAllGrant.code).not.toContain('roles: ["clerk", "viewer"]')

    const payloadPrecondAction = {
      artifactId: "d.act.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              contract: { actionId: "d.act", bindings: [] },
              preconditions: [
                {
                  refusal: "d.bad",
                  payload: { n: 1 },
                  rule: { program: { params: [], body: { lets: [{ id: 0, op: { kind: "const", value: { kind: "bool", value: true } } }], result: 0 } } },
                },
              ],
              writes: [],
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, payloadPrecondAction])).toThrow(/unsupported field 'payload'/)

    const namedCommandAction = {
      artifactId: "d.act.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              contract: { actionId: "d.act", bindings: [] },
              commands: [{ name: "pay", connector: "erp", operation: "create", doctype: "Payment", fields: {} }],
              writes: [],
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, namedCommandAction])).toThrow(/unsupported field 'name'/)

    const negLiteralAction = {
      artifactId: "d.act.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              contract: { actionId: "d.act", bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }] },
              writes: [
                {
                  binding: "item",
                  property: "a",
                  rule: {
                    program: {
                      params: [],
                      body: {
                        lets: [
                          { id: 0, op: { kind: "const", value: { kind: "int", value: 5 } } },
                          { id: 1, op: { kind: "un", fun: "neg", arg: 0 } },
                        ],
                        result: 1,
                      },
                    },
                  },
                },
              ],
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, negLiteralAction])).toThrow(/unary neg on numeric literal/)

    const doubleNotAction = {
      artifactId: "d.act.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              contract: { actionId: "d.act", bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }] },
              preconditions: [
                {
                  refusal: "d.bad",
                  rule: {
                    program: {
                      params: [],
                      body: {
                        lets: [
                          { id: 0, op: { kind: "read", path: { alias: "item", property: "a" } } },
                          { id: 1, op: { kind: "un", fun: "not", arg: 0 } },
                          { id: 2, op: { kind: "un", fun: "not", arg: 1 } },
                        ],
                        result: 2,
                      },
                    },
                  },
                },
              ],
              writes: [],
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, doubleNotAction])).toThrow(/double-negated/)

    const bareAllGrantPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], grants: { viewer: ["all"] }, version: "1.0.0" },
          },
        },
      },
    }
    expect(() => printIrToNorn([bareAllGrantPolicy])).toThrow(/unqualified action grant/)

    const unknownDomainFieldPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk", extra: true },
            access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
          },
        },
      },
    }
    expect(() => printIrToNorn([unknownDomainFieldPolicy])).toThrow(/unsupported field 'extra'/)

    const unusedInputAction = {
      artifactId: "d.act.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              contract: { actionId: "d.act", bindings: [] },
              inputSchema: { x: { kind: "int", lo: 0, hi: 5 } },
              writes: [],
            },
          },
        },
      },
    }
    const printedUnusedInput = printIrToNorn([basePolicy, unusedInputAction])
    expect(printedUnusedInput).toContain("| x as 0 to 5")

    const unusedRefusalAction = {
      artifactId: "d.act.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              contract: { actionId: "d.act", bindings: [] },
              refusals: ["d.bad"],
              preconditions: [],
              writes: [],
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, unusedRefusalAction])).toThrow(/declared refusal 'd.bad' is not referenced/)

    const endingsEntity = {
      artifactId: "d.Order.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Order",
              properties: {},
              lifecycle: { states: ["open", "done"], initial: "open", endings: { done: "cancelled" } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, endingsEntity])).toThrow(/unsupported field 'endings'/)

    const customOwnedRowEntity = {
      artifactId: "d.Inv.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Inv",
              properties: {},
              ownedRows: { lines: { childType: "d.Line", maxRows: 3, rowId: "k", order: "seq" } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, customOwnedRowEntity])).toThrow(/custom rowId/)

    const unpaddedDecimalEntity = {
      artifactId: "d.Dec.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Dec",
              properties: { amt: { type: { kind: "decimal", scale: 2, lo: "0", hi: "5" } } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, unpaddedDecimalEntity])).toThrow(/bound spelling/)

    const overPaddedDecimalEntity = {
      artifactId: "d.DecOver.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.DecOver",
              properties: { amt: { type: { kind: "decimal", scale: 2, lo: "0", hi: "5.000" } } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, overPaddedDecimalEntity])).toThrow(/bound spelling/)

    const scaleZeroDecimalEntity = {
      artifactId: "d.DecZero.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.DecZero",
              properties: { amt: { type: { kind: "decimal", scale: 0, lo: "0", hi: "5" } } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, scaleZeroDecimalEntity])).toThrow(/scale-0 decimal/)

    const roundingDecimalEntity = {
      artifactId: "d.DecRound.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.DecRound",
              properties: { amt: { type: { kind: "decimal", scale: 2, lo: "0.00", hi: "5.00", rounding: "half_even" } } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, roundingDecimalEntity])).toThrow(/unsupported field 'rounding'/)

    const customOrderEntity = {
      artifactId: "d.InvOrder.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.InvOrder",
              properties: {},
              ownedRows: { lines: { childType: "d.Line", maxRows: 3, rowId: "row_id", order: "seq" } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, customOrderEntity])).toThrow(/custom order/)

    const badAdditivityEntity = {
      artifactId: "d.BadAdd.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.BadAdd",
              properties: { amt: { type: { kind: "decimal", scale: 0, lo: "0", hi: "5", additivity: { kind: "other" } } } },
            },
          },
        },
      },
    }
    expect(() => printIrToNorn([basePolicy, badAdditivityEntity])).toThrow(/unsupported additivity kind/)

    const unitNamedIn = `domain u version 1.0.0
  access u.desk

object Measure
  len as 0 to 5 unit in
  dur as 0 to 5 ucum.min
  kw_and as 0 to 5 unit and
  kw_or as 0 to 5 unit or
  kw_unit as 0 to 5 unit unit
`
    const fmtUnitIn = formatNorn(unitNamedIn, "unit_in.norn")
    expect(fmtUnitIn).toContain("len as 0 to 5 unit in")
    expect(fmtUnitIn).toContain("dur as 0 to 5 ucum.min")
    expect(fmtUnitIn).toContain("kw_and as 0 to 5 unit and")
    expect(fmtUnitIn).toContain("kw_or as 0 to 5 unit or")
    expect(fmtUnitIn).toContain("kw_unit as 0 to 5 unit unit")
    expect(formatNorn(fmtUnitIn, "unit_in.norn")).toBe(fmtUnitIn)
  })

  test("supports confidential marking list, labels target shapes, safe numeric bounds, and bounded scale/depth", () => {
    const src = `domain ops version 1.0.0
  scoped_by org, environment
  access ops.desk
  timezone UTC

object Trip [core.Process]
  ref as Text up to 32 bytes, unique
  stops as Positive Integer
  travel as 0 to 900 unit ucum.min, additive
  currency as EGP
  fare as Positive Money in currency, protected by ops.private
  law some_stops for trip
    require trip.stops > 0

action book confidential ops.private
  creates trip as Trip
  takes
    | ref as Trip.ref
    | stops as NonNegative Integer
  set
    | trip.ref = input.ref
    | trip.stops = input.stops

view totals
  from Trip
  |> show trips = count(), minutes = sum(travel)
  |> limit 1

goal balance
  constraints some_stops
  objectives
    | driving | totals.minutes | min per 60 min | weight 3 in 0 to 5

labels ui layer base, require [en]
  | objectType Trip | en "Trip"
  | property Trip.stops | en "Stops"
  | enumValue Trip.currency.EGP | en "Egyptian Pound"
  | action book | en "Book trip"
  | law some_stops | en "At least one stop"

permissions desk
  role clerk
    | can run all
    | can reveal ops.private
`
    const formatted = formatNorn(src, "ops.norn")
    expect(formatNorn(formatted, "ops.norn")).toBe(formatted)

    const emitted = emitTs(parseNorn(formatted, "ops.norn"))
    expect(emitted.code).toContain('confidentialOutcome: ["ops.private"],')
    expect(emitted.code).toContain('{ kind: "objectType", objectType: "ops.Trip" }')
    expect(emitted.code).toContain('{ kind: "property", objectType: "ops.Trip", property: "stops" }')
    expect(emitted.code).toContain('{ kind: "enumValue", objectType: "ops.Trip", property: "currency", value: "EGP" }')
    expect(emitted.code).toContain('{ kind: "action", actionId: "ops.book" }')
    expect(emitted.code).toContain('{ kind: "law", lawId: "ops.some_stops" }')

    expectParseErrorCode(
      `domain a version 1.0.0
  access desk
object O
  x as Decimal(999)
`,
      "NORN-LANG-DECIMAL-SCALE",
    )

    const deepNot = `domain a version 1.0.0
  access desk
object O
  f as Bool
action run
  pins o as O
  set
    | o.f = ${"not ".repeat(80)}o.f
`
    expectParseErrorCode(deepNot, "NORN-LANG-LIMIT-DEPTH")

    const longOr = `domain a version 1.0.0
  access desk
object O
  f as Bool
action run
  pins o as O
  set
    | o.f = o.f${" or o.f".repeat(80)}
`
    expectParseErrorCode(longOr, "NORN-LANG-LIMIT-DEPTH")
  })

  test("allows declaration words like page, type, view, write as contextual member/action names", () => {
    const src = `domain desk version 1.0.0
  scoped_by org
  access desk

object Report
  page as 0 to 100
  type as Text up to 16 bytes

action write
  pins report as Report
  set
    | report.page = 1
`
    const ast = parseNorn(src, "contextual.norn")
    expect(ast.declarations.length).toBe(2)
    const once = formatNorn(src, "contextual.norn")
    const twice = formatNorn(once, "contextual.norn")
    expect(twice).toBe(once)
  })

  test("lexer enforces source size limit and indentation depth limit", () => {
    const oversized = "a".repeat(1_048_577)
    expect(() => lex(oversized, "big.norn")).toThrow(NornLangError)

    let deep = "domain a version 1.0.0\n"
    for (let i = 1; i <= 34; i++) {
      deep += `${"  ".repeat(i)}x\n`
    }
    expect(() => lex(deep, "deep.norn")).toThrow(NornLangError)
  })
})
