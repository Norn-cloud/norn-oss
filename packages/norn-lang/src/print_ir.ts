import { MAX_VIEW_LIMIT } from "./ast.ts"
import type {
  ActionBindingNode,
  ActionInputNode,
  ActionNode,
  ActionOwnedRowNode,
  CommandNode,
  ConsumptionKind,
  DomainNode,
  ExprNode,
  GuardNode,
  LedgerClauseNode,
  LifecycleNode,
  LinkCardinality,
  LinkNode,
  NoOverlapNode,
  NornFile,
  ObjectLawNode,
  ObjectNode,
  OwnedRowsNode,
  PermissionsNode,
  PropertyNode,
  ReceiptNode,
  RefusalCategory,
  RefusalEntry,
  RoleGrantNode,
  TimerNode,
  TopLevelDecl,
  TransferNode,
  TransitionNode,
  TypeNode,
  ViewNode,
  ViewOrderItem,
  ViewSelectExpr,
  ViewSelectItem,
  WriteNode,
} from "./ast.ts"
import { formatAst } from "./fmt.ts"
import { RESERVED_EXPR_WORDS, RESERVED_VARIANTS } from "./lexer.ts"
import type { Span } from "./span.ts"

const ZERO_SPAN: Span = { file: "<ir>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 }
const IDENT_RE = /^[A-Za-z_][A-Za-z0-9_]*$/
const DOTTED_RE = /^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*$/
const MAX_DECIMAL_SCALE = 18

const SUPPORTED_ENTITY_EXT_KEYS: ReadonlySet<string> = new Set([
  "object",
  "ledgers",
  "noOverlap",
  "laws",
  "views",
  "synthesizedStub",
])

const SUPPORTED_POLICY_EXT_KEYS: ReadonlySet<string> = new Set([
  "access",
  "declared",
  "domain",
  "refusals",
])

const SUPPORTED_ACCESS_KEYS: ReadonlySet<string> = new Set([
  "policyId",
  "roles",
  "grants",
  "reveal",
  "declassify",
  "version",
])

const SUPPORTED_ACTION_EXT_KEYS: ReadonlySet<string> = new Set([
  "action",
  "refusals",
  "quantityEffects",
])

const SUPPORTED_OBJECT_KEYS: ReadonlySet<string> = new Set([
  "name",
  "implements",
  "properties",
  "links",
  "ownedRows",
  "unique",
  "lifecycle",
  "consumption",
  "markings",
  "scope",
  "timezone",
  "version",
])

const SUPPORTED_PROP_KEYS: ReadonlySet<string> = new Set([
  "type",
  "markings",
])

const SUPPORTED_LINK_KEYS: ReadonlySet<string> = new Set([
  "target",
  "cardinality",
])

const SUPPORTED_ACTION_KEYS: ReadonlySet<string> = new Set([
  "access",
  "contract",
  "preconditions",
  "refusals",
  "scope",
  "slice",
  "writes",
  "linkWrites",
  "transfers",
  "timers",
  "commands",
  "acceptReceipt",
  "ownedRows",
  "confidentialOutcome",
  "inputSchema",
  "timezone",
])

const SUPPORTED_CONTRACT_KEYS: ReadonlySet<string> = new Set([
  "actionId",
  "actionVersion",
  "bindings",
])

const SUPPORTED_VIEW_KEYS: ReadonlySet<string> = new Set([
  "viewId",
  "from",
  "access",
  "filter",
  "groupBy",
  "select",
  "orderBy",
  "defaultLimit",
  "maxLimit",
])

const SUPPORTED_READ_PATH_KEYS: ReadonlySet<string> = new Set([
  "alias",
  "property",
])

const SUPPORTED_VIEW_PATH_KEYS: ReadonlySet<string> = new Set([
  "property",
])

const SUPPORTED_REFUSAL_KEYS: ReadonlySet<string> = new Set([
  "code",
  "category",
])

const SUPPORTED_PRECONDITION_KEYS: ReadonlySet<string> = new Set([
  "refusal",
  "rule",
])

const SUPPORTED_COMMAND_KEYS: ReadonlySet<string> = new Set([
  "connector",
  "operation",
  "doctype",
  "fields",
])

const SUPPORTED_WRITE_KEYS: ReadonlySet<string> = new Set([
  "binding",
  "objectType",
  "property",
  "rule",
])

const SUPPORTED_LINK_WRITE_KEYS: ReadonlySet<string> = new Set([
  "alias",
  "binding",
  "link",
  "objectType",
  "targetBinding",
  "targetType",
])

const SUPPORTED_TRANSFER_KEYS: ReadonlySet<string> = new Set([
  "ledger",
  "from",
  "to",
  "property",
  "amount",
])

const SUPPORTED_TIMER_KEYS: ReadonlySet<string> = new Set([
  "id",
  "after",
  "action",
])

const SUPPORTED_LEDGER_KEYS: ReadonlySet<string> = new Set([
  "id",
  "objectType",
  "property",
  "unit",
  "negative",
  "law",
])

const SUPPORTED_NO_OVERLAP_KEYS: ReadonlySet<string> = new Set([
  "id",
  "objectType",
  "start",
  "end",
  "groupBy",
  "type",
  "version",
])

const SUPPORTED_BINDING_KEYS: ReadonlySet<string> = new Set([
  "mode",
  "name",
  "objectType",
])

const SUPPORTED_OBJ_OWNED_ROW_KEYS: ReadonlySet<string> = new Set([
  "childType",
  "of",
  "maxRows",
  "max",
  "cascade",
  "order",
  "rowId",
  "parentLink",
])

const SUPPORTED_ACT_OWNED_ROW_KEYS: ReadonlySet<string> = new Set([
  "binding",
  "childType",
  "collection",
  "input",
  "parentLink",
])

const SUPPORTED_RECEIPT_KEYS: ReadonlySet<string> = new Set([
  "binding",
  "referenceField",
  "manifestDigest",
  "digestProperty",
  "resultBindings",
])

const SUPPORTED_SELECT_KEYS: ReadonlySet<string> = new Set([
  "name",
  "ty",
  "value",
])

const SUPPORTED_ORDER_KEYS: ReadonlySet<string> = new Set([
  "column",
  "direction",
])

const SUPPORTED_DOMAIN_KEYS: ReadonlySet<string> = new Set([
  "namespace",
  "version",
  "scope",
  "access",
  "timezone",
])

const SUPPORTED_LIFECYCLE_KEYS: ReadonlySet<string> = new Set([
  "states",
  "initial",
])

const SUPPORTED_TYPE_UNIT_KEYS: ReadonlySet<string> = new Set(["system", "code"])
const SUPPORTED_TYPE_CURRENCY_KEYS: ReadonlySet<string> = new Set(["property", "links"])
const SUPPORTED_TYPE_ADDITIVITY_KEYS: ReadonlySet<string> = new Set(["kind"])
const VALID_ADDITIVITY_KINDS: ReadonlySet<string> = new Set(["additive", "semi_additive", "non_additive"])
const SUPPORTED_TYPE_KIND_KEYS: ReadonlyMap<string, ReadonlySet<string>> = new Map([
  ["bool", new Set(["kind"])],
  ["date", new Set(["kind"])],
  ["instant", new Set(["kind"])],
  ["int", new Set(["kind", "lo", "hi"])],
  ["decimal", new Set(["kind", "scale", "lo", "hi", "unit", "currencySource", "additivity"])],
  ["text", new Set(["kind", "maxBytes"])],
  ["enum", new Set(["kind", "values"])],
  ["option", new Set(["kind", "inner"])],
])

type JsonObj = Record<string, unknown>

function asObj(v: unknown): JsonObj | undefined {
  return v !== null && typeof v === "object" && !Array.isArray(v) ? (v as JsonObj) : undefined
}

function asArr(v: unknown): readonly unknown[] {
  return Array.isArray(v) ? v : []
}

function asStr(v: unknown): string | undefined {
  return typeof v === "string" ? v : undefined
}

function asNum(v: unknown): number | undefined {
  return typeof v === "number" ? v : undefined
}

function asBool(v: unknown): boolean | undefined {
  return typeof v === "boolean" ? v : undefined
}

function validateIdent(value: string, label: string, forbidVariant = false): string {
  if (!IDENT_RE.test(value) || RESERVED_EXPR_WORDS.has(value)) {
    throw new Error(`cannot print IR ${label} '${value}': not a valid .norn identifier`)
  }
  if (forbidVariant && RESERVED_VARIANTS.has(value)) {
    throw new Error(`cannot print IR ${label} '${value}': reserved variant word`)
  }
  return value
}

function validateDotted(value: string, label: string): string {
  if (!DOTTED_RE.test(value)) {
    throw new Error(`cannot print IR ${label} '${value}': not a valid .norn dotted identifier`)
  }
  return value
}

function stripNamespace(fqn: string, ns: string): string {
  return fqn.startsWith(`${ns}.`) ? fqn.slice(ns.length + 1) : fqn
}

function padDecimalBound(raw: string, scale: number): string {
  if (!Number.isSafeInteger(scale) || scale < 0 || scale > MAX_DECIMAL_SCALE) {
    throw new Error(`unsupported IR decimal scale '${scale}'`)
  }
  if (!/^-?\d+(\.\d+)?$/.test(raw)) {
    throw new Error(`invalid IR decimal bound '${raw}'`)
  }
  if (scale === 0) return raw
  const dot = raw.indexOf(".")
  if (dot < 0) {
    return `${raw}.${"0".repeat(scale)}`
  }
  const fracLen = raw.length - dot - 1
  if (fracLen < scale) {
    return `${raw}${"0".repeat(scale - fracLen)}`
  }
  return raw
}

interface PropTypeContractMeta {
  readonly objectTypePropType?: JsonObj
  readonly isLedgered?: boolean
}

function irTypeToNode(raw: unknown, meta?: PropTypeContractMeta): TypeNode {
  const obj = asObj(raw)
  if (obj === undefined) {
    throw new Error("invalid IR type node")
  }
  const kind = asStr(obj["kind"])
  const allowedTypeKeys = kind !== undefined ? SUPPORTED_TYPE_KIND_KEYS.get(kind) : undefined
  if (allowedTypeKeys !== undefined) {
    assertSupportedKeys(obj, allowedTypeKeys, `type ${kind}`)
  }
  const otType = meta?.objectTypePropType
  if (otType !== undefined) {
    if (asStr(otType["kind"]) === "ref") {
      throw new Error("cannot print IR named type reference (T.named) without losing ref metadata")
    }
    if (otType["rounding"] !== undefined) {
      throw new Error("cannot print IR decimal rounding mode without losing rounding metadata")
    }
  }
  if (kind === "bool") return { kind: "bool", span: ZERO_SPAN }
  if (kind === "date") return { kind: "date", span: ZERO_SPAN }
  if (kind === "instant") return { kind: "instant", span: ZERO_SPAN }
  if (kind === "int") {
    const lo = String(obj["lo"] ?? 0)
    const hi = String(obj["hi"] ?? 0)
    if (!/^-?\d+$/.test(lo) || !/^-?\d+$/.test(hi)) {
      throw new Error(`invalid IR integer bounds ${lo}..${hi}`)
    }
    return { kind: "int", lo, hi, span: ZERO_SPAN }
  }
  if (kind === "decimal") {
    const scale = asNum(obj["scale"]) ?? 0
    const rawLo = String(obj["lo"] ?? "0")
    const rawHi = String(obj["hi"] ?? "0")
    const loScale = rawLo.includes(".") ? (rawLo.split(".")[1]?.length ?? 0) : 0
    const hiScale = rawHi.includes(".") ? (rawHi.split(".")[1]?.length ?? 0) : 0
    if (Math.max(loScale, hiScale) !== scale) {
      throw new Error(
        `cannot print IR decimal with scale ${scale} and bound spelling '${rawLo}..${rawHi}' without changing IR hash`,
      )
    }
    const lo = padDecimalBound(rawLo, 0)
    const hi = padDecimalBound(rawHi, 0)
    const unitRaw = obj["unit"] ?? otType?.["unit"]
    let unit:
      | { readonly kind: "simple"; readonly name: string }
      | { readonly kind: "qualified"; readonly system: string; readonly code: string }
      | undefined
    if (typeof unitRaw === "string") {
      unit = { kind: "simple", name: validateDotted(unitRaw, "decimal unit") }
    } else if (asObj(unitRaw) !== undefined) {
      const u = asObj(unitRaw)!
      assertSupportedKeys(u, SUPPORTED_TYPE_UNIT_KEYS, "decimal unit")
      unit = {
        kind: "qualified",
        system: validateIdent(String(u["system"] ?? ""), "unit system"),
        code: validateIdent(String(u["code"] ?? ""), "unit code"),
      }
    }
    const currSrc = asObj(obj["currencySource"] ?? otType?.["currencySource"])
    if (currSrc !== undefined) {
      assertSupportedKeys(currSrc, SUPPORTED_TYPE_CURRENCY_KEYS, "decimal currencySource")
      if (asArr(currSrc["links"]).length > 0) {
        throw new Error("cannot print IR decimal currencySource with non-empty links")
      }
    }
    const currProp = asStr(currSrc?.["property"])
    const addObj = asObj(obj["additivity"] ?? otType?.["additivity"])
    let addKind: "additive" | "semi_additive" | "non_additive" | undefined
    if (addObj !== undefined) {
      assertSupportedKeys(addObj, SUPPORTED_TYPE_ADDITIVITY_KEYS, "decimal additivity")
      const rawAdd = asStr(addObj["kind"])
      if (rawAdd === undefined || !VALID_ADDITIVITY_KINDS.has(rawAdd)) {
        throw new Error(`cannot print IR decimal with unsupported additivity kind '${String(rawAdd)}'`)
      }
      if (!(meta?.isLedgered === true && rawAdd === "additive")) {
        addKind = rawAdd as "additive" | "semi_additive" | "non_additive"
      }
    }
    if (scale === 0 && unit === undefined && currProp === undefined && addKind === undefined) {
      throw new Error("cannot print IR scale-0 decimal without unit, currencySource, or additivity without reparsing as int")
    }
    return {
      kind: "decimal",
      scale,
      lo,
      hi,
      ...(unit !== undefined ? { unit } : {}),
      ...(currProp !== undefined ? { currencySource: validateIdent(currProp, "currencySource property") } : {}),
      ...(addKind !== undefined ? { additivity: addKind } : {}),
      span: ZERO_SPAN,
    }
  }
  if (kind === "text") {
    if (obj["nonBlank"] === true) {
      throw new Error("cannot print IR nonBlank text constraint until v1.0 compiler supports nonBlank")
    }
    return {
      kind: "text",
      maxBytes: asNum(obj["maxBytes"]) ?? 256,
      span: ZERO_SPAN,
    }
  }
  if (kind === "enum") {
    const values = asArr(obj["values"]).map((v) => validateIdent(String(v), "enum variant", true))
    if (values.length === 0) {
      throw new Error("cannot print empty IR enum type")
    }
    return {
      kind: "enum",
      values,
      span: ZERO_SPAN,
    }
  }
  if (kind === "option") {
    return { kind: "option", inner: irTypeToNode(obj["inner"], meta), span: ZERO_SPAN }
  }
  throw new Error(`unsupported IR type kind '${String(kind)}'`)
}

function cardinalityFromIr(raw: unknown): LinkCardinality {
  const c = asObj(raw)
  const to = asStr(c?.["to"])
  const req = asBool(c?.["required"])
  if (to === "many") return req === true ? "oneOrMore" : "many"
  return req === false ? "optional" : "one"
}

function binOpFromIr(fun: string): "and" | "or" | "==" | "!=" | "<" | "<=" | ">" | ">=" | "+" | "-" | "*" {
  switch (fun) {
    case "and":
      return "and"
    case "or":
      return "or"
    case "eq":
      return "=="
    case "ne":
      return "!="
    case "lt":
      return "<"
    case "le":
      return "<="
    case "gt":
      return ">"
    case "ge":
      return ">="
    case "add":
      return "+"
    case "sub":
      return "-"
    case "mul":
      return "*"
    default:
      throw new Error(`unsupported IR binary op '${fun}'`)
  }
}

interface DecodedSlot {
  readonly expr: ExprNode
  readonly isEnumConst: boolean
}

function decodeConst(val: unknown): DecodedSlot {
  const obj = asObj(val)
  const kind = asStr(obj?.["kind"])
  if (kind === "bool") return { expr: { kind: "bool", value: Boolean(obj?.["value"]), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "int") return { expr: { kind: "int", value: String(obj?.["value"] ?? 0), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "decimal") return { expr: { kind: "decimal", value: String(obj?.["value"] ?? "0"), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "text") return { expr: { kind: "string", value: String(obj?.["value"] ?? ""), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "enum") {
    const v = validateIdent(String(obj?.["value"] ?? ""), "enum constant", true)
    return { expr: { kind: "ident", name: v, span: ZERO_SPAN }, isEnumConst: true }
  }
  throw new Error(`unsupported IR const kind '${String(kind)}'`)
}

function decodeRuleExpr(rule: JsonObj, mode: "action" | "view" | "law"): ExprNode {
  const program = asObj(rule["program"])
  const programParams = asArr(program?.["params"]).map((p) => asStr(asObj(p)?.["name"]) ?? "")
  const body = asObj(program?.["body"])
  const lets = asArr(body?.["lets"])
  const resultId = asNum(body?.["result"])
  const values = new Map<number, DecodedSlot>()

  for (const item of lets) {
    const entry = asObj(item)
    const id = asNum(entry?.["id"])
    const op = asObj(entry?.["op"])
    if (id === undefined || op === undefined) continue
    const kind = asStr(op["kind"])

    if (kind === "const") {
      values.set(id, decodeConst(op["value"]))
    } else if (kind === "read") {
      const path = asObj(op["path"])
      if (path === undefined) throw new Error("missing IR read path")
      assertSupportedKeys(path, SUPPORTED_READ_PATH_KEYS, "rule read path")
      const alias = validateIdent(asStr(path["alias"]) ?? "self", "read alias")
      const prop = validateIdent(asStr(path["property"]) ?? "", "read property")
      if (mode === "view") {
        if (alias !== "r") {
          throw new Error(`cannot print IR view filter with non-canonical alias '${alias}'`)
        }
        values.set(id, { expr: { kind: "ident", name: prop, span: ZERO_SPAN }, isEnumConst: false })
      } else {
        values.set(id, {
          expr: {
            kind: "field",
            object: { kind: "ident", name: alias, span: ZERO_SPAN },
            property: prop,
            span: ZERO_SPAN,
          },
          isEnumConst: false,
        })
      }
    } else if (kind === "param") {
      const idx = asNum(op["param"])
      const rawName = asStr(op["name"]) ?? (idx !== undefined ? programParams[idx] : undefined) ?? ""
      if (rawName.startsWith("__norn_")) {
        throw new Error(`cannot print IR internal compiler parameter '${rawName}'`)
      }
      const name = validateIdent(rawName, "input parameter")
      values.set(id, {
        expr: {
          kind: "field",
          object: { kind: "ident", name: "input", span: ZERO_SPAN },
          property: name,
          span: ZERO_SPAN,
        },
        isEnumConst: false,
      })
    } else if (kind === "exists") {
      const path = asObj(op["path"])
      if (path === undefined) throw new Error("missing IR exists path")
      assertSupportedKeys(path, SUPPORTED_READ_PATH_KEYS, "rule exists path")
      const alias = validateIdent(asStr(path["alias"]) ?? "self", "exists alias")
      const prop = validateIdent(asStr(path["property"]) ?? "", "exists property")
      values.set(id, {
        expr: {
          kind: "isPresent",
          target: {
            kind: "field",
            object: { kind: "ident", name: alias, span: ZERO_SPAN },
            property: prop,
            span: ZERO_SPAN,
          },
          present: true,
          span: ZERO_SPAN,
        },
        isEnumConst: false,
      })
    } else if (kind === "un") {
      const fun = asStr(op["fun"]) ?? ""
      const argSlot = values.get(asNum(op["arg"]) ?? -1)
      if (argSlot === undefined) throw new Error("missing IR unary arg")
      const arg = argSlot.expr
      if (fun === "not") {
        if (arg.kind === "unary" && arg.op === "not") {
          throw new Error("cannot print IR double-negated expression without hash drift")
        }
        if (arg.kind === "isPresent") {
          values.set(id, { expr: { ...arg, present: !arg.present }, isEnumConst: false })
        } else {
          values.set(id, { expr: { kind: "unary", op: "not", arg, span: ZERO_SPAN }, isEnumConst: false })
        }
      } else if (fun === "neg") {
        if (arg.kind === "int" || arg.kind === "decimal") {
          throw new Error("cannot print IR unary neg on numeric literal without folding to constant")
        }
        values.set(id, { expr: { kind: "unary", op: "neg", arg, span: ZERO_SPAN }, isEnumConst: false })
      } else if (fun === "is-some") {
        values.set(id, { expr: { kind: "isPresent", target: arg, present: true, span: ZERO_SPAN }, isEnumConst: false })
      } else if (fun === "len" || fun === "trim" || fun === "abs") {
        values.set(id, { expr: { kind: "call", name: fun, args: [arg], span: ZERO_SPAN }, isEnumConst: false })
      } else {
        throw new Error(`unsupported IR unary op '${fun}'`)
      }
    } else if (kind === "bin") {
      const fun = asStr(op["fun"]) ?? ""
      const lhsSlot = values.get(asNum(op["lhs"]) ?? -1)
      const rhsSlot = values.get(asNum(op["rhs"]) ?? -1)
      if (lhsSlot === undefined || rhsSlot === undefined) throw new Error("missing IR binary operands")
      if ((fun === "eq" || fun === "ne") && rhsSlot.isEnumConst && rhsSlot.expr.kind === "ident") {
        values.set(id, {
          expr: {
            kind: "isVariant",
            target: lhsSlot.expr,
            variant: rhsSlot.expr.name,
            negated: fun === "ne",
            span: ZERO_SPAN,
          },
          isEnumConst: false,
        })
      } else {
        values.set(id, {
          expr: { kind: "binary", op: binOpFromIr(fun), left: lhsSlot.expr, right: rhsSlot.expr, span: ZERO_SPAN },
          isEnumConst: false,
        })
      }
    } else if (kind === "declassify") {
      const inner = values.get(asNum(op["value"]) ?? -1)
      const ruleStr = asStr(op["rule"]) ?? ""
      const slash = ruleStr.lastIndexOf("/")
      const marking = validateDotted(slash > 0 ? ruleStr.slice(0, slash) : ruleStr, "declassify marking")
      const reason = validateIdent(slash > 0 ? ruleStr.slice(slash + 1) : "approved", "declassify reason")
      if (inner === undefined) throw new Error("missing IR declassify value")
      values.set(id, { expr: { kind: "declassify", value: inner.expr, marking, reason, span: ZERO_SPAN }, isEnumConst: false })
    } else if (kind === "actor") {
      values.set(id, {
        expr: {
          kind: "field",
          object: { kind: "ident", name: "actor", span: ZERO_SPAN },
          property: "id",
          span: ZERO_SPAN,
        },
        isEnumConst: false,
      })
    } else if (kind === "now") {
      values.set(id, { expr: { kind: "ident", name: "now", span: ZERO_SPAN }, isEnumConst: false })
    } else {
      throw new Error(`unsupported IR op kind '${String(kind)}'`)
    }
  }

  const res = resultId !== undefined ? values.get(resultId) : undefined
  if (res === undefined) {
    throw new Error("IR rule program missing result expression")
  }
  return res.expr
}

function negateRefuseCondition(expr: ExprNode): ExprNode {
  if (expr.kind === "isPresent") return { ...expr, present: !expr.present }
  if (expr.kind === "isVariant") return { ...expr, negated: !expr.negated }
  if (expr.kind === "unary" && expr.op === "not") {
    const inner = expr.arg
    if (
      inner.kind === "unary" && inner.op === "not" ||
      inner.kind === "isPresent" ||
      inner.kind === "isVariant" ||
      (inner.kind === "binary" && (inner.op === "==" || inner.op === "!="))
    ) {
      throw new Error("cannot print IR negated precondition without altering exact guard shape")
    }
    return inner
  }
  if (expr.kind === "binary" && expr.op === "==") return { ...expr, op: "!=" }
  if (expr.kind === "binary" && expr.op === "!=") return { ...expr, op: "==" }
  return { kind: "unary", op: "not", arg: expr, span: ZERO_SPAN }
}

function v2Ext(env: JsonObj): JsonObj | undefined {
  const payload = asObj(env["payload"])
  const exts = asObj(payload?.["extensions"])
  if (exts === undefined) return undefined
  for (const key of Object.keys(exts)) {
    if (key !== "norn.v2/1.0.0") {
      throw new Error(`cannot print IR artifact '${String(env["artifactId"] ?? "")}': unsupported extension namespace '${key}'`)
    }
  }
  return asObj(exts["norn.v2/1.0.0"])
}

function assertSupportedKeys(obj: JsonObj, supported: ReadonlySet<string>, label: string): void {
  for (const key of Object.keys(obj)) {
    if (!supported.has(key)) {
      throw new Error(`cannot print IR ${label}: unsupported field '${key}' would be silently dropped`)
    }
  }
}

export function printIrToNorn(envelopes: readonly Record<string, unknown>[]): string {
  let domain: DomainNode | null = null
  const refusals: RefusalEntry[] = []
  const objects: ObjectNode[] = []
  const actions: ActionNode[] = []
  const views: ViewNode[] = []
  const permissions: PermissionsNode[] = []

  let namespace = ""
  for (const env of envelopes) {
    const kind = asStr(env["kind"])
    if (kind !== "entity" && kind !== "action" && kind !== "policy") {
      throw new Error(`cannot print IR artifact '${String(env["artifactId"] ?? "")}': unsupported kind '${String(kind)}'`)
    }
    const ext = v2Ext(env)
    const dom = asObj(ext?.["domain"])
    if (dom !== undefined) {
      assertSupportedKeys(dom, SUPPORTED_DOMAIN_KEYS, "domain")
      namespace = validateDotted(asStr(dom["namespace"]) ?? "", "domain namespace")
      const tz = asStr(dom["timezone"])
      domain = {
        kind: "domain",
        namespace,
        version: asStr(dom["version"]) ?? "1.0.0",
        scope: asArr(dom["scope"]).map((s) => validateIdent(String(s), "scope dimension")),
        access: validateDotted(asStr(dom["access"]) ?? `${namespace}.desk`, "domain access"),
        ...(tz !== undefined ? { timezone: tz } : {}),
        span: ZERO_SPAN,
      }
      for (const r of asArr(ext?.["refusals"])) {
        const ro = asObj(r)
        if (ro !== undefined) {
          assertSupportedKeys(ro, SUPPORTED_REFUSAL_KEYS, "domain refusal")
        }
        const rawCode = asStr(ro?.["code"])
        if (rawCode === undefined) continue
        const cat = ro?.["category"]
        let category: RefusalCategory | undefined
        if (cat !== undefined) {
          if (cat === "precondition" || cat === "permission" || cat === "conflict" || cat === "invalid" || cat === "limit") {
            category = cat
          } else {
            throw new Error(`cannot print IR refusal '${rawCode}': unsupported category '${String(cat)}'`)
          }
        }
        refusals.push({
          code: validateIdent(stripNamespace(rawCode, namespace), "refusal code"),
          ...(category !== undefined ? { category } : {}),
          span: ZERO_SPAN,
        })
      }
    }
  }

  if (domain === null) {
    throw new Error("IR artifact set does not contain a norn.v2 domain policy declaration")
  }

  const transitionsByObject = new Map<string, TransitionNode[]>()
  const linksByObjectFqn = new Map<string, ReadonlyMap<string, string>>()
  for (const env of envelopes) {
    const payload = asObj(env["payload"])
    const objType = asObj(payload?.["objectType"])
    if (objType === undefined) continue
    const objName = asStr(objType["name"]) ?? asStr(asObj(v2Ext(env)?.["object"])?.["name"])
    if (objName === undefined) continue
    if (asArr(objType?.["invariants"]).length > 0) {
      throw new Error(`cannot print IR object '${objName}': inline objectType.invariants is unsupported without semantic loss`)
    }
    const linkMap = new Map<string, string>()
    for (const lRaw of asArr(objType?.["links"])) {
      const l = asObj(lRaw)
      const lId = asStr(l?.["id"])
      const lTarget = asStr(l?.["target"])
      if (lId !== undefined && lTarget !== undefined) {
        linkMap.set(lId, lTarget)
      }
    }
    linksByObjectFqn.set(objName, linkMap)
    const lcs = asArr(objType?.["lifecycles"])
    if (lcs.length === 0) continue
    if (lcs.length > 1) {
      throw new Error(`cannot print IR object '${objName}': multiple lifecycles (${lcs.length}) are not supported`)
    }
    const lc = asObj(lcs[0])
    const trs: TransitionNode[] = []
    for (const tr of asArr(lc?.["transitions"])) {
      const t = asObj(tr)
      const by = validateIdent(asStr(t?.["id"]) ?? "", "transition action")
      const to = validateIdent(asStr(t?.["to"]) ?? "", "transition target", true)
      for (const from of asArr(t?.["from"])) {
        trs.push({ from: validateIdent(String(from), "transition source", true), to, by, span: ZERO_SPAN })
      }
    }
    transitionsByObject.set(objName, trs)
  }

  for (const env of envelopes) {
    const kind = asStr(env["kind"])
    const payload = asObj(env["payload"])
    const ext = v2Ext(env)

    if (kind === "entity" && ext === undefined) {
      if (asArr(payload?.["markings"]).length > 0) continue
      throw new Error(`cannot print IR entity '${String(env["artifactId"] ?? "")}': missing norn.v2/1.0.0 extension`)
    }
    if (ext === undefined) {
      throw new Error(`cannot print IR artifact '${String(env["artifactId"] ?? "")}': missing norn.v2/1.0.0 extension`)
    }
    if (asBool(ext["synthesizedStub"]) === true) continue

    if (kind === "entity") {
      assertSupportedKeys(ext, SUPPORTED_ENTITY_EXT_KEYS, `entity ${String(env["artifactId"] ?? "")}`)
    } else if (kind === "policy") {
      assertSupportedKeys(ext, SUPPORTED_POLICY_EXT_KEYS, `policy ${String(env["artifactId"] ?? "")}`)
      if (asArr(payload?.["separationOfDuties"]).length > 0 || asArr(payload?.["genericRules"]).length > 0) {
        throw new Error(`cannot print IR policy '${String(env["artifactId"] ?? "")}': separationOfDuties/genericRules would be silently dropped`)
      }
    } else if (kind === "action") {
      assertSupportedKeys(ext, SUPPORTED_ACTION_EXT_KEYS, `action ${String(env["artifactId"] ?? "")}`)
      if (ext["quantityEffects"] !== undefined && asArr(asObj(ext["action"])?.["transfers"]).length === 0) {
        throw new Error(`cannot print IR action ${String(env["artifactId"] ?? "")}: standalone quantityEffects without transfers unsupported`)
      }
    }

    const obj = asObj(ext["object"])
    if (obj !== undefined) {
      assertSupportedKeys(obj, SUPPORTED_OBJECT_KEYS, `object ${String(obj["name"] ?? "")}`)
      if (obj["timezone"] !== undefined && obj["timezone"] !== domain.timezone) {
        throw new Error(`cannot print IR object '${String(obj["name"] ?? "")}': object timezone differs from domain timezone`)
      }
      const fqn = asStr(obj["name"]) ?? ""
      const name = validateIdent(stripNamespace(fqn, namespace), "object name")
      const lcObj = asObj(obj["lifecycle"])
      let lifecycle: LifecycleNode | undefined
      if (lcObj !== undefined) {
        assertSupportedKeys(lcObj, SUPPORTED_LIFECYCLE_KEYS, `object lifecycle ${fqn}`)
        const states = asArr(lcObj["states"]).map((s) => validateIdent(String(s), "lifecycle state", true))
        const stateRank = new Map(states.map((s, idx) => [s, idx]))
        const trs = [...(transitionsByObject.get(fqn) ?? [])].sort((a, b) => {
          const ra = stateRank.get(a.to) ?? 999
          const rb = stateRank.get(b.to) ?? 999
          if (ra !== rb) return ra - rb
          return (stateRank.get(a.from) ?? 999) - (stateRank.get(b.from) ?? 999)
        })
        lifecycle = {
          initial: validateIdent(asStr(lcObj["initial"]) ?? "", "lifecycle initial", true),
          states,
          transitions: trs,
          endings: [],
          span: ZERO_SPAN,
        }
      }

      const ledgeredProps = new Set<string>(
        asArr(ext["ledgers"])
          .map((l) => asStr(asObj(l)?.["property"]))
          .filter((p): p is string => p !== undefined),
      )
      const objTypePropTypes = new Map<string, JsonObj>()
      const otObj = asObj(payload?.["objectType"])
      for (const otPropRaw of asArr(otObj?.["properties"])) {
        const otProp = asObj(otPropRaw)
        const pid = asStr(otProp?.["id"])
        const pty = asObj(otProp?.["type"])
        if (pid !== undefined && pty !== undefined) {
          objTypePropTypes.set(pid, pty)
        }
      }

      const propsObj = asObj(obj["properties"]) ?? {}
      const properties: PropertyNode[] = []
      for (const [pName, pRaw] of Object.entries(propsObj)) {
        if (lifecycle !== undefined && pName === "status") continue
        const pObj = asObj(pRaw)
        if (pObj === undefined) continue
        assertSupportedKeys(pObj, SUPPORTED_PROP_KEYS, `property ${fqn}.${pName}`)
        const markings = asArr(pObj["markings"]).map((m) => validateDotted(String(m), "property marking"))
        const otType = objTypePropTypes.get(pName)
        properties.push({
          name: validateIdent(pName, "property name"),
          ty: irTypeToNode(pObj["type"], {
            ...(otType !== undefined ? { objectTypePropType: otType } : {}),
            isLedgered: ledgeredProps.has(pName),
          }),
          markings,
          span: ZERO_SPAN,
        })
      }

      const linksObj = asObj(obj["links"]) ?? {}
      const links: LinkNode[] = []
      for (const [lName, lRaw] of Object.entries(linksObj)) {
        const lObj = asObj(lRaw)
        if (lObj !== undefined) {
          assertSupportedKeys(lObj, SUPPORTED_LINK_KEYS, `link ${fqn}.${lName}`)
        }
        const target = asStr(lObj?.["target"]) ?? ""
        links.push({
          name: validateIdent(lName, "link name"),
          target: validateDotted(stripNamespace(target, namespace), "link target"),
          cardinality: cardinalityFromIr(lObj?.["cardinality"]),
          span: ZERO_SPAN,
        })
      }

      const ownedObj = asObj(obj["ownedRows"]) ?? {}
      const ownedRows: OwnedRowsNode[] = []
      for (const [oName, oRaw] of Object.entries(ownedObj)) {
        const o = asObj(oRaw)
        if (o === undefined) continue
        assertSupportedKeys(o, SUPPORTED_OBJ_OWNED_ROW_KEYS, `object ownedRows ${fqn}.${oName}`)
        if (o["rowId"] !== undefined && o["rowId"] !== "row_id") {
          throw new Error(`cannot print IR ownedRows '${fqn}.${oName}': custom rowId '${String(o["rowId"])}' is unsupported`)
        }
        if (o["order"] !== undefined && o["order"] !== "position") {
          throw new Error(`cannot print IR ownedRows '${fqn}.${oName}': custom order '${String(o["order"])}' is unsupported`)
        }
        const childType = asStr(o["childType"]) ?? asStr(o["of"]) ?? ""
        const parentLink = asStr(o["parentLink"])
        if (parentLink !== undefined) {
          const childLinks = linksByObjectFqn.get(childType)
          const matchingToParent = [...(childLinks?.entries() ?? [])]
            .filter(([, tgt]) => tgt === fqn)
            .map(([lid]) => lid)
          if (matchingToParent.length !== 1 || matchingToParent[0] !== parentLink) {
            throw new Error(
              `cannot print IR ownedRows '${fqn}.${oName}': parentLink '${parentLink}' does not match derived unique child link to '${fqn}'`,
            )
          }
        }
        ownedRows.push({
          name: validateIdent(oName, "ownedRows name"),
          of: validateDotted(stripNamespace(childType, namespace), "ownedRows target"),
          max: asNum(o["maxRows"]) ?? asNum(o["max"]) ?? 1,
          cascade: asBool(o["cascade"]) !== false,
          span: ZERO_SPAN,
        })
      }

      const unique: string[][] = asArr(obj["unique"]).map((g) =>
        asArr(g).map((f) => validateIdent(String(f), "unique property")),
      )

      const ledgers: LedgerClauseNode[] = []
      for (const lRaw of asArr(ext["ledgers"])) {
        const l = asObj(lRaw)
        if (l === undefined) continue
        assertSupportedKeys(l, SUPPORTED_LEDGER_KEYS, `ledger ${String(l["id"] ?? "")}`)
        const unit = asStr(l["unit"])
        ledgers.push({
          id: validateIdent(stripNamespace(asStr(l["id"]) ?? "", namespace), "ledger id"),
          property: validateIdent(asStr(l["property"]) ?? "", "ledger property"),
          ...(unit !== undefined ? { unit: validateDotted(unit, "ledger unit") } : {}),
          negative: asBool(l["negative"]) === true,
          span: ZERO_SPAN,
        })
      }

      const noOverlaps: NoOverlapNode[] = []
      for (const noRaw of asArr(ext["noOverlap"])) {
        const no = asObj(noRaw)
        if (no === undefined) continue
        assertSupportedKeys(no, SUPPORTED_NO_OVERLAP_KEYS, `noOverlap ${String(no["id"] ?? "")}`)
        noOverlaps.push({
          id: validateIdent(stripNamespace(asStr(no["id"]) ?? "", namespace), "noOverlap id"),
          start: validateIdent(asStr(no["start"]) ?? "", "noOverlap start"),
          end: validateIdent(asStr(no["end"]) ?? "", "noOverlap end"),
          groupBy: asArr(no["groupBy"]).map((g) => validateIdent(String(g), "noOverlap groupBy")),
          span: ZERO_SPAN,
        })
      }

      const laws: ObjectLawNode[] = []
      for (const lawRaw of asArr(ext["laws"])) {
        const l = asObj(lawRaw)
        if (l === undefined) continue
        const slice = asArr(l["slice"])
        const firstSlice = asObj(slice[0])
        const alias = validateIdent(asStr(firstSlice?.["name"]) ?? "self", "law alias")
        laws.push({
          name: validateIdent(stripNamespace(asStr(l["ruleId"]) ?? "", namespace), "law name"),
          alias,
          body: decodeRuleExpr(l, "law"),
          span: ZERO_SPAN,
        })
      }

      const consumptionRaw = obj["consumption"]
      let consumption: ConsumptionKind = "unrestricted"
      if (consumptionRaw !== undefined) {
        if (consumptionRaw === "unrestricted" || consumptionRaw === "affine" || consumptionRaw === "linear") {
          consumption = consumptionRaw
        } else {
          throw new Error(`cannot print IR object '${name}': unsupported consumption '${String(consumptionRaw)}'`)
        }
      }

      objects.push({
        kind: "object",
        name,
        implements: asArr(obj["implements"]).map((i) => validateDotted(String(i), "implements")),
        consumption,
        markings: asArr(obj["markings"]).map((m) => validateDotted(String(m), "object marking")),
        properties,
        links,
        ownedRows,
        unique,
        ...(lifecycle !== undefined ? { lifecycle } : {}),
        ledgers,
        noOverlaps,
        laws,
        span: ZERO_SPAN,
      })

      for (const vRaw of asArr(ext["views"])) {
        const v = asObj(vRaw)
        if (v === undefined) continue
        assertSupportedKeys(v, SUPPORTED_VIEW_KEYS, `view ${String(v["viewId"] ?? "")}`)
        const vAccess = asStr(v["access"])
        const filterObj = asObj(v["filter"])
        const show: ViewSelectItem[] = []
        for (const sRaw of asArr(v["select"])) {
          const s = asObj(sRaw)
          if (s === undefined) continue
          assertSupportedKeys(s, SUPPORTED_SELECT_KEYS, `view select ${String(v["viewId"] ?? "")}`)
          const alias = validateIdent(asStr(s["name"]) ?? "", "view column")
          const val = asObj(s["value"])
          const vKind = asStr(val?.["kind"])
          let expr: ViewSelectExpr
          if (vKind === "aggregate") {
            const fn = asStr(val?.["fun"]) as "count" | "sum" | "min" | "max"
            const pathObj = asObj(val?.["path"])
            if (pathObj !== undefined) {
              assertSupportedKeys(pathObj, SUPPORTED_VIEW_PATH_KEYS, `view aggregate path ${String(v["viewId"] ?? "")}.${alias}`)
            }
            const field = asStr(pathObj?.["property"])
            expr =
              field !== undefined
                ? { kind: "agg", fn, field: validateIdent(field, "view aggregate field"), span: ZERO_SPAN }
                : { kind: "agg", fn, span: ZERO_SPAN }
          } else if (vKind === "field") {
            const pathObj = asObj(val?.["path"])
            if (pathObj === undefined) {
              throw new Error(`cannot print IR view '${String(v["viewId"] ?? "")}': missing select field path`)
            }
            assertSupportedKeys(pathObj, SUPPORTED_VIEW_PATH_KEYS, `view select path ${String(v["viewId"] ?? "")}.${alias}`)
            const field = validateIdent(asStr(pathObj["property"]) ?? alias, "view select field")
            expr = { kind: "field", name: field, span: ZERO_SPAN }
          } else {
            throw new Error(`cannot print IR view '${String(v["viewId"] ?? "")}': unsupported select kind '${String(vKind)}'`)
          }
          show.push({ alias, expr, span: ZERO_SPAN })
        }
        const sortBy: ViewOrderItem[] = asArr(v["orderBy"]).map((oRaw) => {
          const o = asObj(oRaw)
          if (o !== undefined) {
            assertSupportedKeys(o, SUPPORTED_ORDER_KEYS, `view orderBy ${String(v["viewId"] ?? "")}`)
          }
          return {
            column: validateIdent(asStr(o?.["column"]) ?? "", "view orderBy column"),
            direction: asStr(o?.["direction"]) === "desc" ? "desc" : "asc",
            span: ZERO_SPAN,
          }
        })
        const limitDefault = asNum(v["defaultLimit"])
        const limitMax = asNum(v["maxLimit"]) ?? limitDefault
        if (
          (limitDefault !== undefined && (!Number.isSafeInteger(limitDefault) || limitDefault < 1 || limitDefault > MAX_VIEW_LIMIT)) ||
          (limitMax !== undefined && (!Number.isSafeInteger(limitMax) || limitMax < 1 || limitMax > MAX_VIEW_LIMIT)) ||
          (limitDefault === undefined && limitMax !== undefined) ||
          (limitDefault !== undefined && limitMax !== undefined && limitMax < limitDefault)
        ) {
          throw new Error(
            `cannot print IR view '${String(v["viewId"] ?? "")}': view limits must satisfy 1 <= default <= max <= ${MAX_VIEW_LIMIT}`,
          )
        }
        views.push({
          kind: "view",
          name: validateIdent(stripNamespace(asStr(v["viewId"]) ?? "", namespace), "view name"),
          from: validateDotted(stripNamespace(asStr(v["from"]) ?? "", namespace), "view from"),
          ...(vAccess !== undefined && vAccess !== domain.access ? { access: validateDotted(vAccess, "view access") } : {}),
          ...(filterObj !== undefined ? { only: decodeRuleExpr(filterObj, "view") } : {}),
          groupBy: asArr(v["groupBy"]).map((g) => validateIdent(String(g), "view groupBy")),
          show,
          sortBy,
          ...(limitDefault !== undefined ? { limitDefault } : {}),
          ...(limitMax !== undefined ? { limitMax } : {}),
          span: ZERO_SPAN,
        })
      }
    }

    const act = asObj(ext["action"])
    if (act !== undefined) {
      assertSupportedKeys(act, SUPPORTED_ACTION_KEYS, `action ${String(env["artifactId"] ?? "")}`)
      if (act["timezone"] !== undefined && act["timezone"] !== domain.timezone) {
        throw new Error(`cannot print IR action '${String(env["artifactId"] ?? "")}': action timezone differs from domain timezone`)
      }
      const contract = asObj(act["contract"])
      if (contract !== undefined) {
        assertSupportedKeys(contract, SUPPORTED_CONTRACT_KEYS, `action contract ${String(env["artifactId"] ?? "")}`)
      }
      const actionId = validateIdent(stripNamespace(asStr(contract?.["actionId"]) ?? "", namespace), "action id")
      const actAccess = asStr(act["access"])
      const rawConfidential = act["confidentialOutcome"]
      let confidentialOutcome: string[] = []
      if (rawConfidential !== undefined && rawConfidential !== null) {
        if (!Array.isArray(rawConfidential) || rawConfidential.length === 0) {
          throw new Error(`cannot print IR action '${actionId}': invalid confidentialOutcome shape`)
        }
        confidentialOutcome = rawConfidential.map((m) => validateDotted(String(m), "confidentialOutcome marking"))
      }

      const bindings: ActionBindingNode[] = []
      for (const bRaw of asArr(contract?.["bindings"])) {
        const b = asObj(bRaw)
        if (b === undefined) continue
        assertSupportedKeys(b, SUPPORTED_BINDING_KEYS, `action binding ${actionId}`)
        const rawMode = asStr(b["mode"])
        const mode = rawMode === "consume" ? "consumes" : rawMode === "produce" ? "creates" : "pins"
        bindings.push({
          mode,
          name: validateIdent(asStr(b["name"]) ?? "", "binding name"),
          objectType: validateDotted(stripNamespace(asStr(b["objectType"]) ?? "", namespace), "binding type"),
          span: ZERO_SPAN,
        })
      }

      const ar = asObj(act["acceptReceipt"])
      let acceptReceipt: ReceiptNode | undefined
      if (ar !== undefined) {
        assertSupportedKeys(ar, SUPPORTED_RECEIPT_KEYS, `acceptReceipt ${actionId}`)
        const rbObj = asObj(ar["resultBindings"]) ?? {}
        const resultBindings = Object.entries(rbObj).map(([key, val]) => ({
          key: validateIdent(key, "receipt binding key"),
          value: validateIdent(String(val), "receipt binding value"),
          span: ZERO_SPAN,
        }))
        acceptReceipt = {
          referenceField: validateIdent(asStr(ar["referenceField"]) ?? "", "receipt referenceField"),
          manifestDigest: asStr(ar["manifestDigest"]) ?? "",
          digestProperty: validateIdent(asStr(ar["digestProperty"]) ?? "", "receipt digestProperty"),
          resultBindings,
          span: ZERO_SPAN,
        }
      }

      const ownedRows: ActionOwnedRowNode[] = []
      const ownedRowInputKeys = new Set<string>()
      const actOwnedRaw = act["ownedRows"]
      if (Array.isArray(actOwnedRaw)) {
        const bindingTypeFqn = new Map<string, string>()
        for (const bRaw of asArr(contract?.["bindings"])) {
          const b = asObj(bRaw)
          const bn = asStr(b?.["name"])
          const bt = asStr(b?.["objectType"])
          if (bn !== undefined && bt !== undefined) {
            bindingTypeFqn.set(bn, bt)
          }
        }
        for (const item of actOwnedRaw) {
          const o = asObj(item)
          if (o === undefined) continue
          assertSupportedKeys(o, SUPPORTED_ACT_OWNED_ROW_KEYS, `action ownedRows ${actionId}`)
          const binding = validateIdent(asStr(o["binding"]) ?? "", "ownedRows binding")
          const parentLink = asStr(o["parentLink"])
          if (parentLink !== undefined) {
            const parentFqn = bindingTypeFqn.get(binding) ?? ""
            const childFqn = asStr(o["childType"]) ?? ""
            const childLinks = linksByObjectFqn.get(childFqn)
            const matchingToParent = [...(childLinks?.entries() ?? [])]
              .filter(([, tgt]) => tgt === parentFqn)
              .map(([lid]) => lid)
            if (matchingToParent.length !== 1 || matchingToParent[0] !== parentLink) {
              throw new Error(
                `cannot print IR action ownedRows '${actionId}.${binding}': parentLink '${parentLink}' does not match derived unique child link to '${parentFqn}'`,
              )
            }
          }
          const inputKey = validateIdent(asStr(o["input"]) ?? asStr(o["collection"]) ?? "", "ownedRows input")
          ownedRowInputKeys.add(inputKey)
          ownedRows.push({
            binding,
            collection: validateIdent(asStr(o["collection"]) ?? "", "ownedRows collection"),
            inputKey,
            span: ZERO_SPAN,
          })
        }
      } else {
        const actOwned = asObj(actOwnedRaw) ?? {}
        for (const [bName, colsRaw] of Object.entries(actOwned)) {
          const cols = asObj(colsRaw) ?? {}
          for (const [col, inKey] of Object.entries(cols)) {
            const key = validateIdent(String(inKey), "ownedRows input")
            ownedRowInputKeys.add(key)
            ownedRows.push({
              binding: validateIdent(bName, "ownedRows binding"),
              collection: validateIdent(col, "ownedRows collection"),
              inputKey: key,
              span: ZERO_SPAN,
            })
          }
        }
      }

      const inputParams = new Map<string, TypeNode>()
      const collectRuleParams = (rule: JsonObj | undefined): void => {
        const params = asObj(rule?.["params"]) ?? {}
        for (const [pName, pTy] of Object.entries(params)) {
          if (acceptReceipt !== undefined && pName === acceptReceipt.referenceField) continue
          if (ownedRowInputKeys.has(pName)) continue
          if (pName.startsWith("__norn_")) {
            throw new Error(`cannot print IR action '${actionId}': internal compiler parameter '${pName}' unsupported`)
          }
          if (!inputParams.has(pName)) {
            inputParams.set(validateIdent(pName, "action input"), irTypeToNode(pTy))
          }
        }
      }
      for (const wRaw of asArr(act["writes"])) {
        collectRuleParams(asObj(asObj(wRaw)?.["rule"]))
      }
      for (const pRaw of asArr(act["preconditions"])) {
        collectRuleParams(asObj(asObj(pRaw)?.["rule"]))
      }
      for (const tRaw of asArr(act["transfers"])) {
        collectRuleParams(asObj(asObj(tRaw)?.["amount"]))
      }
      const inputSchema = asObj(act["inputSchema"])
      if (inputSchema !== undefined) {
        for (const [key, rawTy] of Object.entries(inputSchema)) {
          if (acceptReceipt !== undefined && key === acceptReceipt.referenceField) continue
          if (ownedRowInputKeys.has(key)) continue
          if (key.startsWith("__norn_")) {
            throw new Error(`cannot print IR action '${actionId}': internal compiler parameter '${key}' unsupported`)
          }
          if (!inputParams.has(key)) {
            inputParams.set(validateIdent(key, "action input"), irTypeToNode(rawTy))
          }
        }
      }
      const inputs: ActionInputNode[] = [...inputParams.entries()].map(([name, ty]) => ({
        name,
        ty,
        span: ZERO_SPAN,
      }))

      const requires: GuardNode[] = []
      const usedRefusalFqns = new Set<string>()
      for (const pRaw of asArr(act["preconditions"])) {
        const p = asObj(pRaw)
        const rule = asObj(p?.["rule"])
        if (p === undefined || rule === undefined) continue
        assertSupportedKeys(p, SUPPORTED_PRECONDITION_KEYS, `action precondition ${actionId}`)
        const rawRefusal = asStr(p["refusal"]) ?? ""
        usedRefusalFqns.add(rawRefusal)
        requires.push({
          condition: negateRefuseCondition(decodeRuleExpr(rule, "action")),
          refusal: validateIdent(stripNamespace(rawRefusal, namespace), "refusal code"),
          span: ZERO_SPAN,
        })
      }
      for (const declaredRefusal of asArr(act["refusals"]).map((r) => String(r))) {
        if (!usedRefusalFqns.has(declaredRefusal)) {
          throw new Error(`cannot print IR action '${actionId}': declared refusal '${declaredRefusal}' is not referenced by any precondition and would be silently dropped`)
        }
      }

      const transfers: TransferNode[] = []
      const syntheticTransferWrites = new Set<string>()
      for (const tRaw of asArr(act["transfers"])) {
        const t = asObj(tRaw)
        const amtRule = asObj(t?.["amount"])
        if (t === undefined || amtRule === undefined) continue
        assertSupportedKeys(t, SUPPORTED_TRANSFER_KEYS, `action transfer ${actionId}`)
        const from = validateIdent(asStr(t["from"]) ?? "", "transfer from")
        const to = validateIdent(asStr(t["to"]) ?? "", "transfer to")
        const prop = validateIdent(asStr(t["property"]) ?? "", "transfer property")
        syntheticTransferWrites.add(`${from}.${prop}`)
        syntheticTransferWrites.add(`${to}.${prop}`)
        transfers.push({
          ledger: validateIdent(stripNamespace(asStr(t["ledger"]) ?? "", namespace), "transfer ledger"),
          from,
          to,
          amount: decodeRuleExpr(amtRule, "action"),
          span: ZERO_SPAN,
        })
      }

      const sets: WriteNode[] = []
      for (const wRaw of asArr(act["writes"])) {
        const w = asObj(wRaw)
        const rule = asObj(w?.["rule"])
        if (w === undefined || rule === undefined) continue
        assertSupportedKeys(w, SUPPORTED_WRITE_KEYS, `action write ${actionId}`)
        const binding = validateIdent(asStr(w["binding"]) ?? "", "write binding")
        const property = validateIdent(asStr(w["property"]) ?? "", "write property")
        if (syntheticTransferWrites.has(`${binding}.${property}`)) continue
        sets.push({
          binding,
          property,
          value: decodeRuleExpr(rule, "action"),
          span: ZERO_SPAN,
        })
      }

      for (const lwRaw of asArr(act["linkWrites"])) {
        const lw = asObj(lwRaw)
        if (lw === undefined) continue
        assertSupportedKeys(lw, SUPPORTED_LINK_WRITE_KEYS, `action linkWrite ${actionId}`)
        const binding = validateIdent(asStr(lw["alias"]) ?? asStr(lw["binding"]) ?? "", "link write binding")
        const link = validateIdent(asStr(lw["link"]) ?? "", "link write name")
        const target = validateIdent(asStr(lw["targetBinding"]) ?? "", "link write target")
        sets.push({
          binding,
          property: link,
          value: { kind: "ident", name: target, span: ZERO_SPAN },
          span: ZERO_SPAN,
        })
      }

      const timers: TimerNode[] = asArr(act["timers"]).map((tmRaw) => {
        const tm = asObj(tmRaw)
        if (tm !== undefined) {
          assertSupportedKeys(tm, SUPPORTED_TIMER_KEYS, `action timer ${actionId}`)
        }
        return {
          id: validateIdent(asStr(tm?.["id"]) ?? "", "timer id"),
          after: asStr(tm?.["after"]) ?? "",
          action: validateIdent(stripNamespace(asStr(tm?.["action"]) ?? "", namespace), "timer action"),
          span: ZERO_SPAN,
        }
      })

      const commands: CommandNode[] = asArr(act["commands"]).map((cRaw) => {
        const c = asObj(cRaw)
        if (c !== undefined) {
          assertSupportedKeys(c, SUPPORTED_COMMAND_KEYS, `action command ${actionId}`)
        }
        const fieldsObj = asObj(c?.["fields"]) ?? {}
        return {
          connector: validateDotted(asStr(c?.["connector"]) ?? "", "command connector"),
          operation: validateIdent(asStr(c?.["operation"]) ?? "", "command operation"),
          doctype: validateIdent(asStr(c?.["doctype"]) ?? "", "command doctype"),
          fields: Object.entries(fieldsObj).map(([key, val]) => ({
            key: validateIdent(key, "command field"),
            value: validateDotted(String(val), "command value"),
            span: ZERO_SPAN,
          })),
          span: ZERO_SPAN,
        }
      })

      actions.push({
        kind: "action",
        name: actionId,
        ...(actAccess !== undefined && actAccess !== domain.access
          ? { access: validateDotted(actAccess, "action access") }
          : {}),
        confidentialOutcome,
        bindings,
        ownedRows,
        inputs,
        requires,
        sets,
        transfers,
        timers,
        commands,
        ...(acceptReceipt !== undefined ? { acceptReceipt } : {}),
        span: ZERO_SPAN,
      })
    }

    const acc = asObj(ext["access"])
    if (acc !== undefined && asBool(ext["declared"]) === true) {
      assertSupportedKeys(acc, SUPPORTED_ACCESS_KEYS, `access ${String(acc["policyId"] ?? "")}`)
      const id = validateIdent(stripNamespace(asStr(acc["policyId"]) ?? "", namespace), "policy id")
      const roleSet = new Set<string>(asArr(acc["roles"]).map((r) => validateIdent(String(r), "role")))
      const revealObj = asObj(acc["reveal"]) ?? {}
      const declassifyObj = asObj(acc["declassify"]) ?? {}
      const grantsObj = asObj(acc["grants"]) ?? {}
      const orderedRoles: string[] = [...roleSet]
      for (const r of [...Object.keys(grantsObj), ...Object.keys(revealObj), ...Object.keys(declassifyObj)]) {
        const role = validateIdent(r, "role")
        if (!orderedRoles.includes(role)) orderedRoles.push(role)
      }
      const roles: RoleGrantNode[] = orderedRoles.map((role) => {
        const hasGrantsKey = Object.prototype.hasOwnProperty.call(grantsObj, role)
        const hasRevealKey = Object.prototype.hasOwnProperty.call(revealObj, role)
        const hasDeclassifyKey = Object.prototype.hasOwnProperty.call(declassifyObj, role)
        const reveal = asArr(revealObj[role]).map((m) => validateDotted(String(m), "reveal marking"))
        const declassify = asArr(declassifyObj[role]).map((m) => validateDotted(String(m), "declassify marking"))
        const explicitRun = asArr(grantsObj[role]).map((a) => {
          const raw = String(a)
          if (raw === "all" || !raw.includes(".")) {
            throw new Error(`cannot print IR policy '${id}': unqualified action grant '${raw}' for role '${role}'`)
          }
          const stripped = stripNamespace(raw, namespace)
          const kept = stripped === "all" ? raw : stripped
          return validateDotted(kept, "granted action")
        })
        if (hasGrantsKey && explicitRun.length === 0) {
          throw new Error(`cannot print IR policy '${id}': empty grants list for role '${role}' cannot be represented without widening permissions`)
        }
        if (hasRevealKey && reveal.length === 0) {
          throw new Error(`cannot print IR policy '${id}': empty reveal list for role '${role}' cannot be represented without widening permissions`)
        }
        if (hasDeclassifyKey && declassify.length === 0) {
          throw new Error(`cannot print IR policy '${id}': empty declassify list for role '${role}' cannot be represented without widening permissions`)
        }
        if (roleSet.has(role) && explicitRun.length > 0) {
          throw new Error(`cannot print IR policy '${id}': role '${role}' combines both wildcard roles[] and explicit grants[]`)
        }
        return { role, runAll: roleSet.has(role), run: explicitRun, reveal, declassify, span: ZERO_SPAN }
      })
      permissions.push({ kind: "permissions", id, roles, span: ZERO_SPAN })
    }
  }

  const declarations: TopLevelDecl[] = []
  if (refusals.length > 0) {
    declarations.push({ kind: "refusals", entries: refusals, span: ZERO_SPAN })
  }
  declarations.push(...objects, ...actions, ...views, ...permissions)

  const file: NornFile = {
    file: "<ir>",
    domain,
    declarations,
    span: ZERO_SPAN,
  }
  return formatAst(file)
}
