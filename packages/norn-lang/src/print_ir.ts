import { MAX_VIEW_LIMIT } from "./ast.ts"
import type {
  ActionBindingNode,
  ActionInputNode,
  ActionNode,
  ActionOwnedRowNode,
  ActionReversesNode,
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
  ReversibleNode,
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
import { canonicalJson } from "./hash.ts"
import { RESERVED_EXPR_WORDS, RESERVED_VARIANTS } from "./lexer.ts"
import type { Span } from "./span.ts"

const ZERO_SPAN: Span = { file: "<ir>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 }
const IDENT_RE = /^[A-Za-z_][A-Za-z0-9_]*$/
const DOTTED_RE = /^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*$/
const MAX_DECIMAL_SCALE = 18
const DEFAULT_COUNT_HI = 1_000_000
const MAX_SAFE_REV = 9_007_199_254_740_991
const NON_BLANK_TEXT_PATTERN = "[^\\s\\u0085\\u00A0\\u1680\\u2000-\\u200A\\u2028\\u2029\\u202F\\u205F\\u3000]"

const SUPPORTED_ENTITY_EXT_KEYS: ReadonlySet<string> = new Set([
  "object",
  "ledgers",
  "noOverlap",
  "laws",
  "views",
  "derivedAggregates",
  "reversal",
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
  "through",
  "links",
  "ownedRows",
  "unique",
  "lifecycle",
  "consumption",
  "immutable",
  "markings",
  "scope",
  "timezone",
  "version",
])

const SUPPORTED_PROP_KEYS: ReadonlySet<string> = new Set([
  "type",
  "markings",
  "nonBlank",
  "createOnly",
  "snapshot",
])

const SUPPORTED_LINK_FIELD_PATH_KEYS: ReadonlySet<string> = new Set([
  "hops",
  "property",
])

const SUPPORTED_THROUGH_KEYS: ReadonlySet<string> = new Set([
  "path",
  "type",
])

const SUPPORTED_DERIVED_AGG_KEYS: ReadonlySet<string> = new Set([
  "parent",
  "property",
  "from",
  "via",
  "op",
  "filter",
])

const SUPPORTED_DERIVED_COUNT_OP_KEYS: ReadonlySet<string> = new Set(["kind"])
const SUPPORTED_DERIVED_SUM_OP_KEYS: ReadonlySet<string> = new Set(["kind", "field", "negateWhen"])

const SUPPORTED_REVERSAL_KEYS: ReadonlySet<string> = new Set([
  "event",
  "link",
  "reversedProperty",
  "isReversalProperty",
  "order",
  "chain",
])

const SUPPORTED_REVERSAL_CHAIN_KEYS: ReadonlySet<string> = new Set([
  "parent",
  "parentLink",
  "previousLink",
  "latestLink",
  "revisionProperty",
])

const SUPPORTED_ACTION_REVERSES_KEYS: ReadonlySet<string> = new Set([
  "target",
  "produced",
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
  "reverses",
])

const SUPPORTED_CONTRACT_KEYS: ReadonlySet<string> = new Set([
  "actionId",
  "actionVersion",
  "bindings",
])

const SUPPORTED_VIEW_KEYS: ReadonlySet<string> = new Set([
  "viewId",
  "from",
  "joins",
  "access",
  "filter",
  "groupBy",
  "select",
  "orderBy",
  "defaultLimit",
  "maxLimit",
])

const SUPPORTED_VIEW_JOIN_KEYS: ReadonlySet<string> = new Set([
  "hops",
  "target",
])

const SUPPORTED_READ_PATH_KEYS: ReadonlySet<string> = new Set([
  "alias",
  "hops",
  "property",
])

const SUPPORTED_VIEW_PATH_KEYS: ReadonlySet<string> = new Set([
  "hops",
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
  "rule",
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
  "partitionBy",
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
  "immutable",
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
  readonly nonBlank?: boolean
}

function toSnakeCase(name: string): string {
  let out = ""
  for (let i = 0; i < name.length; i++) {
    const ch = name[i]!
    if (ch >= "A" && ch <= "Z") {
      if (i > 0) out += "_"
      out += ch.toLowerCase()
    } else {
      out += ch
    }
  }
  return out
}

function localNameOf(fqn: string): string {
  const idx = fqn.lastIndexOf(".")
  return idx >= 0 ? fqn.slice(idx + 1) : fqn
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
  if (meta?.nonBlank === true && kind !== "text" && kind !== "option") {
    throw new Error(`cannot print IR nonBlank constraint on non-text type '${String(kind)}'`)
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
    let currPath: string | undefined
    if (currSrc !== undefined) {
      assertSupportedKeys(currSrc, SUPPORTED_TYPE_CURRENCY_KEYS, "decimal currencySource")
      const currLinks = asArr(currSrc["links"]).map((l) => validateIdent(String(l), "currencySource link"))
      const currProp = asStr(currSrc["property"])
      if (currProp !== undefined) {
        currPath = [...currLinks, validateIdent(currProp, "currencySource property")].join(".")
      }
    }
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
    if (scale === 0 && unit === undefined && currPath === undefined && addKind === undefined) {
      throw new Error("cannot print IR scale-0 decimal without unit, currencySource, or additivity without reparsing as int")
    }
    return {
      kind: "decimal",
      scale,
      lo,
      hi,
      ...(unit !== undefined ? { unit } : {}),
      ...(currPath !== undefined ? { currencySource: currPath } : {}),
      ...(addKind !== undefined ? { additivity: addKind } : {}),
      span: ZERO_SPAN,
    }
  }
  if (kind === "text") {
    return {
      kind: "text",
      maxBytes: asNum(obj["maxBytes"]) ?? 256,
      ...(meta?.nonBlank === true ? { nonBlank: true } : {}),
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
  const req = asBool(c?.["required"]) === true
  if (to === "many") return req ? "oneOrMore" : "many"
  return req ? "one" : "optional"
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

const SUPPORTED_POLICY_PAYLOAD_KEYS: ReadonlySet<string> = new Set([
  "accessVersion",
  "policyId",
  "rules",
  "extensions",
])

const SUPPORTED_POLICY_PAYLOAD_EXT_KEYS: ReadonlySet<string> = new Set([
  "norn.v2/1.0.0",
])

const SUPPORTED_POLICY_RULE_KEYS: ReadonlySet<string> = new Set([
  "ruleId",
  "actions",
  "resourceType",
  "scope",
  "allOf",
])

const SUPPORTED_POLICY_SCOPE_KEYS: ReadonlySet<string> = new Set([
  "dimensions",
])

const BARE_LITERAL_OR_ALIAS_WORDS: ReadonlySet<string> = new Set([
  "row",
  "self",
  "none",
  "true",
  "false",
  "declassify",
])

interface DecodedSlot {
  readonly expr: ExprNode
  readonly isEnumConst: boolean
  readonly isReadField?: boolean
  readonly readHopsCount?: number
}

function decodeConst(val: unknown): DecodedSlot {
  const obj = asObj(val)
  const kind = asStr(obj?.["kind"])
  if (kind === "bool") return { expr: { kind: "bool", value: Boolean(obj?.["value"]), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "none") return { expr: { kind: "none", span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "int") return { expr: { kind: "int", value: String(obj?.["value"] ?? 0), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "decimal") return { expr: { kind: "decimal", value: String(obj?.["value"] ?? "0"), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "text") return { expr: { kind: "string", value: String(obj?.["value"] ?? ""), span: ZERO_SPAN }, isEnumConst: false }
  if (kind === "enum") {
    const v = validateIdent(String(obj?.["value"] ?? ""), "enum constant", true)
    return { expr: { kind: "ident", name: v, span: ZERO_SPAN }, isEnumConst: true }
  }
  throw new Error(`unsupported IR const kind '${String(kind)}'`)
}

function buildReadExpr(
  alias: string,
  hops: readonly string[],
  prop: string,
  mode: "action" | "view" | "law" | "aggregate",
): ExprNode {
  if (mode === "view") {
    if (alias !== "r") {
      throw new Error(`cannot print IR view filter with non-canonical alias '${alias}'`)
    }
    const segs = [...hops, prop]
    const head = segs[0]!
    if (
      head === "none" ||
      head === "true" ||
      head === "false" ||
      head === "declassify" ||
      RESERVED_EXPR_WORDS.has(head)
    ) {
      throw new Error(
        `cannot print IR view filter with bare property '${head}' that collides with a literal or keyword`,
      )
    }
    let expr: ExprNode = { kind: "ident", name: head, span: ZERO_SPAN }
    for (let i = 1; i < segs.length; i++) {
      expr = { kind: "field", object: expr, property: segs[i]!, span: ZERO_SPAN }
    }
    return expr
  }
  if (mode === "aggregate") {
    if (hops.length > 0) {
      throw new Error("cannot print IR derived aggregate predicate with link hops")
    }
    if (alias === "row" && !BARE_LITERAL_OR_ALIAS_WORDS.has(prop) && !RESERVED_EXPR_WORDS.has(prop)) {
      return { kind: "ident", name: prop, span: ZERO_SPAN }
    }
    return {
      kind: "field",
      object: { kind: "ident", name: alias, span: ZERO_SPAN },
      property: prop,
      span: ZERO_SPAN,
    }
  }
  let expr: ExprNode = { kind: "ident", name: alias, span: ZERO_SPAN }
  for (const h of hops) {
    expr = { kind: "field", object: expr, property: h, span: ZERO_SPAN }
  }
  return { kind: "field", object: expr, property: prop, span: ZERO_SPAN }
}

function decodeCoreProgram(
  program: JsonObj | undefined,
  mode: "action" | "view" | "law" | "aggregate",
  referencedViewHops?: Set<string>,
): ExprNode {
  if (program === undefined) {
    throw new Error("missing IR core program")
  }
  const programParams = asArr(program["params"]).map((p) => asStr(asObj(p)?.["name"]) ?? "")
  const tables = asArr(program["tables"])
  if (tables.length > 0) {
    throw new Error("cannot print IR core program with match tables")
  }
  const body = asObj(program["body"])
  const lets = asArr(body?.["lets"])
  const resultId = asNum(body?.["result"])
  const values = new Map<number, DecodedSlot>()
  let aggAlias: string | undefined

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
      const hops = asArr(path["hops"]).map((h) => validateIdent(String(h), "read hop"))
      const prop = validateIdent(asStr(path["property"]) ?? "", "read property")
      if (mode === "aggregate") {
        if (aggAlias === undefined) {
          aggAlias = alias
        } else if (aggAlias !== alias) {
          throw new Error(`cannot print IR derived aggregate predicate with mixed aliases '${aggAlias}' and '${alias}'`)
        }
      }
      if (mode === "view" && referencedViewHops !== undefined && hops.length > 0) {
        referencedViewHops.add(hops.join("."))
      }
      values.set(id, {
        expr: buildReadExpr(alias, hops, prop, mode),
        isEnumConst: false,
        isReadField: true,
        readHopsCount: hops.length,
      })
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
      const hops = asArr(path["hops"]).map((h) => validateIdent(String(h), "exists hop"))
      const prop = validateIdent(asStr(path["property"]) ?? "", "exists property")
      if (mode === "aggregate") {
        throw new Error("cannot print IR exists op inside derived aggregate predicate without hash drift")
      }
      if (mode === "law" && hops.length === 0) {
        throw new Error("cannot print IR single-hop exists op inside object law without hash drift")
      }
      if (mode === "view") {
        throw new Error("cannot print IR exists op inside view filter without hash drift")
      }
      values.set(id, {
        expr: {
          kind: "isPresent",
          target: buildReadExpr(alias, hops, prop, mode),
          present: true,
          span: ZERO_SPAN,
        },
        isEnumConst: false,
      })
    } else if (kind === "intervals-overlap") {
      const aStart = values.get(asNum(op["aStart"]) ?? -1)
      const aEnd = values.get(asNum(op["aEnd"]) ?? -1)
      const bStart = values.get(asNum(op["bStart"]) ?? -1)
      const bEnd = values.get(asNum(op["bEnd"]) ?? -1)
      if (aStart === undefined || aEnd === undefined || bStart === undefined || bEnd === undefined) {
        throw new Error("missing IR intervals-overlap operands")
      }
      values.set(id, {
        expr: {
          kind: "call",
          name: "intervals_overlap",
          args: [aStart.expr, aEnd.expr, bStart.expr, bEnd.expr],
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
        if (
          argSlot.isReadField === true &&
          (mode === "action" || (mode === "law" && (argSlot.readHopsCount ?? 0) >= 1))
        ) {
          throw new Error("cannot print IR is-some over field path without rewriting to exists")
        }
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

function decodeRuleExpr(
  rule: JsonObj,
  mode: "action" | "view" | "law",
  referencedViewHops?: Set<string>,
): ExprNode {
  return decodeCoreProgram(asObj(rule["program"]), mode, referencedViewHops)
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

interface IndexedObjectInfo {
  readonly fqn: string
  readonly markings: readonly string[]
  readonly properties: Readonly<Record<string, JsonObj>>
  readonly links: Readonly<Record<string, JsonObj>>
  readonly through: Readonly<Record<string, JsonObj>>
}

interface ExpectedParentChain {
  readonly eventFqn: string
  readonly latestLink: string
  readonly revisionProperty: string
  readonly eventMarkings: readonly string[]
}

function sameStringArray(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false
  }
  return true
}

function parseLinkFieldPath(raw: unknown, label: string): { readonly hops: readonly string[]; readonly property: string } {
  const obj = asObj(raw)
  if (obj === undefined) {
    throw new Error(`cannot print IR ${label}: expected link field path object`)
  }
  assertSupportedKeys(obj, SUPPORTED_LINK_FIELD_PATH_KEYS, label)
  const hops = asArr(obj["hops"]).map((h) => validateIdent(String(h), `${label} hop`))
  if (hops.length < 1 || hops.length > 8) {
    throw new Error(`cannot print IR ${label}: link path must contain 1 to 8 hops`)
  }
  const property = validateIdent(asStr(obj["property"]) ?? "", `${label} property`)
  return { hops, property }
}

function assertExactSynthesizedBoolProp(
  propsObj: Readonly<Record<string, unknown>>,
  propName: string,
  label: string,
): void {
  const pObj = asObj(propsObj[propName])
  if (pObj === undefined) {
    throw new Error(`cannot print IR ${label}: missing synthesized reversible property '${propName}'`)
  }
  assertSupportedKeys(pObj, SUPPORTED_PROP_KEYS, `${label}.${propName}`)
  const pTy = asObj(pObj["type"])
  if (
    pTy === undefined ||
    asStr(pTy["kind"]) !== "bool" ||
    Object.keys(pTy).length !== 1 ||
    asArr(pObj["markings"]).length !== 0 ||
    asBool(pObj["createOnly"]) === true ||
    asBool(pObj["nonBlank"]) === true ||
    pObj["snapshot"] !== undefined
  ) {
    throw new Error(`cannot print IR ${label}: synthesized reversible property '${propName}' does not match compiler shape`)
  }
}

function assertExactSynthesizedLink(
  linksObj: Readonly<Record<string, unknown>>,
  linkName: string,
  expectedTarget: string,
  expectedFrom: "one" | "many",
  expectedTo: "one" | "many",
  expectedRequired: boolean,
  label: string,
): void {
  const lObj = asObj(linksObj[linkName])
  if (lObj === undefined) {
    throw new Error(`cannot print IR ${label}: missing synthesized reversible link '${linkName}'`)
  }
  assertSupportedKeys(lObj, SUPPORTED_LINK_KEYS, `${label}.${linkName}`)
  const card = asObj(lObj["cardinality"])
  const actualRequired = asBool(card?.["required"]) === true
  if (
    asStr(lObj["target"]) !== expectedTarget ||
    card === undefined ||
    asStr(card["from"]) !== expectedFrom ||
    asStr(card["to"]) !== expectedTo ||
    actualRequired !== expectedRequired
  ) {
    throw new Error(`cannot print IR ${label}: synthesized reversible link '${linkName}' does not match compiler shape`)
  }
}

function assertExactSynthesizedRevisionProp(
  propsObj: Readonly<Record<string, unknown>>,
  propName: string,
  expectedMarkings: readonly string[],
  label: string,
): void {
  const pObj = asObj(propsObj[propName])
  if (pObj === undefined) {
    throw new Error(`cannot print IR ${label}: missing synthesized revision property '${propName}'`)
  }
  assertSupportedKeys(pObj, SUPPORTED_PROP_KEYS, `${label}.${propName}`)
  const pTy = asObj(pObj["type"])
  const actualMarkings = asArr(pObj["markings"]).map((m) => String(m))
  if (
    pTy === undefined ||
    asStr(pTy["kind"]) !== "int" ||
    String(pTy["lo"] ?? "") !== "0" ||
    String(pTy["hi"] ?? "") !== String(MAX_SAFE_REV) ||
    Object.keys(pTy).length !== 3 ||
    !sameStringArray(actualMarkings, expectedMarkings) ||
    asBool(pObj["createOnly"]) === true ||
    asBool(pObj["nonBlank"]) === true ||
    pObj["snapshot"] !== undefined
  ) {
    throw new Error(`cannot print IR ${label}: synthesized revision property '${propName}' does not match compiler shape`)
  }
}

function resolveSnapshotInheritedMarkings(
  objectByFqn: ReadonlyMap<string, IndexedObjectInfo>,
  startFqn: string,
  hops: readonly string[],
  property: string,
): readonly string[] | null {
  const hopMarkings: string[] = []
  let cur = objectByFqn.get(startFqn)
  if (cur === undefined) return null
  for (const hop of hops) {
    const link = cur.links[hop]
    const targetFqn = asStr(link?.["target"])
    if (targetFqn === undefined) return null
    cur = objectByFqn.get(targetFqn)
    if (cur === undefined) return null
    for (const m of cur.markings) {
      if (!hopMarkings.includes(m)) hopMarkings.push(m)
    }
  }
  const leafProp = cur.properties[property]
  if (leafProp === undefined) return null
  for (const m of asArr(leafProp["markings"]).map((x) => String(x))) {
    if (!hopMarkings.includes(m)) hopMarkings.push(m)
  }
  return hopMarkings
}

function isExactSynthesizedSnapshotWrite(
  actionId: string,
  rule: JsonObj,
  binding: string,
  property: string,
  snap: { readonly hops: readonly string[]; readonly property: string },
  propType: JsonObj | undefined,
  linkWriteTargetByAliasLink: ReadonlyMap<string, string>,
  bindingFqn: ReadonlyMap<string, string>,
  actionSliceByAlias: ReadonlyMap<string, JsonObj>,
): boolean {
  if (propType === undefined) return false
  const firstHop = snap.hops[0]!
  const restHops = snap.hops.slice(1)
  const targetAlias = linkWriteTargetByAliasLink.get(`${binding}.${firstHop}`)

  if (targetAlias !== undefined) {
    const targetFqn = bindingFqn.get(targetAlias)
    if (targetFqn === undefined) return false
    const sliceEntry = actionSliceByAlias.get(targetAlias) ?? {
      key: "triggerObject",
      name: targetAlias,
      objectType: targetFqn,
    }
    const sliceKeys = Object.keys(sliceEntry)
    if (
      sliceKeys.length !== 3 ||
      asStr(sliceEntry["name"]) !== targetAlias ||
      asStr(sliceEntry["objectType"]) !== targetFqn
    ) {
      return false
    }
    const rawKey = sliceEntry["key"]
    if (rawKey !== "triggerObject") {
      const keyObj = asObj(rawKey)
      const linkObj = asObj(keyObj?.["link"])
      if (
        keyObj === undefined ||
        Object.keys(keyObj).length !== 1 ||
        linkObj === undefined ||
        Object.keys(linkObj).length !== 2 ||
        asStr(linkObj["from"]) === undefined ||
        asStr(linkObj["link"]) === undefined
      ) {
        return false
      }
    }
    const expectedPath: JsonObj =
      restHops.length > 0
        ? { alias: targetAlias, hops: [...restHops], property: snap.property }
        : { alias: targetAlias, property: snap.property }
    const expectedRule: JsonObj = {
      ruleId: `${actionId}.write.${binding}.${property}`,
      ruleVersion: "3",
      params: {},
      output: propType,
      slice: [sliceEntry],
      program: {
        params: [],
        body: {
          lets: [{ id: 0, ty: propType, op: { kind: "read", path: expectedPath } }],
          result: 0,
        },
      },
    }
    return canonicalJson(rule) === canonicalJson(expectedRule)
  }

  if (asStr(propType["kind"]) !== "option") return false
  const expectedRule: JsonObj = {
    ruleId: `${actionId}.write.${binding}.${property}`,
    ruleVersion: "3",
    params: {},
    output: propType,
    program: {
      params: [],
      body: {
        lets: [{ id: 0, ty: propType, op: { kind: "const", value: { kind: "none" } } }],
        result: 0,
      },
    },
  }
  return canonicalJson(rule) === canonicalJson(expectedRule)
}

interface IndexedActionInfo {
  readonly actionId: string
  readonly access: string
  readonly global: boolean
  readonly primaryResourceType?: string
  readonly touchedTypes: readonly string[]
}

function namespaceOfFqn(fqn: string): string {
  const idx = fqn.lastIndexOf(".")
  return idx >= 0 ? fqn.slice(0, idx) : fqn
}

function expectedPolicyDimensions(domainScope: readonly string[]): readonly string[] {
  const ordered: readonly (readonly [string, string])[] = [
    ["org", "org"],
    ["tenant", "tenant"],
    ["workspace", "workspace"],
    ["environment", "environment"],
    ["business_unit", "businessUnit"],
  ]
  const present = new Set<string>(["org", "environment", ...domainScope])
  const out: string[] = []
  for (const [key, dim] of ordered) {
    if (present.has(key)) out.push(dim)
  }
  return out
}

function canonicalRuleSignature(rule: {
  readonly ruleId: string
  readonly actions: readonly string[]
  readonly resourceType: string
  readonly dimensions: readonly string[]
  readonly roles: readonly string[]
  readonly markings?: readonly string[]
}): string {
  return JSON.stringify({
    ruleId: rule.ruleId,
    actions: rule.actions,
    resourceType: rule.resourceType,
    dimensions: rule.dimensions,
    roles: rule.roles,
    ...(rule.markings !== undefined ? { markings: rule.markings } : {}),
  })
}

function verifyPolicyPayloadRules(
  artifactId: string,
  policyId: string,
  payload: JsonObj | undefined,
  acc: JsonObj | undefined,
  declared: boolean,
  domainScope: readonly string[],
  objectByFqn: ReadonlyMap<string, IndexedObjectInfo>,
  actionsById: ReadonlyMap<string, IndexedActionInfo>,
  timerTargets: ReadonlySet<string>,
): void {
  if (payload !== undefined) {
    assertSupportedKeys(payload, SUPPORTED_POLICY_PAYLOAD_KEYS, `policy payload ${artifactId}`)
    if (payload["extensions"] !== undefined) {
      const payloadExts = asObj(payload["extensions"])
      if (payloadExts === undefined) {
        throw new Error(`cannot print IR policy '${artifactId}': payload.extensions must be an object`)
      }
      assertSupportedKeys(payloadExts, SUPPORTED_POLICY_PAYLOAD_EXT_KEYS, `policy payload.extensions ${artifactId}`)
    }
    if (payload["accessVersion"] !== undefined && payload["accessVersion"] !== "0.1") {
      throw new Error(
        `cannot print IR policy '${artifactId}': unsupported accessVersion '${String(payload["accessVersion"])}'`,
      )
    }
    const payloadPolicyId = asStr(payload["policyId"])
    if (payloadPolicyId !== undefined && acc !== undefined && payloadPolicyId !== asStr(acc["policyId"])) {
      throw new Error(
        `cannot print IR policy '${artifactId}': payload.policyId '${payloadPolicyId}' disagrees with X.access.policyId`,
      )
    }
  }
  if (payload === undefined || payload["rules"] === undefined) {
    if (declared && acc !== undefined) {
      throw new Error(`cannot print IR policy '${artifactId}': missing required payload.rules`)
    }
    return
  }
  if (!Array.isArray(payload["rules"])) {
    throw new Error(`cannot print IR policy '${artifactId}': payload.rules must be an array`)
  }
  const rules = payload["rules"] as readonly unknown[]
  if (!declared || acc === undefined) {
    if (rules.length > 0) {
      throw new Error(
        `cannot print IR policy '${artifactId}': undeclared policy contains ${rules.length} payload rules that would be silently dropped`,
      )
    }
    return
  }

  const wildcardRoles = asArr(acc["roles"]).map((r) => String(r))
  const grantsObj = asObj(acc["grants"]) ?? {}
  const revealObj = asObj(acc["reveal"]) ?? {}
  const declassifyObj = asObj(acc["declassify"]) ?? {}
  const expectedDims = expectedPolicyDimensions(domainScope)

  const readSingleKeyArray = (obj: JsonObj, outerKey: string, innerKey: string): readonly string[] | null => {
    const keys = Object.keys(obj)
    if (keys.length !== 1 || keys[0] !== outerKey) return null
    const inner = asObj(obj[outerKey])
    if (inner === undefined) return null
    const iKeys = Object.keys(inner)
    if (iKeys.length !== 1 || iKeys[0] !== innerKey) return null
    if (!Array.isArray(inner[innerKey])) return null
    return (inner[innerKey] as readonly unknown[]).map((x) => String(x))
  }

  const actualSigs: string[] = []
  for (const ruleRaw of rules) {
    const rule = asObj(ruleRaw)
    if (rule === undefined) {
      throw new Error(`cannot print IR policy '${artifactId}': invalid rule entry in payload.rules`)
    }
    assertSupportedKeys(rule, SUPPORTED_POLICY_RULE_KEYS, `policy rule ${artifactId}`)
    const ruleId = asStr(rule["ruleId"])
    if (ruleId === undefined) {
      throw new Error(`cannot print IR policy '${artifactId}': rule missing ruleId`)
    }
    const resourceType = asStr(rule["resourceType"]) ?? ""
    if (resourceType === "norn.Connector") {
      throw new Error(
        `cannot print IR policy '${artifactId}': connector-duty rule targeting 'norn.Connector' is unsupported without semantic loss`,
      )
    }
    if (!Array.isArray(rule["actions"])) {
      throw new Error(`cannot print IR policy '${artifactId}': rule '${ruleId}' missing actions array`)
    }
    const ruleActions = (rule["actions"] as readonly unknown[]).map((x) => String(x))
    for (const a of ruleActions) {
      if (a.startsWith("norn.serve:") || a.startsWith("norn.settle:")) {
        throw new Error(
          `cannot print IR policy '${artifactId}': connector-duty action '${a}' is unsupported without semantic loss`,
        )
      }
    }
    if (ruleActions.length !== 1) {
      throw new Error(
        `cannot print IR policy '${artifactId}': rule '${ruleId}' has unsupported multi-action list`,
      )
    }
    const actName = ruleActions[0]!
    if (
      actName.startsWith("norn.") &&
      actName !== "norn.read" &&
      actName !== "norn.reveal" &&
      actName !== "norn.declassify"
    ) {
      throw new Error(
        `cannot print IR policy '${artifactId}': unsupported system policy action '${actName}' would be silently dropped`,
      )
    }
    if (!actName.startsWith("norn.") && !actionsById.has(actName)) {
      throw new Error(
        `cannot print IR policy '${artifactId}': payload rule references undeclared action '${actName}' that would be silently dropped`,
      )
    }
    const scopeObj = asObj(rule["scope"])
    if (scopeObj === undefined) {
      throw new Error(`cannot print IR policy '${artifactId}': rule '${ruleId}' missing scope object`)
    }
    assertSupportedKeys(scopeObj, SUPPORTED_POLICY_SCOPE_KEYS, `policy rule scope ${artifactId}.${ruleId}`)
    if (!Array.isArray(scopeObj["dimensions"])) {
      throw new Error(`cannot print IR policy '${artifactId}': rule '${ruleId}' missing scope.dimensions array`)
    }
    const dims = (scopeObj["dimensions"] as readonly unknown[]).map((x) => String(x))
    if (!Array.isArray(rule["allOf"])) {
      throw new Error(`cannot print IR policy '${artifactId}': rule '${ruleId}' missing allOf array`)
    }
    const allOf = rule["allOf"] as readonly unknown[]
    if (actName === "norn.reveal" || actName === "norn.declassify") {
      if (resourceType !== "norn.Marking" || allOf.length !== 2) {
        throw new Error(
          `cannot print IR policy '${artifactId}': marking rule '${ruleId}' has unsupported shape`,
        )
      }
      const c0 = asObj(allOf[0])
      const c1 = asObj(allOf[1])
      const roles = c0 !== undefined ? readSingleKeyArray(c0, "role", "anyOf") : null
      const markings = c1 !== undefined ? readSingleKeyArray(c1, "marking", "anyOf") : null
      if (roles === null || markings === null || roles.length !== 1) {
        throw new Error(
          `cannot print IR policy '${artifactId}': marking rule '${ruleId}' contains unsupported conditions`,
        )
      }
      actualSigs.push(
        canonicalRuleSignature({
          ruleId,
          actions: ruleActions,
          resourceType,
          dimensions: dims,
          roles,
          markings,
        }),
      )
    } else {
      if (allOf.length !== 1) {
        throw new Error(
          `cannot print IR policy '${artifactId}': rule '${ruleId}' contains extra conditions that X.access cannot reproduce`,
        )
      }
      const c0 = asObj(allOf[0])
      const roles = c0 !== undefined ? readSingleKeyArray(c0, "role", "anyOf") : null
      if (roles === null) {
        throw new Error(
          `cannot print IR policy '${artifactId}': rule '${ruleId}' contains unsupported conditions`,
        )
      }
      actualSigs.push(
        canonicalRuleSignature({
          ruleId,
          actions: ruleActions,
          resourceType,
          dimensions: dims,
          roles,
        }),
      )
    }
  }

  const expectedSigs: string[] = []
  const grantedByAction = new Map<string, Set<string>>()
  for (const actInfo of actionsById.values()) {
    if (actInfo.access === policyId) {
      let set = grantedByAction.get(actInfo.actionId)
      if (set === undefined) {
        set = new Set<string>()
        grantedByAction.set(actInfo.actionId, set)
      }
      if (!actInfo.global) {
        for (const r of wildcardRoles) set.add(r)
        if (timerTargets.has(actInfo.actionId)) set.add("norn.timer")
      }
    }
  }
  for (const [role, acts] of Object.entries(grantsObj)) {
    for (const actId of asArr(acts).map((x) => String(x))) {
      let set = grantedByAction.get(actId)
      if (set === undefined) {
        set = new Set<string>()
        grantedByAction.set(actId, set)
      }
      set.add(role)
    }
  }
  for (const actId of [...grantedByAction.keys()].sort()) {
    const roles = grantedByAction.get(actId)!
    if (roles.size === 0) continue
    const actInfo = actionsById.get(actId)
    if (actInfo === undefined) {
      throw new Error(
        `cannot print IR policy '${artifactId}': X.access grants undeclared action '${actId}'`,
      )
    }
    if (actInfo.primaryResourceType === undefined) continue
    expectedSigs.push(
      canonicalRuleSignature({
        ruleId: localNameOf(actId),
        actions: [actId],
        resourceType: actInfo.primaryResourceType,
        dimensions: expectedDims,
        roles: [...roles].sort(),
      }),
    )
  }

  const policyNs = namespaceOfFqn(policyId)
  const baseReadRoles = new Set<string>(wildcardRoles)
  for (const [role, markings] of Object.entries(revealObj)) {
    if (asArr(markings).length > 0) baseReadRoles.add(role)
  }
  const readRolesByObj = new Map<string, Set<string>>()
  for (const objFqn of objectByFqn.keys()) {
    if (namespaceOfFqn(objFqn) === policyNs) {
      readRolesByObj.set(objFqn, new Set<string>(baseReadRoles))
    }
  }
  for (const [role, acts] of Object.entries(grantsObj)) {
    for (const actId of asArr(acts).map((x) => String(x))) {
      const actInfo = actionsById.get(actId)
      if (actInfo === undefined) continue
      for (const ty of actInfo.touchedTypes) {
        const set = readRolesByObj.get(ty)
        if (set !== undefined) set.add(role)
      }
    }
  }
  for (const actInfo of actionsById.values()) {
    if (actInfo.access === policyId && timerTargets.has(actInfo.actionId)) {
      for (const ty of actInfo.touchedTypes) {
        const set = readRolesByObj.get(ty)
        if (set !== undefined) set.add("norn.timer")
      }
    }
  }
  for (const [objFqn, readers] of readRolesByObj.entries()) {
    if (readers.size === 0) continue
    expectedSigs.push(
      canonicalRuleSignature({
        ruleId: `read_${localNameOf(objFqn)}`,
        actions: ["norn.read"],
        resourceType: objFqn,
        dimensions: expectedDims,
        roles: [...readers].sort(),
      }),
    )
  }

  for (const role of Object.keys(revealObj).sort()) {
    const markings = asArr(revealObj[role]).map((x) => String(x))
    expectedSigs.push(
      canonicalRuleSignature({
        ruleId: `reveal_${role}`,
        actions: ["norn.reveal"],
        resourceType: "norn.Marking",
        dimensions: expectedDims,
        roles: [role],
        markings,
      }),
    )
  }
  for (const role of Object.keys(declassifyObj).sort()) {
    const markings = asArr(declassifyObj[role]).map((x) => String(x))
    expectedSigs.push(
      canonicalRuleSignature({
        ruleId: `declassify_${role}`,
        actions: ["norn.declassify"],
        resourceType: "norn.Marking",
        dimensions: expectedDims,
        roles: [role],
        markings,
      }),
    )
  }

  if (!sameStringArray(actualSigs, expectedSigs)) {
    throw new Error(
      `cannot print IR policy '${artifactId}': payload.rules does not exactly match rules reproduced from X.access (actual=${actualSigs.length}, expected=${expectedSigs.length})`,
    )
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
  const otLifecycleImmByObject = new Map<string, readonly string[]>()
  const linksByObjectFqn = new Map<string, ReadonlyMap<string, string>>()
  const objectByFqn = new Map<string, IndexedObjectInfo>()
  const expectedParentChainsByFqn = new Map<string, ExpectedParentChain[]>()
  const actionsById = new Map<string, IndexedActionInfo>()
  const timerTargets = new Set<string>()

  for (const env of envelopes) {
    const kind = asStr(env["kind"])
    const payload = asObj(env["payload"])
    const ext = v2Ext(env)
    if (kind === "action" && ext !== undefined) {
      const act = asObj(ext["action"])
      const contract = asObj(act?.["contract"])
      const actId = asStr(contract?.["actionId"])
      const actAcc = asStr(act?.["access"])
      if (actId !== undefined && actAcc !== undefined) {
        const rawBindings = asArr(contract?.["bindings"]).map((b) => asObj(b)).filter((b): b is JsonObj => b !== undefined)
        const primaryModeOrder = ["consume", "pin", "produce"] as const
        let primaryResourceType: string | undefined
        for (const mode of primaryModeOrder) {
          const match = rawBindings.find((b) => asStr(b["mode"]) === mode)
          const ot = asStr(match?.["objectType"])
          if (ot !== undefined) {
            primaryResourceType = ot
            break
          }
        }
        const touchedTypes: string[] = []
        for (const b of rawBindings) {
          const ot = asStr(b["objectType"])
          if (ot !== undefined) touchedTypes.push(ot)
        }
        const ownedRaw = act?.["ownedRows"]
        if (Array.isArray(ownedRaw)) {
          for (const oRaw of ownedRaw) {
            const ct = asStr(asObj(oRaw)?.["childType"])
            if (ct !== undefined) touchedTypes.push(ct)
          }
        }
        actionsById.set(actId, {
          actionId: actId,
          access: actAcc,
          global: asBool(contract?.["global"]) === true,
          ...(primaryResourceType !== undefined ? { primaryResourceType } : {}),
          touchedTypes,
        })
      }
      for (const tmRaw of asArr(act?.["timers"])) {
        const tAct = asStr(asObj(tmRaw)?.["action"])
        if (tAct !== undefined) timerTargets.add(tAct)
      }
    }

    const objType = asObj(payload?.["objectType"])
    const objExt = asObj(ext?.["object"])
    const objName = asStr(objType?.["name"]) ?? asStr(objExt?.["name"])
    if (objName !== undefined) {
      const linkMap = new Map<string, string>()
      for (const lRaw of asArr(objType?.["links"])) {
        const l = asObj(lRaw)
        const lId = asStr(l?.["id"])
        const lTarget = asStr(l?.["target"])
        if (lId !== undefined && lTarget !== undefined) {
          const prev = linkMap.get(lId)
          if (prev !== undefined && prev !== lTarget) {
            throw new Error(
              `cannot print IR object '${objName}': conflicting link targets for '${lId}' ('${prev}' vs '${lTarget}')`,
            )
          }
          linkMap.set(lId, lTarget)
        }
      }
      const extLinksObj = asObj(objExt?.["links"])
      if (extLinksObj !== undefined) {
        for (const [lId, lRaw] of Object.entries(extLinksObj)) {
          const lTarget = asStr(asObj(lRaw)?.["target"])
          if (lTarget !== undefined) {
            const prev = linkMap.get(lId)
            if (prev !== undefined && prev !== lTarget) {
              throw new Error(
                `cannot print IR object '${objName}': conflicting link targets for '${lId}' ('${prev}' vs '${lTarget}')`,
              )
            }
            linkMap.set(lId, lTarget)
          }
        }
      }
      linksByObjectFqn.set(objName, linkMap)
    }
    if (objName !== undefined && objType !== undefined) {
      if (asArr(objType["invariants"]).length > 0) {
        throw new Error(`cannot print IR object '${objName}': inline objectType.invariants is unsupported without semantic loss`)
      }
      const lcs = asArr(objType["lifecycles"])
      if (lcs.length > 1) {
        throw new Error(`cannot print IR object '${objName}': multiple lifecycles (${lcs.length}) are not supported`)
      }
      if (lcs.length === 1) {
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
        otLifecycleImmByObject.set(
          objName,
          asArr(lc?.["immutable"]).map((s) => String(s)),
        )
      }
    }

    if (objExt !== undefined && objName !== undefined) {
      const propsRaw = asObj(objExt["properties"]) ?? {}
      const props: Record<string, JsonObj> = {}
      for (const [k, v] of Object.entries(propsRaw)) {
        const o = asObj(v)
        if (o !== undefined) props[k] = o
      }
      const linksRaw = asObj(objExt["links"]) ?? {}
      const linksMap: Record<string, JsonObj> = {}
      for (const [k, v] of Object.entries(linksRaw)) {
        const o = asObj(v)
        if (o !== undefined) linksMap[k] = o
      }
      const throughRaw = asObj(objExt["through"]) ?? {}
      const throughMap: Record<string, JsonObj> = {}
      for (const [k, v] of Object.entries(throughRaw)) {
        const o = asObj(v)
        if (o !== undefined) throughMap[k] = o
      }
      const objMarkings = asArr(objExt["markings"]).map((m) => String(m))
      objectByFqn.set(objName, {
        fqn: objName,
        markings: objMarkings,
        properties: props,
        links: linksMap,
        through: throughMap,
      })

      const rev = asObj(ext?.["reversal"])
      if (rev !== undefined) {
        assertSupportedKeys(rev, SUPPORTED_REVERSAL_KEYS, `reversal ${objName}`)
        const revEvent = asStr(rev["event"])
        const revLink = asStr(rev["link"])
        const revProp = asStr(rev["reversedProperty"])
        const isRevProp = asStr(rev["isReversalProperty"])
        const revOrder = asStr(rev["order"]) ?? "any"
        if (
          revEvent !== objName ||
          revLink !== "reverses" ||
          revProp !== "reversed" ||
          isRevProp !== "is_reversal"
        ) {
          throw new Error(`cannot print IR object '${objName}': reversal metadata deviates from compiler contract`)
        }
        if (revOrder === "latest_first") {
          const chain = asObj(rev["chain"])
          if (chain === undefined) {
            throw new Error(`cannot print IR object '${objName}': latest_first reversal missing chain spec`)
          }
          assertSupportedKeys(chain, SUPPORTED_REVERSAL_CHAIN_KEYS, `reversal chain ${objName}`)
          const parentFqn = asStr(chain["parent"]) ?? ""
          const expectedSnake = toSnakeCase(localNameOf(objName))
          const latestLink = asStr(chain["latestLink"]) ?? ""
          const revisionProperty = asStr(chain["revisionProperty"]) ?? ""
          if (
            asStr(chain["previousLink"]) !== "previous" ||
            latestLink !== `latest_${expectedSnake}` ||
            revisionProperty !== `${expectedSnake}_revision`
          ) {
            throw new Error(`cannot print IR object '${objName}': latest_first reversal chain names deviate from compiler contract`)
          }
          const list = expectedParentChainsByFqn.get(parentFqn) ?? []
          list.push({
            eventFqn: objName,
            latestLink,
            revisionProperty,
            eventMarkings: objMarkings,
          })
          expectedParentChainsByFqn.set(parentFqn, list)
        } else if (revOrder === "any") {
          if (rev["chain"] !== undefined) {
            throw new Error(`cannot print IR object '${objName}': 'any' reversal cannot carry a chain spec`)
          }
        } else {
          throw new Error(`cannot print IR object '${objName}': unsupported reversal order '${revOrder}'`)
        }
      }
    }
  }

  const pendingPolicyVerifications: (() => void)[] = []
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
      const accObj = asObj(ext["access"])
      const declaredFlag = asBool(ext["declared"]) === true
      const policyId = asStr(accObj?.["policyId"]) ?? asStr(payload?.["policyId"]) ?? ""
      pendingPolicyVerifications.push(() =>
        verifyPolicyPayloadRules(
          String(env["artifactId"] ?? ""),
          policyId,
          payload,
          accObj,
          declaredFlag,
          domain.scope,
          objectByFqn,
          actionsById,
          timerTargets,
        ),
      )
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
      const otObj = asObj(payload?.["objectType"])
      const objImmutable = asBool(obj["immutable"]) === true
      const otImmutable = asBool(otObj?.["immutable"]) === true
      if (objImmutable !== otImmutable) {
        throw new Error(`cannot print IR object '${fqn}': object.immutable disagrees with objectType.immutable`)
      }

      const lcObj = asObj(obj["lifecycle"])
      let lifecycle: LifecycleNode | undefined
      if (lcObj !== undefined) {
        assertSupportedKeys(lcObj, SUPPORTED_LIFECYCLE_KEYS, `object lifecycle ${fqn}`)
        const states = asArr(lcObj["states"]).map((s) => validateIdent(String(s), "lifecycle state", true))
        const lcImmutable = asArr(lcObj["immutable"]).map((s) => validateIdent(String(s), "lifecycle immutable state", true))
        const otLcImm = otLifecycleImmByObject.get(fqn) ?? []
        if (!sameStringArray(lcImmutable, otLcImm)) {
          throw new Error(`cannot print IR object '${fqn}': lifecycle.immutable disagrees with objectType.lifecycles[0].immutable`)
        }
        const stateRank = new Map(states.map((s, idx) => [s, idx]))
        const trs = [...(transitionsByObject.get(fqn) ?? [])].sort((a, b) => {
          const ra = stateRank.get(a.to) ?? 999
          const rb = stateRank.get(b.to) ?? 999
          if (ra !== rb) return ra - rb
          return (stateRank.get(a.from) ?? 999) - (stateRank.get(b.from) ?? 999)
        })
        const initialState = validateIdent(asStr(lcObj["initial"]) ?? "", "lifecycle initial", true)
        const derivedStateOrder: string[] = [initialState]
        const pushState = (s: string): void => {
          if (!derivedStateOrder.includes(s)) derivedStateOrder.push(s)
        }
        for (const tr of trs) {
          pushState(tr.from)
          pushState(tr.to)
        }
        for (const s of states) {
          pushState(s)
        }
        if (!sameStringArray(states, derivedStateOrder)) {
          throw new Error(
            `cannot print IR object '${fqn}': lifecycle.states order [${states.join(", ")}] cannot be represented without altering state order (reparsed order would be [${derivedStateOrder.join(", ")}])`,
          )
        }
        lifecycle = {
          initial: initialState,
          states,
          ...(lcImmutable.length > 0 ? { immutable: lcImmutable } : {}),
          transitions: trs,
          endings: [],
          span: ZERO_SPAN,
        }
      }

      const propsObj = asObj(obj["properties"]) ?? {}
      const linksObj = asObj(obj["links"]) ?? {}
      const suppressedRevProps = new Set<string>()
      const suppressedRevLinks = new Set<string>()
      let reversible: ReversibleNode | undefined

      const rev = asObj(ext["reversal"])
      if (rev !== undefined) {
        const revOrder = asStr(rev["order"]) ?? "any"
        assertExactSynthesizedBoolProp(propsObj, "reversed", `reversible ${fqn}`)
        assertExactSynthesizedBoolProp(propsObj, "is_reversal", `reversible ${fqn}`)
        assertExactSynthesizedLink(linksObj, "reverses", fqn, "one", "one", false, `reversible ${fqn}`)
        suppressedRevProps.add("reversed")
        suppressedRevProps.add("is_reversal")
        suppressedRevLinks.add("reverses")
        if (revOrder === "latest_first") {
          const chain = asObj(rev["chain"])!
          const parentLink = validateIdent(asStr(chain["parentLink"]) ?? "", "reversible parent link")
          const pLinkObj = asObj(linksObj[parentLink])
          if (
            pLinkObj === undefined ||
            asStr(pLinkObj["target"]) !== asStr(chain["parent"]) ||
            asStr(asObj(pLinkObj["cardinality"])?.["to"]) !== "one"
          ) {
            throw new Error(`cannot print IR object '${fqn}': reversible parentLink '${parentLink}' does not match chain parent`)
          }
          assertExactSynthesizedLink(linksObj, "previous", fqn, "many", "one", false, `reversible ${fqn}`)
          suppressedRevLinks.add("previous")
          reversible = { order: "latest_first", parent: parentLink, span: ZERO_SPAN }
        } else {
          reversible = { order: "any", span: ZERO_SPAN }
        }
      }

      for (const expectedChain of expectedParentChainsByFqn.get(fqn) ?? []) {
        assertExactSynthesizedLink(
          linksObj,
          expectedChain.latestLink,
          expectedChain.eventFqn,
          "many",
          "one",
          false,
          `reversal parent ${fqn}`,
        )
        assertExactSynthesizedRevisionProp(
          propsObj,
          expectedChain.revisionProperty,
          expectedChain.eventMarkings,
          `reversal parent ${fqn}`,
        )
        suppressedRevLinks.add(expectedChain.latestLink)
        suppressedRevProps.add(expectedChain.revisionProperty)
      }

      const derivedByProp = new Map<string, JsonObj>()
      const derivedOrder: string[] = []
      for (const aggRaw of asArr(ext["derivedAggregates"])) {
        const agg = asObj(aggRaw)
        if (agg === undefined) continue
        assertSupportedKeys(agg, SUPPORTED_DERIVED_AGG_KEYS, `derivedAggregate ${fqn}`)
        if (asStr(agg["parent"]) !== fqn) {
          throw new Error(`cannot print IR derivedAggregate on '${fqn}': parent '${String(agg["parent"])}' does not match object`)
        }
        const aggProp = validateIdent(asStr(agg["property"]) ?? "", "derivedAggregate property")
        if (asObj(propsObj[aggProp]) === undefined) {
          throw new Error(`cannot print IR derivedAggregate '${fqn}.${aggProp}': missing backing property`)
        }
        if (derivedByProp.has(aggProp)) {
          throw new Error(`cannot print IR derivedAggregate '${fqn}.${aggProp}': duplicate aggregate declaration`)
        }
        derivedByProp.set(aggProp, agg)
        derivedOrder.push(aggProp)
      }

      const ledgeredProps = new Set<string>(
        asArr(ext["ledgers"])
          .map((l) => asStr(asObj(l)?.["property"]))
          .filter((p): p is string => p !== undefined),
      )
      const objTypeProps = new Map<string, JsonObj>()
      const objTypePropTypes = new Map<string, JsonObj>()
      for (const otPropRaw of asArr(otObj?.["properties"])) {
        const otProp = asObj(otPropRaw)
        const pid = asStr(otProp?.["id"])
        const pty = asObj(otProp?.["type"])
        if (pid !== undefined) {
          objTypeProps.set(pid, otProp!)
          if (pty !== undefined) {
            objTypePropTypes.set(pid, pty)
          }
        }
      }

      const properties: PropertyNode[] = []
      for (const [pName, pRaw] of Object.entries(propsObj)) {
        const pObj = asObj(pRaw)
        if (pObj === undefined) continue
        if (lifecycle !== undefined && pName === "status") {
          if (asBool(pObj["createOnly"]) === true) {
            throw new Error(`cannot print IR object '${fqn}': lifecycle status property cannot be createOnly`)
          }
          continue
        }
        if (suppressedRevProps.has(pName)) continue
        if (derivedByProp.has(pName)) continue
        assertSupportedKeys(pObj, SUPPORTED_PROP_KEYS, `property ${fqn}.${pName}`)
        const markings = asArr(pObj["markings"]).map((m) => validateDotted(String(m), "property marking"))
        const otProp = objTypeProps.get(pName)
        const otType = objTypePropTypes.get(pName)
        const otImm = asBool(otProp?.["immutableAfterCreate"]) === true
        const pCreateOnly = asBool(pObj["createOnly"]) === true
        const pNonBlank = asBool(pObj["nonBlank"]) === true

        if (pObj["snapshot"] !== undefined) {
          if (!pCreateOnly || (otProp !== undefined && !otImm)) {
            throw new Error(`cannot print IR snapshot property '${fqn}.${pName}': snapshot must have createOnly and immutableAfterCreate`)
          }
          const snapPath = parseLinkFieldPath(pObj["snapshot"], `snapshot ${fqn}.${pName}`)
          const inheritedMarkings = resolveSnapshotInheritedMarkings(objectByFqn, fqn, snapPath.hops, snapPath.property)
          let authorMarkings = markings
          if (inheritedMarkings !== null) {
            if (
              markings.length < inheritedMarkings.length ||
              !sameStringArray(markings.slice(0, inheritedMarkings.length), inheritedMarkings)
            ) {
              throw new Error(
                `cannot print IR snapshot property '${fqn}.${pName}': markings do not start with inherited target markings`,
              )
            }
            authorMarkings = markings.slice(inheritedMarkings.length)
          }
          properties.push({
            name: validateIdent(pName, "property name"),
            ty: {
              kind: "snapshot",
              hops: snapPath.hops,
              property: snapPath.property,
              span: ZERO_SPAN,
            },
            markings: authorMarkings,
            span: ZERO_SPAN,
          })
          continue
        }

        if (otProp !== undefined && pCreateOnly !== otImm) {
          throw new Error(
            `cannot print IR property '${fqn}.${pName}': createOnly disagrees with objectType.properties.immutableAfterCreate`,
          )
        }
        const otConstraints = asObj(otProp?.["constraints"])
        const otPattern = asStr(otConstraints?.["pattern"])
        if (pNonBlank) {
          if (otProp !== undefined && otPattern !== NON_BLANK_TEXT_PATTERN) {
            throw new Error(
              `cannot print IR property '${fqn}.${pName}': nonBlank property missing canonical non-blank pattern constraint`,
            )
          }
        } else if (otPattern !== undefined) {
          throw new Error(
            `cannot print IR property '${fqn}.${pName}': custom regex pattern constraint without nonBlank would be silently dropped`,
          )
        }

        properties.push({
          name: validateIdent(pName, "property name"),
          ty: irTypeToNode(pObj["type"], {
            ...(otType !== undefined ? { objectTypePropType: otType } : {}),
            isLedgered: ledgeredProps.has(pName),
            nonBlank: pNonBlank,
          }),
          ...(pCreateOnly ? { createOnly: true } : {}),
          markings,
          span: ZERO_SPAN,
        })
      }

      for (const pName of derivedOrder) {
        const pObj = asObj(propsObj[pName])!
        const agg = derivedByProp.get(pName)!
        assertSupportedKeys(pObj, SUPPORTED_PROP_KEYS, `property ${fqn}.${pName}`)
        const markings = asArr(pObj["markings"]).map((m) => validateDotted(String(m), "property marking"))
        const otType = objTypePropTypes.get(pName)
        const pCreateOnly = asBool(pObj["createOnly"]) === true
        const pNonBlank = asBool(pObj["nonBlank"]) === true
        if (pCreateOnly || pNonBlank || pObj["snapshot"] !== undefined) {
          throw new Error(`cannot print IR derivedAggregate '${fqn}.${pName}': unexpected property modifiers on derived aggregate`)
        }
        const fromFqn = validateDotted(asStr(agg["from"]) ?? "", "derivedAggregate from")
        const from = validateDotted(stripNamespace(fromFqn, namespace), "derivedAggregate from")
        const via = validateIdent(asStr(agg["via"]) ?? "", "derivedAggregate via")
        const filterProg = asObj(agg["filter"])
        const whereExpr = filterProg !== undefined ? decodeCoreProgram(filterProg, "aggregate") : undefined
        const opObj = asObj(agg["op"])
        const opKind = asStr(opObj?.["kind"])
        if (opKind === "count") {
          assertSupportedKeys(opObj!, SUPPORTED_DERIVED_COUNT_OP_KEYS, `derivedCount op ${fqn}.${pName}`)
          const pTy = asObj(pObj["type"])
          const hiNum = asNum(pTy?.["hi"])
          if (
            pTy === undefined ||
            asStr(pTy["kind"]) !== "int" ||
            String(pTy["lo"] ?? "") !== "0" ||
            hiNum === undefined ||
            !Number.isSafeInteger(hiNum) ||
            hiNum < 1
          ) {
            throw new Error(`cannot print IR derivedCount '${fqn}.${pName}': backing property must be int 0..hi`)
          }
          properties.push({
            name: validateIdent(pName, "property name"),
            ty: {
              kind: "derivedCount",
              from,
              via,
              ...(hiNum !== DEFAULT_COUNT_HI ? { hi: hiNum } : {}),
              ...(whereExpr !== undefined ? { where: whereExpr } : {}),
              span: ZERO_SPAN,
            },
            markings,
            span: ZERO_SPAN,
          })
          continue
        }
        if (opKind === "sum") {
          assertSupportedKeys(opObj!, SUPPORTED_DERIVED_SUM_OP_KEYS, `derivedSum op ${fqn}.${pName}`)
          const field = validateIdent(asStr(opObj!["field"]) ?? "", "derivedSum field")
          const negProg = asObj(opObj!["negateWhen"])
          const negateWhenExpr = negProg !== undefined ? decodeCoreProgram(negProg, "aggregate") : undefined
          const sumType = irTypeToNode(pObj["type"], {
            ...(otType !== undefined ? { objectTypePropType: otType } : {}),
            isLedgered: false,
          })
          if (sumType.kind !== "int" && sumType.kind !== "decimal") {
            throw new Error(`cannot print IR derivedSum '${fqn}.${pName}': backing type must be integer or decimal`)
          }
          properties.push({
            name: validateIdent(pName, "property name"),
            ty: {
              kind: "derivedSum",
              from,
              field,
              via,
              sumType,
              ...(whereExpr !== undefined ? { where: whereExpr } : {}),
              ...(negateWhenExpr !== undefined ? { negateWhen: negateWhenExpr } : {}),
              span: ZERO_SPAN,
            },
            markings,
            span: ZERO_SPAN,
          })
          continue
        }
        throw new Error(`cannot print IR derivedAggregate '${fqn}.${pName}': unsupported op kind '${String(opKind)}'`)
      }

      const throughObj = asObj(obj["through"]) ?? {}
      for (const [tName, tRaw] of Object.entries(throughObj)) {
        const tObj = asObj(tRaw)
        if (tObj === undefined) continue
        assertSupportedKeys(tObj, SUPPORTED_THROUGH_KEYS, `through ${fqn}.${tName}`)
        const tPath = parseLinkFieldPath(tObj["path"], `through ${fqn}.${tName}`)
        properties.push({
          name: validateIdent(tName, "through property name"),
          ty: {
            kind: "through",
            hops: tPath.hops,
            property: tPath.property,
            span: ZERO_SPAN,
          },
          markings: [],
          span: ZERO_SPAN,
        })
      }

      const links: LinkNode[] = []
      for (const [lName, lRaw] of Object.entries(linksObj)) {
        if (suppressedRevLinks.has(lName)) continue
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
        const partByRaw = no["partitionBy"]
        const grpByRaw = no["groupBy"]
        const partBy = asArr(partByRaw).map((g) => validateIdent(String(g), "noOverlap partitionBy"))
        const grpBy = asArr(grpByRaw).map((g) => validateIdent(String(g), "noOverlap groupBy"))
        if (partByRaw !== undefined && grpByRaw !== undefined && !sameStringArray(partBy, grpBy)) {
          throw new Error(`cannot print IR noOverlap '${String(no["id"] ?? "")}': conflicting partitionBy and groupBy`)
        }
        noOverlaps.push({
          id: validateIdent(stripNamespace(asStr(no["id"]) ?? "", namespace), "noOverlap id"),
          start: validateIdent(asStr(no["start"]) ?? "", "noOverlap start"),
          end: validateIdent(asStr(no["end"]) ?? "", "noOverlap end"),
          groupBy: partByRaw !== undefined ? partBy : grpBy,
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
        ...(objImmutable ? { immutable: true } : {}),
        ...(reversible !== undefined ? { reversible } : {}),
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
        const referencedViewHops = new Set<string>()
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
              if (asArr(pathObj["hops"]).length > 0) {
                throw new Error(`cannot print IR view '${String(v["viewId"] ?? "")}': aggregate with link hops is unsupported`)
              }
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
            const pathHops = asArr(pathObj["hops"]).map((h) => validateIdent(String(h), "view select hop"))
            const field = validateIdent(asStr(pathObj["property"]) ?? alias, "view select field")
            if (pathHops.length > 0) {
              referencedViewHops.add(pathHops.join("."))
            }
            expr = { kind: "field", name: [...pathHops, field].join("."), span: ZERO_SPAN }
          } else {
            throw new Error(`cannot print IR view '${String(v["viewId"] ?? "")}': unsupported select kind '${String(vKind)}'`)
          }
          show.push({ alias, expr, span: ZERO_SPAN })
        }
        const onlyExpr = filterObj !== undefined ? decodeRuleExpr(filterObj, "view", referencedViewHops) : undefined
        const viewFromFqn = asStr(v["from"]) ?? fqn
        for (const jRaw of asArr(v["joins"])) {
          const j = asObj(jRaw)
          if (j === undefined) {
            throw new Error(`cannot print IR view '${String(v["viewId"] ?? "")}': invalid join entry`)
          }
          assertSupportedKeys(j, SUPPORTED_VIEW_JOIN_KEYS, `view join ${String(v["viewId"] ?? "")}`)
          const jHops = asArr(j["hops"]).map((h) => validateIdent(String(h), "view join hop"))
          if (jHops.length === 0 || !referencedViewHops.has(jHops.join("."))) {
            throw new Error(`cannot print IR view '${String(v["viewId"] ?? "")}': join '${jHops.join(".")}' is not derived from filter/select`)
          }
          const jTarget = asStr(j["target"])
          if (jTarget === undefined) {
            throw new Error(`cannot print IR view '${String(v["viewId"] ?? "")}': join '${jHops.join(".")}' is missing target`)
          }
          let curFqn: string | undefined = viewFromFqn
          for (const hop of jHops) {
            curFqn = curFqn !== undefined ? linksByObjectFqn.get(curFqn)?.get(hop) : undefined
          }
          if (curFqn === undefined || curFqn !== jTarget) {
            throw new Error(
              `cannot print IR view '${String(v["viewId"] ?? "")}': join '${jHops.join(".")}' target '${jTarget}' does not match declared link target '${curFqn ?? "<unknown>"}'`,
            )
          }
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
          ...(onlyExpr !== undefined ? { only: onlyExpr } : {}),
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
      const rawActionId = asStr(contract?.["actionId"]) ?? ""
      const actionId = validateIdent(stripNamespace(rawActionId, namespace), "action id")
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
      const bindingRawMode = new Map<string, string>()
      const bindingFqn = new Map<string, string>()
      for (const bRaw of asArr(contract?.["bindings"])) {
        const b = asObj(bRaw)
        if (b === undefined) continue
        assertSupportedKeys(b, SUPPORTED_BINDING_KEYS, `action binding ${actionId}`)
        const rawMode = asStr(b["mode"]) ?? "pin"
        const mode = rawMode === "consume" ? "consumes" : rawMode === "produce" ? "creates" : "pins"
        const bName = validateIdent(asStr(b["name"]) ?? "", "binding name")
        const rawObjType = asStr(b["objectType"]) ?? ""
        bindingRawMode.set(bName, rawMode)
        bindingFqn.set(bName, rawObjType)
        bindings.push({
          mode,
          name: bName,
          objectType: validateDotted(stripNamespace(rawObjType, namespace), "binding type"),
          span: ZERO_SPAN,
        })
      }

      let reverses: ActionReversesNode | undefined
      const revRaw = asObj(act["reverses"])
      if (revRaw !== undefined) {
        assertSupportedKeys(revRaw, SUPPORTED_ACTION_REVERSES_KEYS, `action reverses ${actionId}`)
        reverses = {
          target: validateIdent(asStr(revRaw["target"]) ?? "", "reverses target"),
          produced: validateIdent(asStr(revRaw["produced"]) ?? "", "reverses produced"),
          span: ZERO_SPAN,
        }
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
        for (const item of actOwnedRaw) {
          const o = asObj(item)
          if (o === undefined) continue
          assertSupportedKeys(o, SUPPORTED_ACT_OWNED_ROW_KEYS, `action ownedRows ${actionId}`)
          const binding = validateIdent(asStr(o["binding"]) ?? "", "ownedRows binding")
          const parentLink = asStr(o["parentLink"])
          if (parentLink !== undefined) {
            const parentFqn = bindingFqn.get(binding) ?? ""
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

      const linkWriteTargetByAliasLink = new Map<string, string>()
      for (const lwRaw of asArr(act["linkWrites"])) {
        const lw = asObj(lwRaw)
        if (lw === undefined) continue
        const lwAlias = asStr(lw["alias"]) ?? asStr(lw["binding"])
        const lwLink = asStr(lw["link"])
        const lwTarget = asStr(lw["targetBinding"])
        if (lwAlias !== undefined && lwLink !== undefined && lwTarget !== undefined) {
          linkWriteTargetByAliasLink.set(`${lwAlias}.${lwLink}`, lwTarget)
        }
      }

      const expectedSnapshotWrites = new Set<string>()
      for (const [bName, rawMode] of bindingRawMode.entries()) {
        if (rawMode !== "produce") continue
        const bFqn = bindingFqn.get(bName)
        const objInfo = bFqn !== undefined ? objectByFqn.get(bFqn) : undefined
        if (objInfo === undefined) continue
        for (const [pName, pInfo] of Object.entries(objInfo.properties)) {
          if (pInfo["snapshot"] !== undefined) {
            expectedSnapshotWrites.add(`${bName}.${pName}`)
          }
        }
      }
      const seenSnapshotWrites = new Set<string>()
      const actionSliceByAlias = new Map<string, JsonObj>()
      for (const sRaw of asArr(act["slice"])) {
        const sObj = asObj(sRaw)
        const sName = asStr(sObj?.["name"])
        if (sObj !== undefined && sName !== undefined && !actionSliceByAlias.has(sName)) {
          actionSliceByAlias.set(sName, sObj)
        }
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
        const targetObjFqn = asStr(w["objectType"]) ?? bindingFqn.get(binding) ?? ""
        const propInfo = objectByFqn.get(targetObjFqn)?.properties[property]
        if (propInfo?.["snapshot"] !== undefined) {
          if (bindingRawMode.get(binding) !== "produce") {
            throw new Error(
              `cannot print IR action '${actionId}': write to snapshot property '${binding}.${property}' is only valid on produced bindings`,
            )
          }
          const snapKey = `${binding}.${property}`
          if (seenSnapshotWrites.has(snapKey)) {
            throw new Error(
              `cannot print IR action '${actionId}': duplicate synthesized snapshot write for '${snapKey}'`,
            )
          }
          const snapPath = parseLinkFieldPath(propInfo["snapshot"], `snapshot ${targetObjFqn}.${property}`)
          if (
            !isExactSynthesizedSnapshotWrite(
              rawActionId,
              rule,
              binding,
              property,
              snapPath,
              asObj(propInfo["type"]),
              linkWriteTargetByAliasLink,
              bindingFqn,
              actionSliceByAlias,
            )
          ) {
            throw new Error(
              `cannot print IR action '${actionId}': write to snapshot property '${binding}.${property}' does not match synthesized snapshot capture`,
            )
          }
          seenSnapshotWrites.add(snapKey)
          continue
        }
        sets.push({
          binding,
          property,
          value: decodeRuleExpr(rule, "action"),
          span: ZERO_SPAN,
        })
      }

      for (const expectedKey of expectedSnapshotWrites) {
        if (!seenSnapshotWrites.has(expectedKey)) {
          throw new Error(
            `cannot print IR action '${actionId}': missing expected synthesized snapshot write for '${expectedKey}'`,
          )
        }
      }

      for (const lwRaw of asArr(act["linkWrites"])) {
        const lw = asObj(lwRaw)
        if (lw === undefined) continue
        assertSupportedKeys(lw, SUPPORTED_LINK_WRITE_KEYS, `action linkWrite ${actionId}`)
        const binding = validateIdent(asStr(lw["alias"]) ?? asStr(lw["binding"]) ?? "", "link write binding")
        const link = validateIdent(asStr(lw["link"]) ?? "", "link write name")
        const targetStr = asStr(lw["targetBinding"])
        const lwRule = asObj(lw["rule"])
        if (targetStr !== undefined && lwRule !== undefined) {
          throw new Error(`cannot print IR action '${actionId}': linkWrite '${binding}.${link}' specifies both targetBinding and rule`)
        }
        if (targetStr !== undefined) {
          const target = validateIdent(targetStr, "link write target")
          sets.push({
            binding,
            property: link,
            value: { kind: "ident", name: target, span: ZERO_SPAN },
            span: ZERO_SPAN,
          })
        } else if (lwRule !== undefined) {
          sets.push({
            binding,
            property: link,
            value: decodeRuleExpr(lwRule, "action"),
            span: ZERO_SPAN,
          })
        } else {
          throw new Error(`cannot print IR action '${actionId}': linkWrite '${binding}.${link}' missing targetBinding or rule`)
        }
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
        ...(reverses !== undefined ? { reverses } : {}),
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

  for (const verifyPolicy of pendingPolicyVerifications) {
    verifyPolicy()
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
