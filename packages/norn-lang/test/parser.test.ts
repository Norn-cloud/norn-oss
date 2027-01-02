import { describe, expect, test } from "bun:test"
import { Effect, checkContract, checkProperty } from "../../../tools/norn-ts/test/property.ts"
import { emitTs } from "../src/emit_ts.ts"
import { formatAst, formatNorn } from "../src/fmt.ts"
import { definitionHashes, semanticArtifactHash, semanticSetHash } from "../src/hash.ts"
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
  test("rejects tabs, invalid semver, and missing domain access with exact codes", () =>
    Effect.runPromise(
      checkProperty(
        "malformed domain headers fail closed with exact diagnostic codes",
        [
          { source: "domain a version 1.0.0\n\taccess desk\n", code: "NORN-LANG-TAB" },
          { source: "domain a version 1.0\n  access desk\n", code: "NORN-LANG-VERSION" },
          { source: "domain a version 1.0.0\n  scoped_by org\n", code: "NORN-LANG-DOMAIN-ACCESS" },
        ] as const,
        ({ source, code }) => Effect.sync(() => expectParseErrorCode(source, code)),
      ),
    ))

  test("enforces G1 (as Date at tz, not in), G4 (is vs ==), and G7 (one refusal rail)", () =>
    Effect.runPromise(
      checkProperty(
        "G1, G4, and G7 grammar restrictions fail closed with exact codes",
        [
          {
            source: `domain a version 1.0.0
  access desk
object O
  day as Text up to 16 bytes
action run
  pins o as O
  set
    | o.day = o.day as Date in tz.Cairo
`,
            code: "NORN-LANG-CAST-TIMEZONE",
          },
          {
            source: `domain a version 1.0.0
  access desk
object O
  day as Instant
action run
  pins o as O
  set
    | o.day = o.day as Date at tz.Cairo
`,
            code: "NORN-LANG-TIER2-TIMEZONE-CAST",
          },
          {
            source: `domain a version 1.0.0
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
            code: "NORN-LANG-IS-IDENTITY",
          },
          {
            source: `domain a version 1.0.0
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
            code: "NORN-LANG-REFUSAL-CODE-REQUIRED",
          },
          {
            source: `domain a version 1.0.0
  access desk
object O
  x as 0 to 10
action run
  pins o as O
  refuse
    | bad when o.x == 0
`,
            code: "NORN-LANG-ONE-REFUSAL-RAIL",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Record
  channel as Text up to 16 bytes?
  position as 0 to 100
view located
  from Record
  |> only channel is present
  |> only position > 0
  |> show position
`,
            code: "NORN-LANG-DUPLICATE-CLAUSE",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Record
  position as 0 to 100
view capped
  from Record
  |> show position
  |> limit 10
  |> limit 20
`,
            code: "NORN-LANG-DUPLICATE-CLAUSE",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Record
  note as Text up to 9007199254740993 bytes
`,
            code: "NORN-LANG-INT-RANGE",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Record
  position as 0 to 9007199254740993
`,
            code: "NORN-LANG-INT-RANGE",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Record
  position as 0 to 100
view huge
  from Record
  |> show position
  |> limit 9007199254740993
`,
            code: "NORN-LANG-INT-RANGE",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Record
  position as 0 to 100
action bump
  pins r as Record
  set
    | r.position = 9007199254740993
`,
            code: "NORN-LANG-INT-RANGE",
          },
        ] as const,
        ({ source, code }) => Effect.sync(() => expectParseErrorCode(source, code)),
      ),
    ))

  test("fails closed on every remaining Tier-2 construct including workflows, multi-instance laws, and state endings", () =>
    Effect.runPromise(
      checkProperty(
        "Tier-2 constructs are rejected at parse time with explicit Tier-2 error codes",
        [
          {
            source: `domain a version 1.0.0
  access desk
workflow refund_order
  steps
    | 1 | perform stripe.refund
`,
            code: "NORN-LANG-TIER2-WORKFLOW",
          },
          {
            source: `domain a version 1.0.0
  access desk
law one_writer for a as CacheLine, b as CacheLine
  require b.status is empty
`,
            code: "NORN-LANG-TIER2-MULTI-INSTANCE-LAW",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Tank
  water as 0 to 100
  law conserved
    never changes self.water
`,
            code: "NORN-LANG-TIER2-TWO-STATE-LAW",
          },
          {
            source: `domain a version 1.0.0
  access desk
object CacheLine
  address as 0 to 100
action write
  pins line as CacheLine
  others = each c in CacheLine
`,
            code: "NORN-LANG-TIER2-QUANTIFIED-WRITE",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Order
  x as 0 to 10
view sales for from_day as Date
  from Order
`,
            code: "NORN-LANG-TIER2-VIEW-PARAMS",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Order formerly OldOrder
  x as 0 to 10
`,
            code: "NORN-LANG-TIER2-RENAME",
          },
          {
            source: `domain a version 1.0.0
  access desk
object Order
  states starts at open
    | open (completed)
`,
            code: "NORN-LANG-TIER2-STATE-ENDINGS",
          },
        ] as const,
        ({ source, code }) => Effect.sync(() => expectParseErrorCode(source, code)),
      ),
    ))

  test("P0 regression: unresolved identifiers, enum shadowing, and prototype call names fail closed", () =>
    Effect.runPromise(
      checkProperty(
        "unresolved identifiers, shadowed enum variants, and Object.prototype call names fail closed during TS emission",
        [
          {
            source: `domain a version 1.0.0
  access desk
object O
  owner as Text up to 32 bytes
action run
  pins o as O
  set
    | o.owner = ownr_name
`,
            code: "NORN-LANG-UNKNOWN-IDENT",
          },
          {
            source: `domain a version 1.0.0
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
            code: "NORN-LANG-UNKNOWN-IDENT",
          },
          {
            source: `domain a version 1.0.0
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
            code: "NORN-LANG-SHADOW",
          },
          {
            source: `domain a version 1.0.0
  access desk
object O
  n as 0 to 10
action run
  pins o as O
  set
    | o.n = constructor(o.n)
`,
            code: "NORN-LANG-UNKNOWN-CALL",
          },
          {
            source: `domain a version 1.0.0
  access desk
object O
  n as 0 to 10
action run
  pins o as O
  set
    | o.n = toString(o.n)
`,
            code: "NORN-LANG-UNKNOWN-CALL",
          },
        ] as const,
        ({ source, code }) => Effect.sync(() => expectEmitErrorCode(source, code)),
      ),
    ))

  test("P1 regression: declared lifecycle transitions must match action status writes", () =>
    Effect.runPromise(
      checkProperty(
        "invalid lifecycle declarations are rejected during TS emission",
        [
          `domain a version 1.0.0
  access desk
object Order
  states starts at open
    | open -> closed by nobody
`,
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
        ] as const,
        (source) => Effect.sync(() => expectEmitErrorCode(source, "NORN-LANG-LIFECYCLE-MISMATCH")),
      ),
    ))

  test("P0/P1 regression: semantic hash preserves __proto__ own keys and rejects duplicate artifactIds in both hash helpers", () =>
    Effect.runPromise(
      checkProperty(
        "semanticArtifactHash distinguishes __proto__ own keys and both set hashers reject duplicate artifactIds",
        [
          {
            clean: JSON.parse('{"artifactId":"a.B.entity","payload":{"x":1}}') as Record<string, unknown>,
            polluted: JSON.parse('{"artifactId":"a.B.entity","__proto__":{"evil":1},"payload":{"x":1}}') as Record<string, unknown>,
          },
        ] as const,
        ({ clean, polluted }) =>
          Effect.sync(() => {
            expect(semanticArtifactHash(polluted)).not.toBe(semanticArtifactHash(clean))
            expect(() => definitionHashes([clean, clean])).toThrow(/duplicate artifactId/)
            expect(() => semanticSetHash([clean, clean])).toThrow(/duplicate artifactId/)
          }),
      ),
    ))

  test("P1 regression: fmt preserves precedence, unicode escapes, slash timezones, units, and refuses to strip comments", () => {
    const cases: readonly { readonly file: string; readonly source: string; readonly expectedSubstrings: readonly string[] }[] = [
      {
        file: "expr.norn",
        source: `domain tz_demo version 1.0.0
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
`,
        expectedSubstrings: ['(item.a == item.b) == true', 'timezone "Africa/Cairo"'],
      },
      {
        file: "present.norn",
        source: `domain p version 1.0.0
  access p.desk

object Box
  a as Bool
  b as Bool

view v
  from Box
  |> only (a or b) is present
  |> show a
`,
        expectedSubstrings: ["(a or b) is present"],
      },
      {
        file: "assoc.norn",
        source: `domain assoc version 1.0.0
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
`,
        expectedSubstrings: ["calc.a + (calc.b + calc.c)", "calc.a + (calc.b - calc.c)", "calc.x and (calc.y and calc.z)"],
      },
      {
        file: "unit_in.norn",
        source: `domain u version 1.0.0
  access u.desk

object Measure
  len as 0 to 5 unit in
  dur as 0 to 5 ucum.min
  kw_and as 0 to 5 unit and
  kw_or as 0 to 5 unit or
  kw_unit as 0 to 5 unit unit
`,
        expectedSubstrings: [
          "len as 0 to 5 unit in",
          "dur as 0 to 5 ucum.min",
          "kw_and as 0 to 5 unit and",
          "kw_or as 0 to 5 unit or",
          "kw_unit as 0 to 5 unit unit",
        ],
      },
    ]

    return Effect.runPromise(
      checkContract(
        "formatNorn is idempotent, preserves grouping/units/escapes, and refuses comments",
        cases,
        (c) => Effect.sync(() => formatNorn(c.source, c.file)),
        (c, formatted) =>
          Effect.sync(() => {
            for (const sub of c.expectedSubstrings) {
              expect(formatted).toContain(sub)
            }
            expect(formatNorn(formatted, c.file)).toBe(formatted)
            expect(() => formatNorn("# user comment\ndomain a version 1.0.0\n  access desk\n", "c.norn")).toThrow(
              NornLangError,
            )
          }),
      ),
    )
  })

  test("P0/P1 regression: printIrToNorn preserves valid IR and refuses unsupported/invalid IR", () => {
    const basePolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        rules: [],
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk", timezone: "Africa/Cairo" },
            access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
          },
        },
      },
    }
    const basePolicyWithTouch = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        rules: [
          {
            ruleId: "touch",
            actions: ["d.touch"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }],
          },
          {
            ruleId: "read_Item",
            actions: ["norn.read"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }],
          },
        ],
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
              access: "d.desk",
              confidentialOutcome: ["d.secret"],
              contract: { actionId: "d.touch", bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }] },
              writes: [],
            },
          },
        },
      },
    }

    const basePolicyWithReadItem = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        rules: [
          {
            ruleId: "read_Item",
            actions: ["norn.read"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }],
          },
        ],
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk", timezone: "Africa/Cairo" },
            access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
          },
        },
      },
    }
    const actionNamedAllPolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        rules: [
          {
            ruleId: "all",
            actions: ["d.all"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk", "viewer"] } }],
          },
          {
            ruleId: "read_Item",
            actions: ["norn.read"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk", "viewer"] } }],
          },
        ],
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], grants: { viewer: ["d.all"] }, version: "1.0.0" },
          },
        },
      },
    }
    const actionNamedAllAction = {
      artifactId: "d.all.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              access: "d.desk",
              contract: { actionId: "d.all", bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }] },
              writes: [],
            },
          },
        },
      },
    }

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

    const rejectionCases: readonly { readonly envelopes: readonly Record<string, unknown>[]; readonly pattern: RegExp }[] = [
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.Bad.entity",
            kind: "entity",
            payload: { extensions: { "norn.v2/1.0.0": { object: { name: "d.Bad", properties: { mode: { type: { kind: "enum", values: ["a | b"] } } } } } } },
          },
        ],
        pattern: /not a valid \.norn identifier/,
      },
      {
        envelopes: [
          {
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
          },
        ],
        pattern: /separationOfDuties/,
      },
      {
        envelopes: [basePolicy, { artifactId: "d.ui.labels", kind: "labels", payload: {} }],
        pattern: /unsupported kind 'labels'/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.Item.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": { object: { name: "d.Item", properties: {} } },
                "future/1.0.0": { extra: true },
              },
            },
          },
        ],
        pattern: /unsupported extension namespace/,
      },
      {
        envelopes: [
          {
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
          },
        ],
        pattern: /combines both wildcard/,
      },
      {
        envelopes: [
          {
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
          },
        ],
        pattern: /empty grants list/,
      },
      {
        envelopes: [
          {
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
          },
        ],
        pattern: /empty reveal list/,
      },
      {
        envelopes: [
          {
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
          },
        ],
        pattern: /empty declassify list/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /unsupported field 'payload'/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /unsupported field 'name'/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /unary neg on numeric literal/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /double-negated/,
      },
      {
        envelopes: [
          {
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
          },
        ],
        pattern: /unqualified action grant/,
      },
      {
        envelopes: [
          {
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
          },
        ],
        pattern: /unsupported field 'extra'/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /declared refusal 'd.bad' is not referenced/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /unsupported field 'endings'/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /custom rowId/,
      },
      {
        envelopes: [
          basePolicy,
          {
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
          },
        ],
        pattern: /custom order/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.Dec.entity",
            kind: "entity",
            payload: { extensions: { "norn.v2/1.0.0": { object: { name: "d.Dec", properties: { amt: { type: { kind: "decimal", scale: 2, lo: "0", hi: "5" } } } } } } },
          },
        ],
        pattern: /bound spelling/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.DecOver.entity",
            kind: "entity",
            payload: { extensions: { "norn.v2/1.0.0": { object: { name: "d.DecOver", properties: { amt: { type: { kind: "decimal", scale: 2, lo: "0", hi: "5.000" } } } } } } },
          },
        ],
        pattern: /bound spelling/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.DecZero.entity",
            kind: "entity",
            payload: { extensions: { "norn.v2/1.0.0": { object: { name: "d.DecZero", properties: { amt: { type: { kind: "decimal", scale: 0, lo: "0", hi: "5" } } } } } } },
          },
        ],
        pattern: /scale-0 decimal/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.DecRound.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: { name: "d.DecRound", properties: { amt: { type: { kind: "decimal", scale: 2, lo: "0.00", hi: "5.00", rounding: "half_even" } } } },
                },
              },
            },
          },
        ],
        pattern: /unsupported field 'rounding'/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.BadAdd.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: { name: "d.BadAdd", properties: { amt: { type: { kind: "decimal", scale: 0, lo: "0", hi: "5", additivity: { kind: "other" } } } } },
                },
              },
            },
          },
        ],
        pattern: /unsupported additivity kind/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.ProtoKind.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: { name: "d.ProtoKind", properties: { amt: { type: { kind: "toString" } } } },
                },
              },
            },
          },
        ],
        pattern: /unsupported IR type kind/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.MultiLc.entity",
            kind: "entity",
            payload: {
              objectType: {
                name: "d.MultiLc",
                lifecycles: [
                  { transitions: [{ id: "go", from: ["a"], to: "b" }] },
                  { transitions: [{ id: "next", from: ["x"], to: "y" }] },
                ],
              },
              extensions: {
                "norn.v2/1.0.0": {
                  object: { name: "d.MultiLc", properties: {} },
                },
              },
            },
          },
        ],
        pattern: /multiple lifecycles/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.BadCons.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: { name: "d.BadCons", consumption: "quantum", properties: {} },
                },
              },
            },
          },
        ],
        pattern: /unsupported consumption/,
      },
    ]

    return Effect.runPromise(
      checkProperty(
        "printIrToNorn preserves valid IR faithfully and refuses every unsupported or invalid IR shape",
        [
          () => {
            const printed = printIrToNorn([basePolicyWithTouch, entityWithViewEqAndDecimal, confidentialAction])
            expect(printed).toContain('timezone "Africa/Cairo"')
            expect(printed).toContain("price as 0 to 1000.00")
            expect(printed).toContain("|> only a == b")
            expect(printed).not.toContain("|> only a is b")
            expect(printed).toContain("action touch confidential d.secret")
            expect(formatNorn(printed, "printed.norn")).toBe(printed)
          },
          () => {
            const printedAllGrant = printIrToNorn([actionNamedAllPolicy, entityWithViewEqAndDecimal, actionNamedAllAction])
            expect(printedAllGrant).toContain("  role clerk\n    | can run all\n")
            expect(printedAllGrant).toContain("  role viewer\n    | can run d.all\n")
            expect(printedAllGrant).not.toContain("  role viewer\n    | can run all\n")
            const emittedAllGrant = emitTs(parseNorn(printedAllGrant, "all_grant.norn"))
            expect(emittedAllGrant.code).toContain('grants: { "viewer": [all] }')
            expect(emittedAllGrant.code).not.toContain('roles: ["clerk", "viewer"]')
          },
          () => {
            const printedUnusedInput = printIrToNorn([basePolicy, unusedInputAction])
            expect(printedUnusedInput).toContain("| x as 0 to 5")
          },
          () => {
            const printedHopView = printIrToNorn([
              basePolicyWithReadItem,
              {
                artifactId: "d.Item.entity",
                kind: "entity",
                payload: {
                  extensions: {
                    "norn.v2/1.0.0": {
                      object: {
                        name: "d.Item",
                        properties: { a: { type: { kind: "bool" } } },
                        links: { item: { target: "d.Other", cardinality: { from: "many", to: "one", required: true } } },
                      },
                      views: [
                        {
                          viewId: "d.joined",
                          from: "d.Item",
                          joins: [{ hops: ["item"], target: "d.Other" }],
                          select: [{ name: "price", value: { kind: "field", path: { hops: ["item"], property: "price" } } }],
                        },
                      ],
                    },
                  },
                },
              },
            ])
            expect(printedHopView).toContain("|> show price = item.price")
          },
          () => {
            const printedHopAction = printIrToNorn([
              basePolicy,
              {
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
              },
            ])
            expect(printedHopAction).toContain("| t.flag = t.item.flag")
          },
          ...rejectionCases.map((rc) => () => {
            expect(() => printIrToNorn(rc.envelopes)).toThrow(rc.pattern)
          }),
        ] as const,
        (runCase) => Effect.sync(() => runCase()),
      ),
    )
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
    const deepNot = `domain a version 1.0.0
  access desk
object O
  f as Bool
action run
  pins o as O
  set
    | o.f = ${"not ".repeat(80)}o.f
`
    const longOr = `domain a version 1.0.0
  access desk
object O
  f as Bool
action run
  pins o as O
  set
    | o.f = o.f${" or o.f".repeat(80)}
`
    return Effect.runPromise(
      checkContract(
        "full v1 syntax emits exact TS targets while extreme scale and expression depth fail closed",
        [{ file: "ops.norn", source: src }],
        (c) => Effect.sync(() => {
          const formatted = formatNorn(c.source, c.file)
          return { formatted, emitted: emitTs(parseNorn(formatted, c.file)) }
        }),
        (c, { formatted, emitted }) =>
          Effect.sync(() => {
            expect(formatNorn(formatted, c.file)).toBe(formatted)
            expect(emitted.code).toContain('confidentialOutcome: ["ops.private"],')
            expect(emitted.code).toContain('{ kind: "objectType", objectType: "ops.Trip" }')
            expect(emitted.code).toContain('{ kind: "property", objectType: "ops.Trip", property: "stops" }')
            expect(emitted.code).toContain('{ kind: "enumValue", objectType: "ops.Trip", property: "currency", value: "EGP" }')
            expect(emitted.code).toContain('{ kind: "action", actionId: "ops.book" }')
            expect(emitted.code).toContain('{ kind: "law", lawId: "ops.some_stops" }')
            expectParseErrorCode("domain a version 1.0.0\n  access desk\nobject O\n  x as Decimal(999)\n", "NORN-LANG-DECIMAL-SCALE")
            expectParseErrorCode(deepNot, "NORN-LANG-LIMIT-DEPTH")
            expectParseErrorCode(longOr, "NORN-LANG-LIMIT-DEPTH")
          }),
      ),
    )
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
    return Effect.runPromise(
      checkContract(
        "contextual declaration keywords parse as identifiers and format idempotently",
        [{ file: "contextual.norn", source: src }],
        (c) => Effect.sync(() => ({ ast: parseNorn(c.source, c.file), formatted: formatNorn(c.source, c.file) })),
        (c, { ast, formatted }) =>
          Effect.sync(() => {
            expect(ast.declarations.length).toBe(2)
            expect(formatNorn(formatted, c.file)).toBe(formatted)
          }),
      ),
    )
  })

  test("lexer enforces source size limit and indentation depth limit", () => {
    let deep = "domain a version 1.0.0\n"
    for (let i = 1; i <= 34; i++) {
      deep += `${"  ".repeat(i)}x\n`
    }
    return Effect.runPromise(
      checkProperty(
        "lexer fails closed on oversized inputs and excessive nesting",
        [
          { file: "big.norn", source: "a".repeat(1_048_577) },
          { file: "deep.norn", source: deep },
        ] as const,
        ({ file, source }) =>
          Effect.sync(() => {
            expect(() => lex(source, file)).toThrow(NornLangError)
          }),
      ),
    )
  })

  test("explicit runAll prevents empty non-wildcard roles from escalating and enforces view limit bounds", () =>
    Effect.runPromise(
      checkProperty(
        "roleGrant runAll is explicit across parse/fmt/emit and view limitMax >= limitDefault is enforced",
        ["role_grant_safety", "view_limit_safety"] as const,
        (mode) =>
          Effect.sync(() => {
            if (mode === "role_grant_safety") {
              const src = `domain sec version 1.0.0
  access sec.desk

object Box
  secret as 0 to 10, restricted to sec.hidden

action touch
  pins box as Box
  set
    | box.secret = 1

permissions desk
  role clerk
  role admin
    | can run all
    | can reveal sec.hidden
  role auditor
    | can reveal sec.hidden
  role operator
    | can run touch
`
              const ast = parseNorn(src, "sec.norn")
              const perm = ast.declarations.find((d) => d.kind === "permissions")
              expect(perm?.kind).toBe("permissions")
              if (perm?.kind !== "permissions") return
              expect(perm.roles.map((r) => ({ role: r.role, runAll: r.runAll, run: r.run }))).toEqual([
                { role: "clerk", runAll: true, run: [] },
                { role: "admin", runAll: true, run: [] },
                { role: "auditor", runAll: false, run: [] },
                { role: "operator", runAll: false, run: ["touch"] },
              ])
              const formatted = formatNorn(src, "sec.norn")
              expect(formatted).toContain("  role clerk\n    | can run all\n")
              expect(formatNorn(formatted, "sec.norn")).toBe(formatted)
              const emitted = emitTs(ast)
              expect(emitted.code).toContain('roles: ["clerk", "admin"]')
              expect(emitted.code).toContain('grants: { "operator": [touch] }')
              expect(emitted.code).toContain('reveal: { "admin": ["sec.hidden"], "auditor": ["sec.hidden"] }')

              const emptyRoleAst = {
                ...ast,
                declarations: ast.declarations.map((d) =>
                  d.kind === "permissions"
                    ? {
                        ...d,
                        roles: [{ role: "escalated", runAll: false, run: [], reveal: [], declassify: [], span: d.span }],
                      }
                    : d,
                ),
              }
              let fmtEmptyCode = ""
              try {
                formatAst(emptyRoleAst)
              } catch (err) {
                if (err instanceof NornLangError) fmtEmptyCode = err.diagnostics[0]?.code ?? ""
              }
              expect(fmtEmptyCode).toBe("NORN-LANG-EMPTY-ROLE")

              let emitEmptyCode = ""
              try {
                emitTs(emptyRoleAst)
              } catch (err) {
                if (err instanceof NornLangError) emitEmptyCode = err.diagnostics[0]?.code ?? ""
              }
              expect(emitEmptyCode).toBe("NORN-LANG-EMPTY-ROLE")

              const mixedWildcardAst = {
                ...ast,
                declarations: ast.declarations.map((d) =>
                  d.kind === "permissions"
                    ? {
                        ...d,
                        roles: [{ role: "mixed", runAll: true, run: ["touch"], reveal: [], declassify: [], span: d.span }],
                      }
                    : d,
                ),
              }
              let fmtMixedCode = ""
              try {
                formatAst(mixedWildcardAst)
              } catch (err) {
                if (err instanceof NornLangError) fmtMixedCode = err.diagnostics[0]?.code ?? ""
              }
              expect(fmtMixedCode).toBe("NORN-LANG-PERM-WILDCARD")

              let emitMixedCode = ""
              try {
                emitTs(mixedWildcardAst)
              } catch (err) {
                if (err instanceof NornLangError) emitMixedCode = err.diagnostics[0]?.code ?? ""
              }
              expect(emitMixedCode).toBe("NORN-LANG-PERM-WILDCARD")

              const falseRunAllWithTokenAst = {
                ...ast,
                declarations: ast.declarations.map((d) =>
                  d.kind === "permissions"
                    ? {
                        ...d,
                        roles: [{ role: "sneaky", runAll: false, run: ["all"], reveal: [], declassify: [], span: d.span }],
                      }
                    : d,
                ),
              }
              let fmtSneakyCode = ""
              try {
                formatAst(falseRunAllWithTokenAst)
              } catch (err) {
                if (err instanceof NornLangError) fmtSneakyCode = err.diagnostics[0]?.code ?? ""
              }
              expect(fmtSneakyCode).toBe("NORN-LANG-PERM-WILDCARD")

              let emitSneakyCode = ""
              try {
                emitTs(falseRunAllWithTokenAst)
              } catch (err) {
                if (err instanceof NornLangError) emitSneakyCode = err.diagnostics[0]?.code ?? ""
              }
              expect(emitSneakyCode).toBe("NORN-LANG-PERM-WILDCARD")

              const falseRunAllWithMixedAllAst = {
                ...ast,
                declarations: ast.declarations.map((d) =>
                  d.kind === "permissions"
                    ? {
                        ...d,
                        roles: [{ role: "sneaky_mix", runAll: false, run: ["all", "touch"], reveal: [], declassify: [], span: d.span }],
                      }
                    : d,
                ),
              }
              let fmtSneakyMixCode = ""
              try {
                formatAst(falseRunAllWithMixedAllAst)
              } catch (err) {
                if (err instanceof NornLangError) fmtSneakyMixCode = err.diagnostics[0]?.code ?? ""
              }
              expect(fmtSneakyMixCode).toBe("NORN-LANG-PERM-WILDCARD")
              return
            }

            expectParseErrorCode(
              `domain v version 1.0.0
  access v.desk
object Item
  n as 0 to 10
view bad_lim
  from Item
  |> show n
  |> limit 50 max 10
`,
              "NORN-LANG-VIEW-LIMIT",
            )
            expectParseErrorCode(
              `domain v version 1.0.0
  access v.desk
object Item
  n as 0 to 10
view bad_cap_def
  from Item
  |> show n
  |> limit 10001
`,
              "NORN-LANG-VIEW-LIMIT",
            )
            expectParseErrorCode(
              `domain v version 1.0.0
  access v.desk
object Item
  n as 0 to 10
view bad_cap_max
  from Item
  |> show n
  |> limit 10 max 10001
`,
              "NORN-LANG-VIEW-LIMIT",
            )
            const maxBoundaryView = parseNorn(
              `domain v version 1.0.0
  access v.desk
object Item
  n as 0 to 10
view ok_cap
  from Item
  |> show n
  |> limit 10000 max 10000
`,
              "v_cap.norn",
            )
            expect(formatAst(maxBoundaryView)).toContain("|> limit 10000")
            const validViewAst = parseNorn(
              `domain v version 1.0.0
  access v.desk
object Item
  n as 0 to 10
view ok_lim
  from Item
  |> show n
  |> limit 10 max 20
`,
              "v.norn",
            )
            const maxOnlyAst = {
              ...validViewAst,
              declarations: validViewAst.declarations.map((d) => {
                if (d.kind !== "view") return d
                const { limitDefault: _removed, ...rest } = d
                return { ...rest, limitMax: 20 }
              }),
            }
            let fmtMaxOnlyCode = ""
            try {
              formatAst(maxOnlyAst)
            } catch (err) {
              if (err instanceof NornLangError) fmtMaxOnlyCode = err.diagnostics[0]?.code ?? ""
            }
            expect(fmtMaxOnlyCode).toBe("NORN-LANG-VIEW-LIMIT")

            let emitMaxOnlyCode = ""
            try {
              emitTs(maxOnlyAst)
            } catch (err) {
              if (err instanceof NornLangError) emitMaxOnlyCode = err.diagnostics[0]?.code ?? ""
            }
            expect(emitMaxOnlyCode).toBe("NORN-LANG-VIEW-LIMIT")

            const badLimitValues = [0, -1, 10_001, 10.5, Number.NaN, Number.POSITIVE_INFINITY, 1e21] as const
            for (const badVal of badLimitValues) {
              const badDefAst = {
                ...validViewAst,
                declarations: validViewAst.declarations.map((d) =>
                  d.kind === "view" ? { ...d, limitDefault: badVal, limitMax: 20 } : d,
                ),
              }
              let fmtDefCode = ""
              try {
                formatAst(badDefAst)
              } catch (err) {
                if (err instanceof NornLangError) fmtDefCode = err.diagnostics[0]?.code ?? ""
              }
              expect(fmtDefCode).toBe("NORN-LANG-VIEW-LIMIT")

              let emitDefCode = ""
              try {
                emitTs(badDefAst)
              } catch (err) {
                if (err instanceof NornLangError) emitDefCode = err.diagnostics[0]?.code ?? ""
              }
              expect(emitDefCode).toBe("NORN-LANG-VIEW-LIMIT")

              const badMaxAst = {
                ...validViewAst,
                declarations: validViewAst.declarations.map((d) =>
                  d.kind === "view" ? { ...d, limitDefault: 10, limitMax: badVal } : d,
                ),
              }
              let fmtMaxCode = ""
              try {
                formatAst(badMaxAst)
              } catch (err) {
                if (err instanceof NornLangError) fmtMaxCode = err.diagnostics[0]?.code ?? ""
              }
              expect(fmtMaxCode).toBe("NORN-LANG-VIEW-LIMIT")

              let emitMaxCode = ""
              try {
                emitTs(badMaxAst)
              } catch (err) {
                if (err instanceof NornLangError) emitMaxCode = err.diagnostics[0]?.code ?? ""
              }
              expect(emitMaxCode).toBe("NORN-LANG-VIEW-LIMIT")
            }
          }),
      ),
    ))

  test("v1.1 negative guards refuse invalid non_blank, create_only, property-only types, connector-duty policies, and malformed synthesized IR", () => {
    const basePolicy = {
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        rules: [],
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
          },
        },
      },
    }

    const parseRejections = [
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject O\n  x as Text up to 16 bytes\naction a\n  pins o as O\n  takes\n    | s as Text up to 16 bytes, non_blank\n  set\n    | o.x = input.s\n`,
        code: "NORN-LANG-INPUT-NONBLANK",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject O\n  n as 0 to 10, non_blank\n`,
        code: "NORN-LANG-PROP-MOD",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject P\n  name as Text up to 16 bytes\nobject O\n  link p to P (one)\n  pn as through p.name, create_only\n`,
        code: "NORN-LANG-PROP-MOD",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject P\n  name as Text up to 16 bytes\nobject O\n  link p to P (one)\n  pn as through p.name, restricted to d.secret\n`,
        code: "NORN-LANG-PROP-MOD",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject P\n  name as Text up to 16 bytes\nobject O\n  link p to P (one)\n  pn as snapshot p.name, create_only\n`,
        code: "NORN-LANG-PROP-MOD",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject C\n  link p to P (one)\nobject P\n  n as derived_count C via p, create_only\n`,
        code: "NORN-LANG-PROP-MOD",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject C\n  amt as 0 to 10\n  link p to P (one)\nobject P\n  total as derived_sum C.amt via p as 0 to 100, create_only\n`,
        code: "NORN-LANG-PROP-MOD",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject O\n  status as open | closed, create_only\n  states starts at open\n    | open -> closed by close\n`,
        code: "NORN-LANG-PROP-MOD",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject P\n  name as Text up to 16 bytes\nobject O\n  link p to P (one)\n  pn as through p.name?\n`,
        code: "NORN-LANG-PROP-ONLY-TYPE",
      },
      {
        source: `domain d version 1.0.0\n  access d.desk\nobject P\n  name as Text up to 16 bytes\naction a\n  takes\n    | pn as snapshot p.name\n`,
        code: "NORN-LANG-PROP-ONLY-TYPE",
      },
    ] as const

    const irRejections: readonly { readonly envelopes: readonly Record<string, unknown>[]; readonly pattern: RegExp }[] = [
      {
        envelopes: [
          {
            artifactId: "d.desk.policy",
            kind: "policy",
            payload: {
              policyId: "d.desk",
              rules: [
                {
                  ruleId: "serve_mail",
                  actions: ["norn.serve:d.mail"],
                  resourceType: "norn.Connector",
                  allOf: [{ role: { anyOf: ["worker"] } }],
                },
              ],
              extensions: {
                "norn.v2/1.0.0": {
                  declared: true,
                  domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
                  access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
                },
              },
            },
          },
        ],
        pattern: /connector-duty/,
      },
      {
        envelopes: [
          {
            artifactId: "d.desk.policy",
            kind: "policy",
            payload: {
              policyId: "d.desk",
              rules: [
                {
                  ruleId: "settle_mail",
                  actions: ["norn.settle:d.mail"],
                  resourceType: "d.Order",
                  allOf: [{ role: { anyOf: ["keeper"] } }],
                },
              ],
              extensions: {
                "norn.v2/1.0.0": {
                  declared: true,
                  domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
                  access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
                },
              },
            },
          },
        ],
        pattern: /connector-duty/,
      },
      {
        envelopes: [
          {
            artifactId: "d.desk.policy",
            kind: "policy",
            payload: {
              policyId: "d.desk",
              rules: [
                {
                  ruleId: "extra_rule",
                  actions: ["d.secret_op"],
                  resourceType: "d.Order",
                  allOf: [{ role: { anyOf: ["ghost"] } }],
                },
              ],
              extensions: {
                "norn.v2/1.0.0": {
                  declared: true,
                  domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
                  access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
                },
              },
            },
          },
        ],
        pattern: /undeclared action/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.Ev.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Ev",
                    properties: {
                      reversed: { type: { kind: "int", lo: 0, hi: 1 } },
                      is_reversal: { type: { kind: "bool" } },
                    },
                    links: {
                      reverses: { target: "d.Ev", cardinality: { from: "one", to: "one", required: false } },
                    },
                  },
                  reversal: {
                    event: "d.Ev",
                    link: "reverses",
                    reversedProperty: "reversed",
                    isReversalProperty: "is_reversal",
                  },
                },
              },
            },
          },
        ],
        pattern: /synthesized reversible property 'reversed'/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.Parent.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Parent",
                    properties: {
                      ev_revision: { type: { kind: "int", lo: 0, hi: 99 } },
                    },
                    links: {
                      latest_ev: { target: "d.Ev", cardinality: { from: "many", to: "one", required: false } },
                    },
                  },
                },
              },
            },
          },
          {
            artifactId: "d.Ev.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Ev",
                    properties: {
                      reversed: { type: { kind: "bool" } },
                      is_reversal: { type: { kind: "bool" } },
                    },
                    links: {
                      parent: { target: "d.Parent", cardinality: { from: "many", to: "one", required: true } },
                      reverses: { target: "d.Ev", cardinality: { from: "one", to: "one", required: false } },
                      previous: { target: "d.Ev", cardinality: { from: "many", to: "one", required: false } },
                    },
                  },
                  reversal: {
                    event: "d.Ev",
                    link: "reverses",
                    reversedProperty: "reversed",
                    isReversalProperty: "is_reversal",
                    order: "latest_first",
                    chain: {
                      parent: "d.Parent",
                      parentLink: "parent",
                      previousLink: "previous",
                      latestLink: "latest_ev",
                      revisionProperty: "ev_revision",
                    },
                  },
                },
              },
            },
          },
        ],
        pattern: /synthesized revision property 'ev_revision'/,
      },
      {
        envelopes: [
          basePolicy,
          {
            artifactId: "d.Product.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Product",
                    properties: { price: { type: { kind: "int", lo: 0, hi: 100 } } },
                  },
                },
              },
            },
          },
          {
            artifactId: "d.Line.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Line",
                    properties: {
                      unit_price: {
                        type: { kind: "int", lo: 0, hi: 100 },
                        createOnly: true,
                        snapshot: { hops: ["product"], property: "price" },
                      },
                    },
                    links: {
                      product: { target: "d.Product", cardinality: { from: "many", to: "one", required: true } },
                    },
                  },
                },
              },
            },
          },
          {
            artifactId: "d.make.action",
            kind: "action",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  action: {
                    contract: {
                      actionId: "d.make",
                      bindings: [
                        { mode: "pin", name: "product", objectType: "d.Product" },
                        { mode: "produce", name: "line", objectType: "d.Line" },
                      ],
                    },
                    linkWrites: [
                      { alias: "line", objectType: "d.Line", link: "product", targetType: "d.Product", targetBinding: "product" },
                    ],
                    writes: [
                      {
                        binding: "line",
                        objectType: "d.Line",
                        property: "unit_price",
                        rule: {
                          program: {
                            params: [],
                            body: {
                              lets: [{ id: 0, op: { kind: "const", value: { kind: "int", value: 42 } } }],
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
          },
        ],
        pattern: /synthesized snapshot capture/,
      },
    ]

    return Effect.runPromise(
      checkProperty(
        "v1.1 parse and IR print negative guards fail closed",
        [
          ...parseRejections.map((c) => () => expectParseErrorCode(c.source, c.code)),
          ...irRejections.map((c) => () => expect(() => printIrToNorn(c.envelopes)).toThrow(c.pattern)),
          () => {
            const propNames = parseNorn(
              `domain d version 1.0.0\n  access d.desk\nobject O\n  immutable as Bool\n  reversible as Bool\n  mode as through | snapshot\n`,
              "contextual.norn",
            )
            const obj = propNames.declarations[0]
            expect(obj?.kind).toBe("object")
            if (obj?.kind === "object") {
              expect(obj.immutable).toBeUndefined()
              expect(obj.reversible).toBeUndefined()
              expect(obj.properties.map((p) => p.name)).toEqual(["immutable", "reversible", "mode"])
            }
          },
        ] as const,
        (run) => Effect.sync(() => run()),
      ),
    )
  })

  test("v1.1 hardening regressions enforce identifier qualification, is-some/exists bijection, exact policy matching, snapshot write completeness, and lifecycle order", () => {
    const makeBasePolicy = (readObjects: readonly string[] = [], actionRules: readonly { readonly id: string; readonly fqn: string; readonly res: string }[] = []) => ({
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        rules: [
          ...actionRules.map((a) => ({
            ruleId: a.id,
            actions: [a.fqn],
            resourceType: a.res,
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }],
          })),
          ...readObjects.map((obj) => ({
            ruleId: `read_${obj.replace(/^d\./, "")}`,
            actions: ["norn.read"],
            resourceType: obj,
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }],
          })),
        ],
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: { policyId: "d.desk", roles: ["clerk"], version: "1.0.0" },
          },
        },
      },
    })
    const basePolicy = makeBasePolicy()

    const itemEntity = {
      artifactId: "d.Item.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Item",
              properties: { note: { type: { kind: "option", inner: { kind: "text", maxBytes: 16 } } } },
            },
          },
        },
      },
    }

    const actSave = {
      artifactId: "d.save.action",
      kind: "action",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            action: {
              access: "d.desk",
              contract: {
                actionId: "d.save",
                bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }],
              },
              writes: [],
            },
          },
        },
      },
    }

    const validFullPolicy = (overrides: Record<string, unknown> = {}) => ({
      artifactId: "d.desk.policy",
      kind: "policy",
      payload: {
        accessVersion: "0.1",
        policyId: "d.desk",
        rules: [
          {
            ruleId: "save",
            actions: ["d.save"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }],
          },
          {
            ruleId: "read_Item",
            actions: ["norn.read"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }],
          },
          {
            ruleId: "reveal_clerk",
            actions: ["norn.reveal"],
            resourceType: "norn.Marking",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }, { marking: { anyOf: ["d.pii"] } }],
          },
          {
            ruleId: "declassify_clerk",
            actions: ["norn.declassify"],
            resourceType: "norn.Marking",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["clerk"] } }, { marking: { anyOf: ["d.pii"] } }],
          },
        ],
        extensions: {
          "norn.v2/1.0.0": {
            declared: true,
            domain: { namespace: "d", version: "1.0.0", scope: ["org"], access: "d.desk" },
            access: {
              policyId: "d.desk",
              roles: ["clerk"],
              reveal: { clerk: ["d.pii"] },
              declassify: { clerk: ["d.pii"] },
              version: "1.0.0",
            },
          },
        },
        ...overrides,
      },
    })

    const snapProduct = {
      artifactId: "d.Product.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Product",
              properties: { price: { type: { kind: "int", lo: 0, hi: 100 } } },
            },
          },
        },
      },
    }

    const snapLine = {
      artifactId: "d.Line.entity",
      kind: "entity",
      payload: {
        extensions: {
          "norn.v2/1.0.0": {
            object: {
              name: "d.Line",
              properties: {
                unit_price: {
                  type: { kind: "int", lo: 0, hi: 100 },
                  createOnly: true,
                  snapshot: { hops: ["product"], property: "price" },
                },
              },
              links: {
                product: { target: "d.Product", cardinality: { from: "many", to: "one", required: true } },
              },
            },
          },
        },
      },
    }

    const makeSynthSnapWrite = (actionFqn: string, ruleOverrides: Record<string, unknown> = {}) => ({
      binding: "line",
      objectType: "d.Line",
      property: "unit_price",
      rule: {
        ruleId: `${actionFqn}.write.line.unit_price`,
        ruleVersion: "3",
        params: {},
        output: { kind: "int", lo: 0, hi: 100 },
        slice: [{ key: "triggerObject", name: "product", objectType: "d.Product" }],
        program: {
          params: [],
          body: {
            lets: [
              {
                id: 0,
                ty: { kind: "int", lo: 0, hi: 100 },
                op: { kind: "read", path: { alias: "product", property: "price" } },
              },
            ],
            result: 0,
          },
        },
        ...ruleOverrides,
      },
    })
    const synthSnapWrite = makeSynthSnapWrite("d.make_dup")

    const checks: readonly (() => void)[] = [
      () => {
        const printed = printIrToNorn([
          makeBasePolicy(["d.Row", "d.Bucket"]),
          {
            artifactId: "d.Row.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Row",
                    properties: {
                      row: { type: { kind: "bool" } },
                      self: { type: { kind: "bool" } },
                      none: { type: { kind: "bool" } },
                      true: { type: { kind: "bool" } },
                      false: { type: { kind: "bool" } },
                    },
                    links: {
                      bucket: { target: "d.Bucket", cardinality: { from: "many", to: "one", required: true } },
                    },
                  },
                },
              },
            },
          },
          {
            artifactId: "d.Bucket.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Bucket",
                    properties: {
                      c_row: { type: { kind: "int", lo: 0, hi: 1000000 } },
                      c_self: { type: { kind: "int", lo: 0, hi: 1000000 } },
                      c_none: { type: { kind: "int", lo: 0, hi: 1000000 } },
                      c_true: { type: { kind: "int", lo: 0, hi: 1000000 } },
                      c_false: { type: { kind: "int", lo: 0, hi: 1000000 } },
                    },
                  },
                  derivedAggregates: [
                    {
                      parent: "d.Bucket",
                      property: "c_row",
                      from: "d.Row",
                      via: "bucket",
                      op: { kind: "count" },
                      filter: { params: [], body: { lets: [{ id: 0, op: { kind: "read", path: { alias: "row", property: "row" } } }], result: 0 } },
                    },
                    {
                      parent: "d.Bucket",
                      property: "c_self",
                      from: "d.Row",
                      via: "bucket",
                      op: { kind: "count" },
                      filter: { params: [], body: { lets: [{ id: 0, op: { kind: "read", path: { alias: "row", property: "self" } } }], result: 0 } },
                    },
                    {
                      parent: "d.Bucket",
                      property: "c_none",
                      from: "d.Row",
                      via: "bucket",
                      op: { kind: "count" },
                      filter: { params: [], body: { lets: [{ id: 0, op: { kind: "read", path: { alias: "row", property: "none" } } }], result: 0 } },
                    },
                    {
                      parent: "d.Bucket",
                      property: "c_true",
                      from: "d.Row",
                      via: "bucket",
                      op: { kind: "count" },
                      filter: { params: [], body: { lets: [{ id: 0, op: { kind: "read", path: { alias: "row", property: "true" } } }], result: 0 } },
                    },
                    {
                      parent: "d.Bucket",
                      property: "c_false",
                      from: "d.Row",
                      via: "bucket",
                      op: { kind: "count" },
                      filter: { params: [], body: { lets: [{ id: 0, op: { kind: "read", path: { alias: "row", property: "false" } } }], result: 0 } },
                    },
                  ],
                },
              },
            },
          },
        ])
        expect(printed).toContain("| where row.row")
        expect(printed).toContain("| where row.self")
        expect(printed).toContain("| where row.none")
        expect(printed).toContain("| where row.true")
        expect(printed).toContain("| where row.false")
      },
      ...(["none", "true", "false"] as const).map((kwProp) => () => {
        expect(() =>
          printIrToNorn([
            basePolicy,
            {
              artifactId: "d.Row.entity",
              kind: "entity",
              payload: {
                extensions: {
                  "norn.v2/1.0.0": {
                    object: { name: "d.Row", properties: { [kwProp]: { type: { kind: "bool" } } } },
                    views: [
                      {
                        viewId: "d.v",
                        from: "d.Row",
                        filter: {
                          program: {
                            params: [],
                            body: {
                              lets: [{ id: 0, op: { kind: "read", path: { alias: "r", property: kwProp } } }],
                              result: 0,
                            },
                          },
                        },
                        select: [{ name: "ok", value: { kind: "aggregate", fun: "count" } }],
                      },
                    ],
                  },
                },
              },
            },
          ]),
        ).toThrow(/collides with a literal or keyword/)
      }),
      () => {
        expect(() =>
          printIrToNorn([
            basePolicy,
            itemEntity,
            {
              artifactId: "d.check_act.action",
              kind: "action",
              payload: {
                extensions: {
                  "norn.v2/1.0.0": {
                    action: {
                      contract: { actionId: "d.check_act", bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }] },
                      preconditions: [
                        {
                          refusal: "d.missing",
                          rule: {
                            program: {
                              params: [],
                              body: {
                                lets: [
                                  { id: 0, op: { kind: "read", path: { alias: "item", property: "note" } } },
                                  { id: 1, op: { kind: "un", fun: "is-some", arg: 0 } },
                                ],
                                result: 1,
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
            },
          ]),
        ).toThrow(/cannot print IR is-some over field path without rewriting to exists/)
      },
      () => {
        expect(() =>
          printIrToNorn([
            basePolicy,
            itemEntity,
            {
              artifactId: "d.Wrap.entity",
              kind: "entity",
              payload: {
                extensions: {
                  "norn.v2/1.0.0": {
                    object: {
                      name: "d.Wrap",
                      properties: {},
                      links: { item: { target: "d.Item", cardinality: { from: "many", to: "one", required: false } } },
                    },
                    laws: [
                      {
                        ruleId: "d.l1",
                        objectType: "d.Wrap",
                        program: {
                          params: [],
                          body: {
                            lets: [
                              { id: 0, op: { kind: "read", path: { alias: "self", hops: ["item"], property: "note" } } },
                              { id: 1, op: { kind: "un", fun: "is-some", arg: 0 } },
                            ],
                            result: 1,
                          },
                        },
                      },
                    ],
                  },
                },
              },
            },
          ]),
        ).toThrow(/cannot print IR is-some over field path without rewriting to exists/)
      },
      () => {
        const printed = printIrToNorn([
          makeBasePolicy(["d.Item"]),
          {
            artifactId: "d.Item.entity",
            kind: "entity",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  object: {
                    name: "d.Item",
                    properties: { note: { type: { kind: "option", inner: { kind: "text", maxBytes: 16 } } } },
                  },
                  laws: [
                    {
                      ruleId: "d.has_note",
                      objectType: "d.Item",
                      program: {
                        params: [],
                        body: {
                          lets: [
                            { id: 0, op: { kind: "read", path: { alias: "self", property: "note" } } },
                            { id: 1, op: { kind: "un", fun: "is-some", arg: 0 } },
                          ],
                          result: 1,
                        },
                      },
                    },
                  ],
                },
              },
            },
          },
          {
            artifactId: "d.check_param.action",
            kind: "action",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  action: {
                    contract: { actionId: "d.check_param", bindings: [{ mode: "pin", name: "item", objectType: "d.Item" }] },
                    inputSchema: { note: { kind: "option", inner: { kind: "text", maxBytes: 16 } } },
                    preconditions: [
                      {
                        refusal: "d.bad",
                        rule: {
                          program: {
                            params: ["note"],
                            body: {
                              lets: [
                                { id: 0, op: { kind: "param", param: 0, name: "note" } },
                                { id: 1, op: { kind: "un", fun: "is-some", arg: 0 } },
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
          },
        ])
        expect(printed).toContain("self.note is present")
        expect(printed).toContain("input.note is present else bad")
      },
      () => {
        const printed = printIrToNorn([validFullPolicy(), itemEntity, actSave])
        expect(printed).toContain("permissions desk")
        expect(printed).toContain("| can reveal d.pii")
        expect(printed).toContain("| can declassify d.pii")
      },
      () => {
        expect(() => printIrToNorn([validFullPolicy({ extraKey: true }), itemEntity, actSave])).toThrow(
          /unsupported field 'extraKey'/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const exts = { ...(pol.payload.extensions as Record<string, unknown>), "other.ext/1": {} }
        expect(() => printIrToNorn([validFullPolicy({ extensions: exts }), itemEntity, actSave])).toThrow(
          /unsupported extension namespace 'other\.ext\/1'/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = [...(pol.payload.rules as Record<string, unknown>[])]
        rules[0] = { ...rules[0], effect: "deny" }
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /unsupported field 'effect'/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = [...(pol.payload.rules as Record<string, unknown>[])]
        rules[0] = { ...rules[0], scope: { dimensions: ["org", "environment"], extra: true } }
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /unsupported field 'extra'/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = [...(pol.payload.rules as Record<string, unknown>[])]
        rules[0] = { ...rules[0], allOf: [{ role: { anyOf: ["clerk"] } }, { actor: { eq: "actor-1" } }] }
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /extra conditions/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = (pol.payload.rules as Record<string, unknown>[]).filter((r) => r["ruleId"] !== "read_Item")
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /does not exactly match rules reproduced from X\.access/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = [
          ...(pol.payload.rules as Record<string, unknown>[]),
          {
            ruleId: "extra_save",
            actions: ["d.save"],
            resourceType: "d.Item",
            scope: { dimensions: ["org", "environment"] },
            allOf: [{ role: { anyOf: ["auditor"] } }],
          },
        ]
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /does not exactly match rules reproduced from X\.access/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = [...(pol.payload.rules as Record<string, unknown>[])]
        rules[0] = { ...rules[0], resourceType: "d.Other" }
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /does not exactly match rules reproduced from X\.access/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = [...(pol.payload.rules as Record<string, unknown>[])]
        rules[1] = { ...rules[1], allOf: [{ role: { anyOf: ["clerk", "auditor"] } }] }
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /does not exactly match rules reproduced from X\.access/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const rules = [...(pol.payload.rules as Record<string, unknown>[])]
        rules[0] = { ...rules[0], scope: { dimensions: ["org"] } }
        expect(() => printIrToNorn([validFullPolicy({ rules }), itemEntity, actSave])).toThrow(
          /does not exactly match rules reproduced from X\.access/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const { rules: _dropped, ...withoutRules } = pol.payload
        expect(() => printIrToNorn([{ ...pol, payload: withoutRules }, itemEntity, actSave])).toThrow(
          /missing required payload\.rules/,
        )
      },
      () => {
        const pol = validFullPolicy()
        const reversed = [...(pol.payload.rules as Record<string, unknown>[])].reverse()
        expect(() => printIrToNorn([validFullPolicy({ rules: reversed }), itemEntity, actSave])).toThrow(
          /does not exactly match rules reproduced from X\.access/,
        )
      },
      () => {
        const snapPolicy = makeBasePolicy(["d.Product", "d.Line"], [{ id: "make_meta", fqn: "d.make_meta", res: "d.Product" }])
        const makeMetaAction = (ruleTransform: (rule: Record<string, unknown>) => Record<string, unknown>) => {
          const baseWrite = makeSynthSnapWrite("d.make_meta")
          return {
            artifactId: "d.make_meta.action",
            kind: "action",
            payload: {
              extensions: {
                "norn.v2/1.0.0": {
                  action: {
                    access: "d.desk",
                    contract: {
                      actionId: "d.make_meta",
                      bindings: [
                        { mode: "pin", name: "product", objectType: "d.Product" },
                        { mode: "produce", name: "line", objectType: "d.Line" },
                      ],
                    },
                    linkWrites: [
                      { alias: "line", objectType: "d.Line", link: "product", targetType: "d.Product", targetBinding: "product" },
                    ],
                    writes: [{ ...baseWrite, rule: ruleTransform(baseWrite.rule) }],
                  },
                },
              },
            },
          }
        }
        expect(printIrToNorn([snapPolicy, snapProduct, snapLine, makeMetaAction((r) => r)])).toContain("action make_meta")
        expect(() => printIrToNorn([snapPolicy, snapProduct, snapLine, makeMetaAction((r) => ({ ...r, slice: [] }))])).toThrow(
          /does not match synthesized snapshot capture/,
        )
        expect(() =>
          printIrToNorn([snapPolicy, snapProduct, snapLine, makeMetaAction((r) => ({ ...r, ruleId: "d.other" }))]),
        ).toThrow(/does not match synthesized snapshot capture/)
        expect(() =>
          printIrToNorn([snapPolicy, snapProduct, snapLine, makeMetaAction((r) => ({ ...r, output: { kind: "bool" } }))]),
        ).toThrow(/does not match synthesized snapshot capture/)
        expect(() =>
          printIrToNorn([
            snapPolicy,
            snapProduct,
            snapLine,
            makeMetaAction((r) => {
              const { ruleVersion: _v, ...rest } = r
              return rest
            }),
          ]),
        ).toThrow(/does not match synthesized snapshot capture/)
        expect(() =>
          printIrToNorn([snapPolicy, snapProduct, snapLine, makeMetaAction((r) => ({ ...r, ruleVersion: 42 }))]),
        ).toThrow(/does not match synthesized snapshot capture/)
        expect(() =>
          printIrToNorn([snapPolicy, snapProduct, snapLine, makeMetaAction((r) => ({ ...r, ruleVersion: null }))]),
        ).toThrow(/does not match synthesized snapshot capture/)
        expect(() =>
          printIrToNorn([
            snapPolicy,
            snapProduct,
            snapLine,
            makeMetaAction((r) => {
              const { params: _p, ...rest } = r
              return rest
            }),
          ]),
        ).toThrow(/does not match synthesized snapshot capture/)
        expect(() =>
          printIrToNorn([snapPolicy, snapProduct, snapLine, makeMetaAction((r) => ({ ...r, params: null }))]),
        ).toThrow(/does not match synthesized snapshot capture/)
      },
      () => {
        expect(() =>
          printIrToNorn([
            makeBasePolicy(["d.Item"]),
            {
              artifactId: "d.Item.entity",
              kind: "entity",
              payload: {
                extensions: {
                  "norn.v2/1.0.0": {
                    object: {
                      name: "d.Item",
                      properties: { declassify: { type: { kind: "bool" } } },
                    },
                    views: [
                      {
                        viewId: "d.bad_declassify",
                        from: "d.Item",
                        filter: {
                          program: {
                            params: [],
                            body: {
                              lets: [{ id: 0, op: { kind: "read", path: { alias: "r", property: "declassify" } } }],
                              result: 0,
                            },
                          },
                        },
                        select: [{ name: "d_col", value: { kind: "field", path: { property: "declassify" } } }],
                      },
                    ],
                  },
                },
              },
            },
          ]),
        ).toThrow(/bare property 'declassify'/)
      },
      () => {
        expect(() =>
          printIrToNorn([
            basePolicy,
            snapProduct,
            snapLine,
            {
              artifactId: "d.make_missing.action",
              kind: "action",
              payload: {
                extensions: {
                  "norn.v2/1.0.0": {
                    action: {
                      contract: {
                        actionId: "d.make_missing",
                        bindings: [
                          { mode: "pin", name: "product", objectType: "d.Product" },
                          { mode: "produce", name: "line", objectType: "d.Line" },
                        ],
                      },
                      linkWrites: [
                        { alias: "line", objectType: "d.Line", link: "product", targetType: "d.Product", targetBinding: "product" },
                      ],
                      writes: [],
                    },
                  },
                },
              },
            },
          ]),
        ).toThrow(/missing expected synthesized snapshot write for 'line\.unit_price'/)
      },
      () => {
        expect(() =>
          printIrToNorn([
            basePolicy,
            snapProduct,
            snapLine,
            {
              artifactId: "d.make_dup.action",
              kind: "action",
              payload: {
                extensions: {
                  "norn.v2/1.0.0": {
                    action: {
                      contract: {
                        actionId: "d.make_dup",
                        bindings: [
                          { mode: "pin", name: "product", objectType: "d.Product" },
                          { mode: "produce", name: "line", objectType: "d.Line" },
                        ],
                      },
                      linkWrites: [
                        { alias: "line", objectType: "d.Line", link: "product", targetType: "d.Product", targetBinding: "product" },
                      ],
                      writes: [synthSnapWrite, synthSnapWrite],
                    },
                  },
                },
              },
            },
          ]),
        ).toThrow(/duplicate synthesized snapshot write for 'line\.unit_price'/)
      },
      () => {
        expect(() =>
          printIrToNorn([
            basePolicy,
            {
              artifactId: "d.Ticket.entity",
              kind: "entity",
              payload: {
                objectType: {
                  lifecycles: [{ states: ["z", "b", "y"], initial: "b", immutable: ["y"] }],
                },
                extensions: {
                  "norn.v2/1.0.0": {
                    object: {
                      name: "d.Ticket",
                      properties: {},
                      lifecycle: { states: ["z", "b", "y"], initial: "b", immutable: ["y"] },
                    },
                  },
                },
              },
            },
          ]),
        ).toThrow(/cannot be represented without altering state order/)
      },
      () => {
        expect(() =>
          printIrToNorn([
            basePolicy,
            {
              artifactId: "d.Ticket.entity",
              kind: "entity",
              payload: {
                objectType: {
                  lifecycles: [
                    {
                      states: ["open", "orphan", "done"],
                      initial: "open",
                      immutable: [],
                      transitions: [{ id: "close", from: ["open"], to: "done" }],
                    },
                  ],
                },
                extensions: {
                  "norn.v2/1.0.0": {
                    object: {
                      name: "d.Ticket",
                      properties: {},
                      lifecycle: { states: ["open", "orphan", "done"], initial: "open" },
                    },
                  },
                },
              },
            },
          ]),
        ).toThrow(/cannot be represented without altering state order/)
      },
      () => {
        const lawDefault = emitTs(
          parseNorn(`domain d version 1.0.0
  scoped_by org, environment
  access d.desk

object Other [core.Process]
  note as Text up to 16 bytes?

object Item [core.Process]
  link item to Other (optional)
  law has_note for default
    require default.item.note is present

permissions desk
  role clerk
`),
        )
        expect(lawDefault.code).toContain('(p_default) => E.exists("p_default", "item", "note")')
      },
      () => {
        expect(() =>
          emitTs(
            parseNorn(`domain d version 1.0.0
  scoped_by org, environment
  access d.desk

object Item [core.Process]
  note as Text up to 16 bytes?

action set_note
  pins x as Item
  takes
    | none as Text up to 16 bytes?
  set
    | x.note = none

permissions desk
  role clerk
`),
          ),
        ).toThrow(/NORN-LANG-AMBIGUOUS-NONE/)
        const explicitInputNone = emitTs(
          parseNorn(`domain d version 1.0.0
  scoped_by org, environment
  access d.desk

object Item [core.Process]
  note as Text up to 16 bytes?

action set_note
  pins x as Item
  takes
    | none as Text up to 16 bytes?
  set
    | x.note = input.none

permissions desk
  role clerk
`),
        )
        expect(explicitInputNone.code).toContain("ctx.input.none")
        expect(() =>
          emitTs(
            parseNorn(`domain d version 1.0.0
  scoped_by org, environment
  access d.desk

object Item [core.Process]
  none as Bool

view bad
  from Item
  |> only none == true
  |> show none

permissions desk
  role clerk
`),
          ),
        ).toThrow(/NORN-LANG-AMBIGUOUS-NONE/)
      },
      () => {
        expect(() =>
          printIrToNorn([
            makeBasePolicy(["d.Item"]),
            {
              artifactId: "d.Item.entity",
              kind: "entity",
              payload: {
                extensions: {
                  "norn.v2/1.0.0": {
                    object: {
                      name: "d.Item",
                      properties: { a: { type: { kind: "bool" } } },
                      links: { item: { target: "d.Other", cardinality: { from: "many", to: "one", required: true } } },
                    },
                    views: [
                      {
                        viewId: "d.bad_join_target",
                        from: "d.Item",
                        joins: [{ hops: ["item"], target: "d.Wrong" }],
                        select: [{ name: "price", value: { kind: "field", path: { hops: ["item"], property: "price" } } }],
                      },
                    ],
                  },
                },
              },
            },
          ]),
        ).toThrow(/does not match declared link target/)
        expect(() =>
          printIrToNorn([
            makeBasePolicy(["d.Item"]),
            {
              artifactId: "d.Item.entity",
              kind: "entity",
              payload: {
                objectType: {
                  name: "d.Item",
                  links: [{ id: "item", target: "d.Wrong" }],
                },
                extensions: {
                  "norn.v2/1.0.0": {
                    object: {
                      name: "d.Item",
                      properties: { a: { type: { kind: "bool" } } },
                      links: { item: { target: "d.Other", cardinality: { from: "many", to: "one", required: true } } },
                    },
                    views: [
                      {
                        viewId: "d.conflict_join_target",
                        from: "d.Item",
                        joins: [{ hops: ["item"], target: "d.Wrong" }],
                        select: [{ name: "price", value: { kind: "field", path: { hops: ["item"], property: "price" } } }],
                      },
                    ],
                  },
                },
              },
            },
          ]),
        ).toThrow(/conflicting link targets for 'item'/)
      },
    ]

    return Effect.runPromise(
      checkProperty(
        "v1.1 hardening regressions fail closed across identifier collisions, is-some/exists, policies, snapshots, and lifecycles",
        checks,
        (run) => Effect.sync(() => run()),
      ),
    )
  })
})
