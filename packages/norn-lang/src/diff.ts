import type {
  ActionNode,
  ConsumptionKind,
  ExprNode,
  GoalNode,
  LabelsNode,
  LifecycleNode,
  NornFile,
  ObjectNode,
  PermissionsNode,
  PropertyNode,
  ReceiptNode,
  RefusalCategory,
  RoleGrantNode,
  TypeNode,
  ViewNode,
  ViewSelectExpr,
} from "./ast.ts"
import { canonicalJson, sha256Hex } from "./hash.ts"
import { parseNorn } from "./parser.ts"
import { NornLangError, type Span } from "./span.ts"

export type DiffSeverity = "critical" | "high" | "medium" | "info"

export type DiffImpact = "widening" | "breaking" | "behavioral" | "additive" | "narrowing"

export type DiffCategory =
  | "WILDCARD_ROLE_ADDED"
  | "ROLE_GRANT_WIDENED"
  | "ROLE_GRANT_NARROWED"
  | "ACCESS_RULE_WIDENED"
  | "ACCESS_RULE_NARROWED"
  | "MARKING_REMOVED"
  | "MARKING_ADDED"
  | "CONSUMPTION_WEAKENED"
  | "CONSUMPTION_STRENGTHENED"
  | "LIFECYCLE_WEAKENED"
  | "LIFECYCLE_STRENGTHENED"
  | "LAW_REMOVED"
  | "LAW_MODIFIED"
  | "LAW_ADDED"
  | "GUARD_REMOVED"
  | "GUARD_MODIFIED"
  | "GUARD_ADDED"
  | "ACTION_CHANGED"
  | "SCHEMA_BREAKING"
  | "SCHEMA_ADDITIVE"
  | "PACK_METADATA_CHANGED"

export interface SemanticDiffFinding {
  readonly severity: DiffSeverity
  readonly impact: DiffImpact
  readonly category: DiffCategory
  readonly target: string
  readonly detail: string
  readonly before?: string
  readonly after?: string
}

export interface SemanticDiffReport {
  readonly version: 1
  readonly beforeHash: string
  readonly afterHash: string
  readonly unchanged: boolean
  readonly hasWidening: boolean
  readonly hasBreaking: boolean
  readonly highestSeverity: DiffSeverity | "none"
  readonly counts: Readonly<Record<DiffSeverity, number>>
  readonly findings: readonly SemanticDiffFinding[]
}

export interface DiffNornOptions {
  readonly beforeFile?: string
  readonly afterFile?: string
}

const SEVERITY_RANK: Readonly<Record<DiffSeverity, number>> = {
  critical: 0,
  high: 1,
  medium: 2,
  info: 3,
}

const CONSUMPTION_RANK: Readonly<Record<ConsumptionKind, number>> = {
  unrestricted: 0,
  affine: 1,
  linear: 2,
}

function cmpAscii(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0
}

function sortedUnique(items: readonly string[]): readonly string[] {
  return [...new Set(items)].sort(cmpAscii)
}

function normalizeLocalRef(ns: string, ref: string): string {
  const prefix = `${ns}.`
  if (ref.startsWith(prefix)) {
    const tail = ref.slice(prefix.length)
    if (tail.length > 0 && !tail.includes(".")) {
      return tail
    }
  }
  return ref
}

function normalizeIntString(raw: string): string {
  if (/^-?\d+$/.test(raw)) {
    try {
      return BigInt(raw).toString(10)
    } catch {
      return raw
    }
  }
  return raw
}

function formatSignPrefix(sign: "any" | "non_negative" | "positive"): string {
  if (sign === "positive") return "Positive "
  if (sign === "non_negative") return "NonNegative "
  return ""
}

function canonicalType(ty: TypeNode, ns: string): string {
  switch (ty.kind) {
    case "bool":
      return "Bool"
    case "date":
      return "Date"
    case "instant":
      return "Instant"
    case "int":
      return `${normalizeIntString(ty.lo)} to ${normalizeIntString(ty.hi)}`
    case "namedInt":
      return `${formatSignPrefix(ty.sign)}Integer`
    case "decimal": {
      let out = `${ty.lo} to ${ty.hi} (scale ${ty.scale})`
      if (ty.unit !== undefined) {
        if (ty.unit.kind === "qualified") {
          out += ` unit[qualified:${ty.unit.system}.${ty.unit.code}]`
        } else {
          out += ` unit[simple:${ty.unit.name}]`
        }
      }
      if (ty.currencySource !== undefined) {
        out += ` in ${ty.currencySource}`
      }
      if (ty.additivity !== undefined) {
        out += `, ${ty.additivity}`
      }
      return out
    }
    case "namedDecimal": {
      let out = ty.isMoney
        ? `${formatSignPrefix(ty.sign)}Money`
        : `${formatSignPrefix(ty.sign)}Decimal(${ty.scale})`
      if (ty.currencySource !== undefined) {
        out += ` in ${ty.currencySource}`
      }
      if (ty.additivity !== undefined) {
        out += `, ${ty.additivity}`
      }
      return out
    }
    case "text":
      return `Text up to ${ty.maxBytes} bytes`
    case "enum":
      return sortedUnique(ty.values).join(" | ")
    case "option":
      return `${canonicalType(ty.inner, ns)}?`
    case "link":
      return `${normalizeLocalRef(ns, ty.target)} (${ty.cardinality})`
    case "propRef":
      return `${normalizeLocalRef(ns, ty.object)}.${ty.property}`
  }
}

function exprPrecedence(expr: ExprNode): number {
  if (expr.kind === "binary") {
    if (expr.op === "or") return 1
    if (expr.op === "and") return 2
    if (
      expr.op === "==" ||
      expr.op === "!=" ||
      expr.op === "<" ||
      expr.op === "<=" ||
      expr.op === ">" ||
      expr.op === ">="
    ) {
      return 4
    }
    if (expr.op === "+" || expr.op === "-") return 5
    return 6
  }
  if (expr.kind === "isVariant" || expr.kind === "isPresent") return 4
  if (expr.kind === "unary") return expr.op === "not" ? 3 : 7
  return 8
}

function canonicalChildExpr(child: ExprNode, minPrec: number, lawAlias?: string): string {
  const rendered = canonicalExpr(child, lawAlias)
  return exprPrecedence(child) < minPrec ? `(${rendered})` : rendered
}

function canonicalExpr(expr: ExprNode, lawAlias?: string): string {
  switch (expr.kind) {
    case "bool":
      return expr.value ? "true" : "false"
    case "int":
      return normalizeIntString(expr.value)
    case "decimal":
      return expr.value
    case "string":
      return JSON.stringify(expr.value)
    case "ident":
      if (lawAlias !== undefined) {
        return expr.name === lawAlias || expr.name === "self" ? "self" : `self.${expr.name}`
      }
      return expr.name
    case "field":
      return `${canonicalChildExpr(expr.object, 8, lawAlias)}.${expr.property}`
    case "unary": {
      const p = exprPrecedence(expr)
      return expr.op === "not"
        ? `not ${canonicalChildExpr(expr.arg, p, lawAlias)}`
        : `-${canonicalChildExpr(expr.arg, p, lawAlias)}`
    }
    case "binary": {
      const p = exprPrecedence(expr)
      const isComparison = p === 4
      const l = canonicalChildExpr(expr.left, isComparison ? 5 : p, lawAlias)
      const r = canonicalChildExpr(expr.right, isComparison ? 5 : p + 1, lawAlias)
      return `${l} ${expr.op} ${r}`
    }
    case "isVariant":
      return `${canonicalChildExpr(expr.target, 5, lawAlias)} is ${expr.negated ? "not " : ""}${expr.variant}`
    case "isPresent":
      return `${canonicalChildExpr(expr.target, 5, lawAlias)} is ${expr.present ? "present" : "absent"}`
    case "declassify":
      return `declassify(${canonicalExpr(expr.value, lawAlias)}, ${expr.marking}, ${expr.reason})`
    case "call":
      return `${expr.name}(${expr.args.map((a) => canonicalExpr(a, lawAlias)).join(", ")})`
  }
}

function collectDeclassifyCalls(expr: ExprNode, out: string[], lawAlias?: string): void {
  switch (expr.kind) {
    case "field":
      collectDeclassifyCalls(expr.object, out, lawAlias)
      return
    case "unary":
      collectDeclassifyCalls(expr.arg, out, lawAlias)
      return
    case "binary":
      collectDeclassifyCalls(expr.left, out, lawAlias)
      collectDeclassifyCalls(expr.right, out, lawAlias)
      return
    case "isVariant":
    case "isPresent":
      collectDeclassifyCalls(expr.target, out, lawAlias)
      return
    case "declassify":
      out.push(`declassify(${canonicalExpr(expr.value, lawAlias)}, ${expr.marking}, ${expr.reason})`)
      collectDeclassifyCalls(expr.value, out, lawAlias)
      return
    case "call":
      for (const a of expr.args) {
        collectDeclassifyCalls(a, out, lawAlias)
      }
      return
    default:
      return
  }
}

function isWildcardRunGrant(grant: RoleGrantNode): boolean {
  if ("runAll" in grant) {
    const maybeRunAll = (grant as { readonly runAll?: unknown }).runAll
    if (typeof maybeRunAll === "boolean") {
      return maybeRunAll
    }
  }
  if (grant.run.includes("all")) {
    return true
  }
  return grant.run.length === 0 && grant.reveal.length === 0 && grant.declassify.length === 0
}

function setUnique<V>(
  map: Map<string, V>,
  key: string,
  value: V,
  kindLabel: string,
  span: Span,
): void {
  if (map.has(key)) {
    throw new NornLangError([
      {
        code: "NORN-LANG-DIFF-DUPLICATE",
        severity: "error",
        message: `duplicate ${kindLabel} '${key}'`,
        span,
      },
    ])
  }
  map.set(key, value)
}

function countByKey<T>(
  items: readonly T[],
  getKey: (item: T) => string,
): ReadonlyMap<string, { readonly item: T; readonly count: number }> {
  const counts = new Map<string, { readonly item: T; count: number }>()
  for (const item of items) {
    const key = getKey(item)
    const existing = counts.get(key)
    if (existing !== undefined) {
      existing.count += 1
    } else {
      counts.set(key, { item, count: 1 })
    }
  }
  return counts
}

function canonicalViewSelectExpr(expr: ViewSelectExpr): string {
  if (expr.kind === "field") return expr.name
  return expr.fn === "count" ? "count()" : `${expr.fn}(${expr.field ?? ""})`
}

interface NormTypeSummary {
  readonly canonical: string
  readonly optional: boolean
  readonly enumValues: readonly string[] | null
}

function normalizeTypeSummary(ty: TypeNode, ns: string): NormTypeSummary {
  const optional = ty.kind === "option"
  const inner = ty.kind === "option" ? ty.inner : ty
  const enumValues = inner.kind === "enum" ? sortedUnique(inner.values) : null
  return {
    canonical: canonicalType(ty, ns),
    optional,
    enumValues,
  }
}

interface NormDomain {
  readonly namespace: string
  readonly version: string
  readonly scope: readonly string[]
  readonly access: string
  readonly timezone: string | null
}

interface NormRefusal {
  readonly code: string
  readonly category: RefusalCategory | null
}

interface NormProperty {
  readonly name: string
  readonly ty: NormTypeSummary
  readonly markings: readonly string[]
  readonly protectedBy: string | null
}

interface NormLink {
  readonly name: string
  readonly target: string
  readonly cardinality: string
}

interface NormOwnedRows {
  readonly name: string
  readonly of: string
  readonly max: number
  readonly cascade: boolean
}

interface NormTransition {
  readonly from: string
  readonly to: string
  readonly by: string
  readonly key: string
}

interface NormStateEnding {
  readonly state: string
  readonly tags: readonly string[]
}

interface NormLifecycle {
  readonly initial: string
  readonly states: readonly string[]
  readonly transitions: readonly NormTransition[]
  readonly endings: readonly NormStateEnding[]
}

interface NormLedger {
  readonly id: string
  readonly property: string
  readonly unit: string | null
  readonly negative: boolean
}

interface NormNoOverlap {
  readonly id: string
  readonly start: string
  readonly end: string
  readonly groupBy: readonly string[]
}

interface NormLaw {
  readonly name: string
  readonly condition: string | null
  readonly body: string
  readonly declassifyCalls: readonly string[]
}

interface NormObject {
  readonly name: string
  readonly implements: readonly string[]
  readonly extends: string | null
  readonly consumption: ConsumptionKind
  readonly markings: readonly string[]
  readonly properties: readonly NormProperty[]
  readonly links: readonly NormLink[]
  readonly ownedRows: readonly NormOwnedRows[]
  readonly unique: readonly string[]
  readonly lifecycle: NormLifecycle | null
  readonly ledgers: readonly NormLedger[]
  readonly noOverlaps: readonly NormNoOverlap[]
  readonly laws: readonly NormLaw[]
}

interface NormBinding {
  readonly name: string
  readonly mode: string
  readonly objectType: string
}

interface NormActionOwnedRow {
  readonly binding: string
  readonly collection: string
  readonly inputKey: string
  readonly key: string
}

interface NormActionInput {
  readonly name: string
  readonly ty: NormTypeSummary
}

interface NormGuard {
  readonly refusal: string
  readonly condition: string
  readonly key: string
}

interface NormWrite {
  readonly key: string
  readonly binding: string
  readonly property: string
  readonly value: string
}

interface NormTransfer {
  readonly key: string
  readonly ledger: string
  readonly from: string
  readonly to: string
  readonly amount: string
}

interface NormTimer {
  readonly id: string
  readonly after: string
  readonly action: string
}

interface NormCommand {
  readonly key: string
  readonly connector: string
  readonly operation: string
  readonly doctype: string
  readonly fields: readonly (readonly [string, string])[]
}

interface NormReceipt {
  readonly referenceField: string
  readonly manifestDigest: string
  readonly digestProperty: string
  readonly resultBindings: readonly (readonly [string, string])[]
}

interface NormAction {
  readonly name: string
  readonly effectiveAccess: string
  readonly confidentialOutcome: readonly string[]
  readonly bindings: readonly NormBinding[]
  readonly ownedRows: readonly NormActionOwnedRow[]
  readonly inputs: readonly NormActionInput[]
  readonly requires: readonly NormGuard[]
  readonly sets: readonly NormWrite[]
  readonly declassifyCalls: readonly string[]
  readonly transfers: readonly NormTransfer[]
  readonly timers: readonly NormTimer[]
  readonly commands: readonly NormCommand[]
  readonly acceptReceipt: NormReceipt | null
}

interface NormViewSelect {
  readonly alias: string
  readonly expr: string
}

interface NormViewOrder {
  readonly column: string
  readonly direction: "asc" | "desc"
}

interface NormView {
  readonly name: string
  readonly from: string
  readonly effectiveAccess: string
  readonly only: string | null
  readonly declassifyCalls: readonly string[]
  readonly groupBy: readonly string[]
  readonly show: readonly NormViewSelect[]
  readonly sortBy: readonly NormViewOrder[]
  readonly limitDefault: number | null
  readonly limitMax: number | null
}

interface NormGoalObjective {
  readonly name: string
  readonly view: string
  readonly column: string
  readonly unit: string
  readonly per: string
  readonly direction: "min" | "max"
  readonly weight: number
  readonly minWeight: number
  readonly maxWeight: number
}

interface NormGoal {
  readonly id: string
  readonly constraints: readonly string[]
  readonly objectives: readonly NormGoalObjective[]
}

interface NormRoleGrant {
  readonly role: string
  readonly runAll: boolean
  readonly run: readonly string[]
  readonly reveal: readonly string[]
  readonly declassify: readonly string[]
}

interface NormPermissions {
  readonly id: string
  readonly roles: readonly NormRoleGrant[]
}

interface NormLabelEntry {
  readonly key: string
  readonly targetKind: string
  readonly target: string
  readonly translations: readonly (readonly [string, string])[]
}

interface NormLabels {
  readonly id: string
  readonly layer: "base" | "industry" | "tenant"
  readonly requiredLocales: readonly string[]
  readonly entries: readonly NormLabelEntry[]
}

interface NormModule {
  readonly domain: NormDomain
  readonly refusals: readonly NormRefusal[]
  readonly objects: readonly NormObject[]
  readonly actions: readonly NormAction[]
  readonly views: readonly NormView[]
  readonly goals: readonly NormGoal[]
  readonly permissions: readonly NormPermissions[]
  readonly labels: readonly NormLabels[]
}

interface NormalizedBundle {
  readonly data: NormModule
  readonly explicitActionAccess: ReadonlySet<string>
  readonly explicitViewAccess: ReadonlySet<string>
  readonly permissionsById: ReadonlyMap<string, NormPermissions>
}

function normalizeLifecycle(lc: LifecycleNode, objName: string): NormLifecycle {
  const transitionMap = new Map<string, NormTransition>()
  for (const tr of lc.transitions) {
    const key = `${tr.from} -> ${tr.to} by ${tr.by}`
    setUnique(
      transitionMap,
      key,
      { from: tr.from, to: tr.to, by: tr.by, key },
      `lifecycle transition on object '${objName}'`,
      tr.span,
    )
  }
  const transitions = [...transitionMap.values()].sort((a, b) => cmpAscii(a.key, b.key))
  const endingMap = new Map<string, readonly string[]>()
  for (const e of lc.endings) {
    setUnique(
      endingMap,
      e.state,
      sortedUnique(e.tags),
      `lifecycle state ending on object '${objName}'`,
      e.span,
    )
  }
  const endings: NormStateEnding[] = [...endingMap.entries()]
    .sort(([a], [b]) => cmpAscii(a, b))
    .map(([state, tags]) => ({ state, tags }))
  const stateSet = new Set<string>(lc.states)
  stateSet.add(lc.initial)
  for (const tr of transitions) {
    stateSet.add(tr.from)
    stateSet.add(tr.to)
  }
  return {
    initial: lc.initial,
    states: sortedUnique([...stateSet]),
    transitions,
    endings,
  }
}

function normalizeObject(obj: ObjectNode, ns: string): NormObject {
  const propMap = new Map<string, PropertyNode>()
  for (const p of obj.properties) {
    setUnique(propMap, p.name, p, `property on object '${obj.name}'`, p.span)
  }
  const properties: NormProperty[] = [...propMap.values()]
    .sort((a, b) => cmpAscii(a.name, b.name))
    .map((p) => ({
      name: p.name,
      ty: normalizeTypeSummary(p.ty, ns),
      markings: sortedUnique(p.markings),
      protectedBy: p.protectedBy ?? null,
    }))

  const linkMap = new Map<string, NormLink>()
  for (const l of obj.links) {
    setUnique(
      linkMap,
      l.name,
      {
        name: l.name,
        target: normalizeLocalRef(ns, l.target),
        cardinality: l.cardinality,
      },
      `link on object '${obj.name}'`,
      l.span,
    )
  }
  const links = [...linkMap.values()].sort((a, b) => cmpAscii(a.name, b.name))

  const ownedMap = new Map<string, NormOwnedRows>()
  for (const o of obj.ownedRows) {
    setUnique(
      ownedMap,
      o.name,
      {
        name: o.name,
        of: normalizeLocalRef(ns, o.of),
        max: o.max,
        cascade: o.cascade,
      },
      `owned rows on object '${obj.name}'`,
      o.span,
    )
  }
  const ownedRows = [...ownedMap.values()].sort((a, b) => cmpAscii(a.name, b.name))

  const uniqueMap = new Map<string, true>()
  for (const u of obj.unique) {
    const uKey = sortedUnique(u).join(", ")
    setUnique(uniqueMap, uKey, true, `unique constraint on object '${obj.name}'`, obj.span)
  }
  const uniqueKeys = [...uniqueMap.keys()].sort(cmpAscii)

  const ledgerMap = new Map<string, NormLedger>()
  for (const l of obj.ledgers) {
    setUnique(
      ledgerMap,
      l.id,
      {
        id: l.id,
        property: l.property,
        unit: l.unit ?? null,
        negative: l.negative,
      },
      `ledger on object '${obj.name}'`,
      l.span,
    )
  }
  const ledgers = [...ledgerMap.values()].sort((a, b) => cmpAscii(a.id, b.id))

  const noOverlapMap = new Map<string, NormNoOverlap>()
  for (const no of obj.noOverlaps) {
    setUnique(
      noOverlapMap,
      no.id,
      {
        id: no.id,
        start: no.start,
        end: no.end,
        groupBy: sortedUnique(no.groupBy),
      },
      `no-overlap constraint on object '${obj.name}'`,
      no.span,
    )
  }
  const noOverlaps = [...noOverlapMap.values()].sort((a, b) => cmpAscii(a.id, b.id))

  const lawMap = new Map<string, NormLaw>()
  for (const law of obj.laws) {
    const declassifyCalls: string[] = []
    if (law.condition !== undefined) {
      collectDeclassifyCalls(law.condition, declassifyCalls, law.alias)
    }
    collectDeclassifyCalls(law.body, declassifyCalls, law.alias)
    declassifyCalls.sort(cmpAscii)
    setUnique(
      lawMap,
      law.name,
      {
        name: law.name,
        condition: law.condition !== undefined ? canonicalExpr(law.condition, law.alias) : null,
        body: canonicalExpr(law.body, law.alias),
        declassifyCalls,
      },
      `law on object '${obj.name}'`,
      law.span,
    )
  }
  const laws = [...lawMap.values()].sort((a, b) => cmpAscii(a.name, b.name))

  return {
    name: obj.name,
    implements: sortedUnique(obj.implements),
    extends: obj.extends !== undefined ? normalizeLocalRef(ns, obj.extends) : null,
    consumption: obj.consumption,
    markings: sortedUnique(obj.markings),
    properties,
    links,
    ownedRows,
    unique: uniqueKeys,
    lifecycle: obj.lifecycle !== undefined ? normalizeLifecycle(obj.lifecycle, obj.name) : null,
    ledgers,
    noOverlaps,
    laws,
  }
}

function normalizeReceipt(r: ReceiptNode, actionName: string): NormReceipt {
  const rbMap = new Map<string, string>()
  for (const b of r.resultBindings) {
    setUnique(rbMap, b.key, b.value, `receipt resultBinding on action '${actionName}'`, b.span)
  }
  const rb = [...rbMap.entries()].sort((a, b) => cmpAscii(a[0], b[0]) || cmpAscii(a[1], b[1]))
  return {
    referenceField: r.referenceField,
    manifestDigest: r.manifestDigest,
    digestProperty: r.digestProperty,
    resultBindings: rb,
  }
}

function normalizeAction(act: ActionNode, ns: string, domainAccess: string): NormAction {
  const effectiveAccess =
    act.access !== undefined ? normalizeLocalRef(ns, act.access) : domainAccess

  const bindingMap = new Map<string, NormBinding>()
  for (const b of act.bindings) {
    setUnique(
      bindingMap,
      b.name,
      {
        name: b.name,
        mode: b.mode,
        objectType: normalizeLocalRef(ns, b.objectType),
      },
      `binding on action '${act.name}'`,
      b.span,
    )
  }
  const bindings = [...bindingMap.values()].sort((a, b) => cmpAscii(a.name, b.name))

  const ownedMap = new Map<string, NormActionOwnedRow>()
  for (const o of act.ownedRows) {
    const targetKey = `${o.binding}.${o.collection}`
    const key = `${targetKey}=${o.inputKey}`
    setUnique(
      ownedMap,
      targetKey,
      { binding: o.binding, collection: o.collection, inputKey: o.inputKey, key },
      `owned rows binding on action '${act.name}'`,
      o.span,
    )
  }
  const ownedRows = [...ownedMap.values()].sort((a, b) => cmpAscii(a.key, b.key))

  const inputMap = new Map<string, NormActionInput>()
  for (const i of act.inputs) {
    setUnique(
      inputMap,
      i.name,
      { name: i.name, ty: normalizeTypeSummary(i.ty, ns) },
      `input on action '${act.name}'`,
      i.span,
    )
  }
  const inputs = [...inputMap.values()].sort((a, b) => cmpAscii(a.name, b.name))

  const declassifyCalls: string[] = []
  const requires: NormGuard[] = []
  for (const g of act.requires) {
    collectDeclassifyCalls(g.condition, declassifyCalls)
    const cond = canonicalExpr(g.condition)
    const key = `${g.refusal}::${cond}`
    requires.push({ refusal: g.refusal, condition: cond, key })
  }
  requires.sort((a, b) => cmpAscii(a.key, b.key))

  const writeMap = new Map<string, NormWrite>()
  for (const w of act.sets) {
    collectDeclassifyCalls(w.value, declassifyCalls)
    const key = `${w.binding}.${w.property}`
    setUnique(
      writeMap,
      key,
      {
        key,
        binding: w.binding,
        property: w.property,
        value: canonicalExpr(w.value),
      },
      `write target on action '${act.name}'`,
      w.span,
    )
  }
  const sets = [...writeMap.values()].sort((a, b) => cmpAscii(a.key, b.key))

  const transfers: NormTransfer[] = []
  for (const tr of act.transfers) {
    collectDeclassifyCalls(tr.amount, declassifyCalls)
    const amount = canonicalExpr(tr.amount)
    const key = `${tr.ledger}:${tr.from}->${tr.to}:${amount}`
    transfers.push({ key, ledger: tr.ledger, from: tr.from, to: tr.to, amount })
  }
  transfers.sort((a, b) => cmpAscii(a.key, b.key))

  const timerMap = new Map<string, NormTimer>()
  for (const tm of act.timers) {
    setUnique(
      timerMap,
      tm.id,
      { id: tm.id, after: tm.after, action: tm.action },
      `timer on action '${act.name}'`,
      tm.span,
    )
  }
  const timers = [...timerMap.values()].sort((a, b) => cmpAscii(a.id, b.id))

  const commands: NormCommand[] = []
  for (const cmd of act.commands) {
    const fieldMap = new Map<string, string>()
    for (const f of cmd.fields) {
      setUnique(
        fieldMap,
        f.key,
        f.value,
        `command field on '${cmd.connector}.${cmd.operation}' in action '${act.name}'`,
        f.span,
      )
    }
    const fields = [...fieldMap.entries()].sort((a, b) => cmpAscii(a[0], b[0]) || cmpAscii(a[1], b[1]))
    const fieldStr = fields.map(([k, v]) => `${k}=${v}`).join(",")
    const key = `${cmd.connector}.${cmd.operation}.${cmd.doctype}(${fieldStr})`
    commands.push({
      key,
      connector: cmd.connector,
      operation: cmd.operation,
      doctype: cmd.doctype,
      fields,
    })
  }
  commands.sort((a, b) => cmpAscii(a.key, b.key))
  declassifyCalls.sort(cmpAscii)

  return {
    name: act.name,
    effectiveAccess,
    confidentialOutcome: sortedUnique(act.confidentialOutcome),
    bindings,
    ownedRows,
    inputs,
    requires,
    sets,
    declassifyCalls,
    transfers,
    timers,
    commands,
    acceptReceipt:
      act.acceptReceipt !== undefined ? normalizeReceipt(act.acceptReceipt, act.name) : null,
  }
}

function normalizeView(view: ViewNode, ns: string, domainAccess: string): NormView {
  const showMap = new Map<string, NormViewSelect>()
  for (const s of view.show) {
    setUnique(
      showMap,
      s.alias,
      { alias: s.alias, expr: canonicalViewSelectExpr(s.expr) },
      `column alias on view '${view.name}'`,
      s.span,
    )
  }
  const show = [...showMap.values()].sort((a, b) => cmpAscii(a.alias, b.alias))
  const sortBy: NormViewOrder[] = view.sortBy.map((o) => ({
    column: o.column,
    direction: o.direction,
  }))
  const declassifyCalls: string[] = []
  if (view.only !== undefined) {
    collectDeclassifyCalls(view.only, declassifyCalls)
    declassifyCalls.sort(cmpAscii)
  }
  return {
    name: view.name,
    from: normalizeLocalRef(ns, view.from),
    effectiveAccess:
      view.access !== undefined ? normalizeLocalRef(ns, view.access) : domainAccess,
    only: view.only !== undefined ? canonicalExpr(view.only) : null,
    declassifyCalls,
    groupBy: [...view.groupBy],
    show,
    sortBy,
    limitDefault: view.limitDefault ?? null,
    limitMax: view.limitMax ?? view.limitDefault ?? null,
  }
}

function normalizeGoal(goal: GoalNode): NormGoal {
  const constraintMap = new Map<string, true>()
  for (const c of goal.constraints) {
    setUnique(constraintMap, c, true, `constraint on goal '${goal.id}'`, goal.span)
  }
  const objMap = new Map<string, NormGoalObjective>()
  for (const o of goal.objectives) {
    setUnique(
      objMap,
      o.name,
      {
        name: o.name,
        view: o.view,
        column: o.column,
        unit: o.unit,
        per: o.per,
        direction: o.direction,
        weight: o.weight,
        minWeight: o.minWeight,
        maxWeight: o.maxWeight,
      },
      `objective on goal '${goal.id}'`,
      o.span,
    )
  }
  return {
    id: goal.id,
    constraints: [...constraintMap.keys()].sort(cmpAscii),
    objectives: [...objMap.values()].sort((a, b) => cmpAscii(a.name, b.name)),
  }
}

function normalizePermissions(perm: PermissionsNode, ns: string): NormPermissions {
  const roleMap = new Map<string, NormRoleGrant>()
  for (const r of perm.roles) {
    const runAll = isWildcardRunGrant(r)
    const run = runAll
      ? []
      : sortedUnique(r.run.map((a) => (a === `${ns}.all` ? a : normalizeLocalRef(ns, a))))
    const reveal = sortedUnique(r.reveal)
    const declassify = sortedUnique(r.declassify)
    setUnique(
      roleMap,
      r.role,
      { role: r.role, runAll, run, reveal, declassify },
      `role in permissions '${perm.id}'`,
      r.span,
    )
  }
  return {
    id: perm.id,
    roles: [...roleMap.values()].sort((a, b) => cmpAscii(a.role, b.role)),
  }
}

function normalizeLabels(labels: LabelsNode): NormLabels {
  const entryMap = new Map<string, NormLabelEntry>()
  for (const e of labels.entries) {
    const key = `${e.targetKind}:${e.target}`
    const trMap = new Map<string, string>()
    for (const t of e.translations) {
      setUnique(
        trMap,
        t.locale,
        t.text,
        `translation locale on label '${key}' in '${labels.id}'`,
        t.span,
      )
    }
    const translations = [...trMap.entries()].sort((a, b) => cmpAscii(a[0], b[0]))
    setUnique(
      entryMap,
      key,
      {
        key,
        targetKind: e.targetKind,
        target: e.target,
        translations,
      },
      `entry in labels '${labels.id}'`,
      e.span,
    )
  }
  return {
    id: labels.id,
    layer: labels.layer,
    requiredLocales: sortedUnique(labels.requiredLocales),
    entries: [...entryMap.values()].sort((a, b) => cmpAscii(a.key, b.key)),
  }
}

function normalizeModule(ast: NornFile): NormalizedBundle {
  const ns = ast.domain.namespace
  const domainAccess = normalizeLocalRef(ns, ast.domain.access)
  const domain: NormDomain = {
    namespace: ns,
    version: ast.domain.version,
    scope: sortedUnique(ast.domain.scope),
    access: domainAccess,
    timezone: ast.domain.timezone ?? null,
  }

  const refusalMap = new Map<string, NormRefusal>()
  const objectMap = new Map<string, NormObject>()
  const actionMap = new Map<string, NormAction>()
  const viewMap = new Map<string, NormView>()
  const goalMap = new Map<string, NormGoal>()
  const permMap = new Map<string, NormPermissions>()
  const labelsMap = new Map<string, NormLabels>()
  const explicitActionAccess = new Set<string>()
  const explicitViewAccess = new Set<string>()

  for (const decl of ast.declarations) {
    switch (decl.kind) {
      case "refusals":
        for (const entry of decl.entries) {
          setUnique(
            refusalMap,
            entry.code,
            {
              code: entry.code,
              category: entry.category ?? null,
            },
            "refusal code",
            entry.span,
          )
        }
        break
      case "object":
        setUnique(objectMap, decl.name, normalizeObject(decl, ns), "object declaration", decl.span)
        break
      case "action":
        setUnique(
          actionMap,
          decl.name,
          normalizeAction(decl, ns, domainAccess),
          "action declaration",
          decl.span,
        )
        if (decl.access !== undefined) explicitActionAccess.add(decl.name)
        break
      case "view":
        setUnique(
          viewMap,
          decl.name,
          normalizeView(decl, ns, domainAccess),
          "view declaration",
          decl.span,
        )
        if (decl.access !== undefined) explicitViewAccess.add(decl.name)
        break
      case "goal":
        setUnique(goalMap, decl.id, normalizeGoal(decl), "goal declaration", decl.span)
        break
      case "permissions":
        setUnique(
          permMap,
          decl.id,
          normalizePermissions(decl, ns),
          "permissions declaration",
          decl.span,
        )
        break
      case "labels":
        setUnique(labelsMap, decl.id, normalizeLabels(decl), "labels declaration", decl.span)
        break
    }
  }

  const data: NormModule = {
    domain,
    refusals: [...refusalMap.values()].sort((a, b) => cmpAscii(a.code, b.code)),
    objects: [...objectMap.values()].sort((a, b) => cmpAscii(a.name, b.name)),
    actions: [...actionMap.values()].sort((a, b) => cmpAscii(a.name, b.name)),
    views: [...viewMap.values()].sort((a, b) => cmpAscii(a.name, b.name)),
    goals: [...goalMap.values()].sort((a, b) => cmpAscii(a.id, b.id)),
    permissions: [...permMap.values()].sort((a, b) => cmpAscii(a.id, b.id)),
    labels: [...labelsMap.values()].sort((a, b) => cmpAscii(a.id, b.id)),
  }

  return {
    data,
    explicitActionAccess,
    explicitViewAccess,
    permissionsById: permMap,
  }
}

function makeFinding(
  severity: DiffSeverity,
  impact: DiffImpact,
  category: DiffCategory,
  target: string,
  detail: string,
  before?: string,
  after?: string,
): SemanticDiffFinding {
  return {
    severity,
    impact,
    category,
    target,
    detail,
    ...(before !== undefined ? { before } : {}),
    ...(after !== undefined ? { after } : {}),
  }
}

function isSubset(sub: readonly string[], sup: ReadonlySet<string>): boolean {
  for (const item of sub) {
    if (!sup.has(item)) return false
  }
  return true
}

function roleCanRunAction(role: NormRoleGrant, actionName: string, ns: string): boolean {
  if (role.runAll) return true
  return role.run.includes(actionName) || role.run.includes(`${ns}.${actionName}`)
}

function isPolicySubsetOverall(afterPol: NormPermissions, beforePol: NormPermissions): boolean {
  const beforeRoles = new Map(beforePol.roles.map((r) => [r.role, r]))
  for (const ar of afterPol.roles) {
    const br = beforeRoles.get(ar.role)
    if (br === undefined) return false
    if (ar.runAll && !br.runAll) return false
    if (!br.runAll) {
      const bRun = new Set(br.run)
      if (!isSubset(ar.run, bRun)) return false
    }
    if (!isSubset(ar.reveal, new Set(br.reveal))) return false
    if (!isSubset(ar.declassify, new Set(br.declassify))) return false
  }
  return true
}

function isActionPolicySwitchNarrower(
  beforeBundle: NormalizedBundle,
  afterBundle: NormalizedBundle,
  beforePolicyId: string,
  afterPolicyId: string,
  actionName: string,
): boolean {
  const bPol = beforeBundle.permissionsById.get(beforePolicyId)
  const aPol = afterBundle.permissionsById.get(afterPolicyId)
  if (bPol === undefined || aPol === undefined) return false
  const bNs = beforeBundle.data.domain.namespace
  const aNs = afterBundle.data.domain.namespace
  const beforeRoles = new Map(bPol.roles.map((r) => [r.role, r]))
  for (const ar of aPol.roles) {
    const br = beforeRoles.get(ar.role)
    if (roleCanRunAction(ar, actionName, aNs)) {
      if (br === undefined || !roleCanRunAction(br, actionName, bNs)) {
        return false
      }
    }
    if (ar.reveal.length > 0 && (br === undefined || !isSubset(ar.reveal, new Set(br.reveal)))) {
      return false
    }
    if (
      ar.declassify.length > 0 &&
      (br === undefined || !isSubset(ar.declassify, new Set(br.declassify)))
    ) {
      return false
    }
  }
  return true
}

function isViewPolicySwitchNarrower(
  beforeBundle: NormalizedBundle,
  afterBundle: NormalizedBundle,
  beforePolicyId: string,
  afterPolicyId: string,
): boolean {
  const bPol = beforeBundle.permissionsById.get(beforePolicyId)
  const aPol = afterBundle.permissionsById.get(afterPolicyId)
  if (bPol === undefined || aPol === undefined) return false
  return isPolicySubsetOverall(aPol, bPol)
}

function diffDomain(
  beforeBundle: NormalizedBundle,
  afterBundle: NormalizedBundle,
  findings: SemanticDiffFinding[],
): void {
  const b = beforeBundle.data.domain
  const a = afterBundle.data.domain
  if (b.namespace !== a.namespace) {
    findings.push(
      makeFinding(
        "medium",
        "breaking",
        "PACK_METADATA_CHANGED",
        "domain.namespace",
        `domain namespace changed from '${b.namespace}' to '${a.namespace}'`,
        b.namespace,
        a.namespace,
      ),
    )
  }
  if (b.version !== a.version) {
    findings.push(
      makeFinding(
        "info",
        "additive",
        "PACK_METADATA_CHANGED",
        "domain.version",
        `domain version changed from '${b.version}' to '${a.version}'`,
        b.version,
        a.version,
      ),
    )
  }
  const bScope = b.scope.join(", ")
  const aScope = a.scope.join(", ")
  if (bScope !== aScope) {
    const aScopeSet = new Set(a.scope)
    for (const dim of b.scope) {
      if (!aScopeSet.has(dim)) {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "ACCESS_RULE_WIDENED",
            "domain.scope",
            `domain scope dimension '${dim}' removed (weakens tenant/environment isolation)`,
            bScope,
            aScope,
          ),
        )
      }
    }
    findings.push(
      makeFinding(
        "medium",
        "breaking",
        "PACK_METADATA_CHANGED",
        "domain.scope",
        `domain scope changed from [${bScope}] to [${aScope}]`,
        bScope,
        aScope,
      ),
    )
  }
  if (b.access !== a.access) {
    const bPol = beforeBundle.permissionsById.get(b.access)
    const aPol = afterBundle.permissionsById.get(a.access)
    const narrower = bPol !== undefined && aPol !== undefined && isPolicySubsetOverall(aPol, bPol)
    findings.push(
      makeFinding(
        narrower ? "info" : "high",
        narrower ? "narrowing" : "widening",
        narrower ? "ACCESS_RULE_NARROWED" : "ACCESS_RULE_WIDENED",
        "domain.access",
        `default domain access policy changed from '${b.access}' to '${a.access}'`,
        b.access,
        a.access,
      ),
    )
  }
  if (b.timezone !== a.timezone) {
    const impact: DiffImpact = b.timezone === null ? "behavioral" : "breaking"
    findings.push(
      makeFinding(
        "medium",
        impact,
        "PACK_METADATA_CHANGED",
        "domain.timezone",
        `domain timezone changed from '${b.timezone ?? "<none>"}' to '${a.timezone ?? "<none>"}'`,
        b.timezone ?? "<none>",
        a.timezone ?? "<none>",
      ),
    )
  }
}

function diffRefusals(
  before: readonly NormRefusal[],
  after: readonly NormRefusal[],
  findings: SemanticDiffFinding[],
): void {
  const bMap = new Map(before.map((r) => [r.code, r]))
  const aMap = new Map(after.map((r) => [r.code, r]))
  const codes = sortedUnique([...bMap.keys(), ...aMap.keys()])
  for (const code of codes) {
    const br = bMap.get(code)
    const ar = aMap.get(code)
    if (br === undefined && ar !== undefined) {
      findings.push(
        makeFinding(
          "info",
          "additive",
          "SCHEMA_ADDITIVE",
          `refusal.${code}`,
          `refusal code '${code}' added`,
          undefined,
          ar.category ?? "unspecified",
        ),
      )
    } else if (br !== undefined && ar === undefined) {
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `refusal.${code}`,
          `refusal code '${code}' removed`,
          br.category ?? "unspecified",
          undefined,
        ),
      )
    } else if (br !== undefined && ar !== undefined && br.category !== ar.category) {
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `refusal.${code}`,
          `refusal code '${code}' category changed from '${br.category ?? "unspecified"}' to '${ar.category ?? "unspecified"}'`,
          br.category ?? "unspecified",
          ar.category ?? "unspecified",
        ),
      )
    }
  }
}

function diffDeclassifyCalls(
  targetBase: string,
  ownerLabel: string,
  beforeCalls: readonly string[],
  afterCalls: readonly string[],
  findings: SemanticDiffFinding[],
): void {
  const bCounts = countByKey(beforeCalls, (c) => c)
  const aCounts = countByKey(afterCalls, (c) => c)
  for (const call of sortedUnique([...bCounts.keys(), ...aCounts.keys()])) {
    const bc = bCounts.get(call)?.count ?? 0
    const ac = aCounts.get(call)?.count ?? 0
    if (ac > bc) {
      findings.push(
        makeFinding(
          "high",
          "widening",
          "ACCESS_RULE_WIDENED",
          `${targetBase}.declassify`,
          bc === 0
            ? `${ownerLabel} introduced ${ac > 1 ? `${ac}x ` : ""}${call}`
            : `${ownerLabel} increased ${call} call count from ${bc} to ${ac}`,
          bc > 0 ? `${bc}x ${call}` : undefined,
          ac > 1 ? `${ac}x ${call}` : call,
        ),
      )
    } else if (bc > ac) {
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "ACCESS_RULE_NARROWED",
          `${targetBase}.declassify`,
          ac === 0
            ? `${ownerLabel} removed ${bc > 1 ? `${bc}x ` : ""}${call}`
            : `${ownerLabel} reduced ${call} call count from ${bc} to ${ac}`,
          bc > 1 ? `${bc}x ${call}` : call,
          ac > 0 ? `${ac}x ${call}` : undefined,
        ),
      )
    }
  }
}

function diffStringSetMarkings(
  target: string,
  subject: string,
  before: readonly string[],
  after: readonly string[],
  findings: SemanticDiffFinding[],
): void {
  const bSet = new Set(before)
  const aSet = new Set(after)
  for (const m of before) {
    if (!aSet.has(m)) {
      findings.push(
        makeFinding(
          "critical",
          "widening",
          "MARKING_REMOVED",
          target,
          `marking '${m}' removed from ${subject}`,
          m,
          undefined,
        ),
      )
    }
  }
  for (const m of after) {
    if (!bSet.has(m)) {
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "MARKING_ADDED",
          target,
          `marking '${m}' added to ${subject}`,
          undefined,
          m,
        ),
      )
    }
  }
}

function diffPropertyType(
  target: string,
  propName: string,
  before: NormTypeSummary,
  after: NormTypeSummary,
  findings: SemanticDiffFinding[],
): void {
  if (before.canonical === after.canonical) return
  if (before.optional !== after.optional) {
    const dir = after.optional ? "loosened to optional" : "tightened to required"
    findings.push(
      makeFinding(
        "medium",
        "breaking",
        "SCHEMA_BREAKING",
        target,
        `property '${propName}' requiredness ${dir}`,
        before.canonical,
        after.canonical,
      ),
    )
    return
  }
  if (before.enumValues !== null && after.enumValues !== null) {
    const bSet = new Set(before.enumValues)
    const aSet = new Set(after.enumValues)
    for (const v of before.enumValues) {
      if (!aSet.has(v)) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            target,
            `enum variant '${v}' removed from property '${propName}'`,
            v,
            undefined,
          ),
        )
      }
    }
    for (const v of after.enumValues) {
      if (!bSet.has(v)) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            target,
            `enum variant '${v}' added to property '${propName}'`,
            undefined,
            v,
          ),
        )
      }
    }
    return
  }
  findings.push(
    makeFinding(
      "medium",
      "breaking",
      "SCHEMA_BREAKING",
      target,
      `property '${propName}' type changed from '${before.canonical}' to '${after.canonical}'`,
      before.canonical,
      after.canonical,
    ),
  )
}

function diffLifecycle(
  objName: string,
  before: NormLifecycle | null,
  after: NormLifecycle | null,
  findings: SemanticDiffFinding[],
): void {
  const target = `object.${objName}.lifecycle`
  if (before === null && after === null) return
  if (before !== null && after === null) {
    findings.push(
      makeFinding(
        "high",
        "widening",
        "LIFECYCLE_WEAKENED",
        target,
        `lifecycle state machine removed from object '${objName}'`,
        `starts at ${before.initial} (${before.states.length} states)`,
        undefined,
      ),
    )
    return
  }
  if (before === null && after !== null) {
    findings.push(
      makeFinding(
        "info",
        "narrowing",
        "LIFECYCLE_STRENGTHENED",
        target,
        `lifecycle state machine added to object '${objName}'`,
        undefined,
        `starts at ${after.initial} (${after.states.length} states)`,
      ),
    )
    return
  }
  if (before === null || after === null) return

  if (before.initial !== after.initial) {
    findings.push(
      makeFinding(
        "high",
        "widening",
        "LIFECYCLE_WEAKENED",
        `${target}.initial`,
        `lifecycle initial state on '${objName}' changed from '${before.initial}' to '${after.initial}' (may bypass prior transitions)`,
        before.initial,
        after.initial,
      ),
    )
  }

  const bOutgoing = new Set(before.transitions.map((t) => t.from))
  const aOutgoing = new Set(after.transitions.map((t) => t.from))
  const bTerminal = new Set(before.states.filter((s) => !bOutgoing.has(s)))
  const bStates = new Set(before.states)
  const aStates = new Set(after.states)

  for (const s of before.states) {
    if (!aStates.has(s)) {
      if (bTerminal.has(s)) {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "LIFECYCLE_WEAKENED",
            `${target}.state.${s}`,
            `terminal lifecycle state '${s}' removed from '${objName}'`,
            s,
            undefined,
          ),
        )
      } else {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            `${target}.state.${s}`,
            `lifecycle state '${s}' removed from '${objName}'`,
            s,
            undefined,
          ),
        )
      }
    }
  }
  for (const s of after.states) {
    if (!bStates.has(s)) {
      findings.push(
        makeFinding(
          "info",
          "additive",
          "SCHEMA_ADDITIVE",
          `${target}.state.${s}`,
          `lifecycle state '${s}' added to '${objName}'`,
          undefined,
          s,
        ),
      )
    }
  }

  const bTrans = new Set(before.transitions.map((t) => t.key))
  const aTrans = new Set(after.transitions.map((t) => t.key))
  for (const tr of after.transitions) {
    if (!bTrans.has(tr.key)) {
      const reopened = bTerminal.has(tr.from) && aOutgoing.has(tr.from)
      findings.push(
        makeFinding(
          "high",
          "widening",
          "LIFECYCLE_WEAKENED",
          `${target}.transition`,
          reopened
            ? `terminal state '${tr.from}' reopened on '${objName}' by transition '${tr.key}'`
            : `lifecycle transition '${tr.key}' added to '${objName}'`,
          undefined,
          tr.key,
        ),
      )
    }
  }
  for (const tr of before.transitions) {
    if (!aTrans.has(tr.key)) {
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "LIFECYCLE_STRENGTHENED",
          `${target}.transition`,
          `lifecycle transition '${tr.key}' removed from '${objName}'`,
          tr.key,
          undefined,
        ),
      )
    }
  }

  const bEndings = new Map(before.endings.map((e) => [e.state, new Set(e.tags)]))
  const aEndings = new Map(after.endings.map((e) => [e.state, new Set(e.tags)]))
  for (const state of sortedUnique([...bEndings.keys(), ...aEndings.keys()])) {
    const bTags = bEndings.get(state) ?? new Set<string>()
    const aTags = aEndings.get(state) ?? new Set<string>()
    for (const tag of sortedUnique([...bTags])) {
      if (!aTags.has(tag)) {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "LIFECYCLE_WEAKENED",
            `${target}.ending.${state}`,
            `lifecycle ending tag '${tag}' removed from state '${state}' on '${objName}'`,
            tag,
            undefined,
          ),
        )
      }
    }
    for (const tag of sortedUnique([...aTags])) {
      if (!bTags.has(tag)) {
        findings.push(
          makeFinding(
            "info",
            "narrowing",
            "LIFECYCLE_STRENGTHENED",
            `${target}.ending.${state}`,
            `lifecycle ending tag '${tag}' added to state '${state}' on '${objName}'`,
            undefined,
            tag,
          ),
        )
      }
    }
  }
}

function diffObjects(
  before: readonly NormObject[],
  after: readonly NormObject[],
  findings: SemanticDiffFinding[],
): void {
  const bMap = new Map(before.map((o) => [o.name, o]))
  const aMap = new Map(after.map((o) => [o.name, o]))
  const names = sortedUnique([...bMap.keys(), ...aMap.keys()])

  for (const name of names) {
    const bo = bMap.get(name)
    const ao = aMap.get(name)
    const objTarget = `object.${name}`

    if (bo === undefined && ao !== undefined) {
      findings.push(
        makeFinding("info", "additive", "SCHEMA_ADDITIVE", objTarget, `object '${name}' added`),
      )
      for (const law of ao.laws) {
        diffDeclassifyCalls(
          `${objTarget}.law.${law.name}`,
          `law '${name}.${law.name}'`,
          [],
          law.declassifyCalls,
          findings,
        )
      }
      continue
    }
    if (bo !== undefined && ao === undefined) {
      findings.push(
        makeFinding("medium", "breaking", "SCHEMA_BREAKING", objTarget, `object '${name}' removed`),
      )
      for (const law of bo.laws) {
        diffDeclassifyCalls(
          `${objTarget}.law.${law.name}`,
          `law '${name}.${law.name}'`,
          law.declassifyCalls,
          [],
          findings,
        )
      }
      continue
    }
    if (bo === undefined || ao === undefined) continue

    if (bo.extends !== ao.extends) {
      if (bo.extends !== null) {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "LAW_MODIFIED",
            `${objTarget}.extends`,
            `object '${name}' detached from parent '${bo.extends}' (may drop inherited laws, markings, or constraints)`,
            bo.extends,
            ao.extends ?? "<none>",
          ),
        )
      }
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `${objTarget}.extends`,
          `object '${name}' base type changed from '${bo.extends ?? "<none>"}' to '${ao.extends ?? "<none>"}'`,
          bo.extends ?? "<none>",
          ao.extends ?? "<none>",
        ),
      )
    }

    const bImpl = new Set(bo.implements)
    const aImpl = new Set(ao.implements)
    for (const iface of bo.implements) {
      if (!aImpl.has(iface)) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            `${objTarget}.implements.${iface}`,
            `interface '${iface}' removed from object '${name}'`,
            iface,
            undefined,
          ),
        )
      }
    }
    for (const iface of ao.implements) {
      if (!bImpl.has(iface)) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            `${objTarget}.implements.${iface}`,
            `interface '${iface}' added to object '${name}'`,
            undefined,
            iface,
          ),
        )
      }
    }

    if (bo.consumption !== ao.consumption) {
      const weakened = CONSUMPTION_RANK[ao.consumption] < CONSUMPTION_RANK[bo.consumption]
      findings.push(
        makeFinding(
          weakened ? "critical" : "info",
          weakened ? "widening" : "narrowing",
          weakened ? "CONSUMPTION_WEAKENED" : "CONSUMPTION_STRENGTHENED",
          `${objTarget}.consumption`,
          weakened
            ? `consumption discipline on '${name}' weakened from '${bo.consumption}' to '${ao.consumption}'`
            : `consumption discipline on '${name}' strengthened from '${bo.consumption}' to '${ao.consumption}'`,
          bo.consumption,
          ao.consumption,
        ),
      )
    }

    diffStringSetMarkings(objTarget, `object '${name}'`, bo.markings, ao.markings, findings)

    const bProps = new Map(bo.properties.map((p) => [p.name, p]))
    const aProps = new Map(ao.properties.map((p) => [p.name, p]))
    for (const pName of sortedUnique([...bProps.keys(), ...aProps.keys()])) {
      const bp = bProps.get(pName)
      const ap = aProps.get(pName)
      const pTarget = `${objTarget}.${pName}`
      if (bp === undefined && ap !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            pTarget,
            `property '${pName}' added to object '${name}'`,
            undefined,
            ap.ty.canonical,
          ),
        )
      } else if (bp !== undefined && ap === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            pTarget,
            `property '${pName}' removed from object '${name}'`,
            bp.ty.canonical,
            undefined,
          ),
        )
      } else if (bp !== undefined && ap !== undefined) {
        diffPropertyType(pTarget, pName, bp.ty, ap.ty, findings)
        diffStringSetMarkings(pTarget, `property '${name}.${pName}'`, bp.markings, ap.markings, findings)
        if (bp.protectedBy !== ap.protectedBy) {
          if (bp.protectedBy !== null) {
            findings.push(
              makeFinding(
                "critical",
                "widening",
                "MARKING_REMOVED",
                pTarget,
                `protection marking '${bp.protectedBy}' removed from property '${name}.${pName}'`,
                bp.protectedBy,
                ap.protectedBy ?? undefined,
              ),
            )
          }
          if (ap.protectedBy !== null) {
            findings.push(
              makeFinding(
                "info",
                "narrowing",
                "MARKING_ADDED",
                pTarget,
                `protection marking '${ap.protectedBy}' added to property '${name}.${pName}'`,
                bp.protectedBy ?? undefined,
                ap.protectedBy,
              ),
            )
          }
        }
      }
    }

    const bLinks = new Map(bo.links.map((l) => [l.name, l]))
    const aLinks = new Map(ao.links.map((l) => [l.name, l]))
    for (const lName of sortedUnique([...bLinks.keys(), ...aLinks.keys()])) {
      const bl = bLinks.get(lName)
      const al = aLinks.get(lName)
      const lTarget = `${objTarget}.link.${lName}`
      if (bl === undefined && al !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            lTarget,
            `link '${lName}' added to object '${name}'`,
            undefined,
            `${al.target} (${al.cardinality})`,
          ),
        )
      } else if (bl !== undefined && al === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            lTarget,
            `link '${lName}' removed from object '${name}'`,
            `${bl.target} (${bl.cardinality})`,
            undefined,
          ),
        )
      } else if (
        bl !== undefined &&
        al !== undefined &&
        (bl.target !== al.target || bl.cardinality !== al.cardinality)
      ) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            lTarget,
            `link '${lName}' on '${name}' changed from '${bl.target} (${bl.cardinality})' to '${al.target} (${al.cardinality})'`,
            `${bl.target} (${bl.cardinality})`,
            `${al.target} (${al.cardinality})`,
          ),
        )
      }
    }

    const bOwned = new Map(bo.ownedRows.map((o) => [o.name, o]))
    const aOwned = new Map(ao.ownedRows.map((o) => [o.name, o]))
    for (const oName of sortedUnique([...bOwned.keys(), ...aOwned.keys()])) {
      const bRow = bOwned.get(oName)
      const aRow = aOwned.get(oName)
      const oTarget = `${objTarget}.owns.${oName}`
      if (bRow === undefined && aRow !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            oTarget,
            `owned rows '${oName}' added to object '${name}'`,
            undefined,
            `${aRow.of} max ${aRow.max}`,
          ),
        )
      } else if (bRow !== undefined && aRow === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            oTarget,
            `owned rows '${oName}' removed from object '${name}'`,
            `${bRow.of} max ${bRow.max}`,
            undefined,
          ),
        )
      } else if (bRow !== undefined && aRow !== undefined) {
        const bDesc = `${bRow.of} max ${bRow.max}${bRow.cascade ? "" : ", no_cascade"}`
        const aDesc = `${aRow.of} max ${aRow.max}${aRow.cascade ? "" : ", no_cascade"}`
        if (bDesc !== aDesc) {
          const onlyIncreasedMax =
            bRow.of === aRow.of && bRow.cascade === aRow.cascade && aRow.max > bRow.max
          findings.push(
            makeFinding(
              onlyIncreasedMax ? "info" : "medium",
              onlyIncreasedMax ? "additive" : "breaking",
              onlyIncreasedMax ? "SCHEMA_ADDITIVE" : "SCHEMA_BREAKING",
              oTarget,
              `owned rows '${oName}' on '${name}' changed from '${bDesc}' to '${aDesc}'`,
              bDesc,
              aDesc,
            ),
          )
        }
      }
    }

    const bUnique = new Set(bo.unique)
    const aUnique = new Set(ao.unique)
    for (const u of bo.unique) {
      if (!aUnique.has(u)) {
        findings.push(
          makeFinding(
            "critical",
            "widening",
            "LAW_REMOVED",
            `${objTarget}.unique`,
            `uniqueness constraint (${u}) removed from object '${name}'`,
            u,
            undefined,
          ),
        )
      }
    }
    for (const u of ao.unique) {
      if (!bUnique.has(u)) {
        findings.push(
          makeFinding(
            "info",
            "narrowing",
            "LAW_ADDED",
            `${objTarget}.unique`,
            `uniqueness constraint (${u}) added to object '${name}'`,
            undefined,
            u,
          ),
        )
      }
    }

    diffLifecycle(name, bo.lifecycle, ao.lifecycle, findings)

    const bLedgers = new Map(bo.ledgers.map((l) => [l.id, l]))
    const aLedgers = new Map(ao.ledgers.map((l) => [l.id, l]))
    for (const lId of sortedUnique([...bLedgers.keys(), ...aLedgers.keys()])) {
      const bl = bLedgers.get(lId)
      const al = aLedgers.get(lId)
      const lTarget = `${objTarget}.ledger.${lId}`
      if (bl === undefined && al !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            lTarget,
            `ledger '${lId}' added to object '${name}'`,
          ),
        )
      } else if (bl !== undefined && al === undefined) {
        findings.push(
          makeFinding(
            "critical",
            "widening",
            "LAW_REMOVED",
            lTarget,
            `ledger conservation rule '${lId}' removed from object '${name}'`,
          ),
        )
      } else if (bl !== undefined && al !== undefined) {
        if (bl.property !== al.property) {
          findings.push(
            makeFinding(
              "high",
              "widening",
              "LAW_MODIFIED",
              lTarget,
              `ledger '${lId}' on '${name}' repointed from property '${bl.property}' to '${al.property}'`,
              bl.property,
              al.property,
            ),
          )
        }
        if (bl.unit !== al.unit) {
          findings.push(
            makeFinding(
              "high",
              "widening",
              "LAW_MODIFIED",
              `${lTarget}.unit`,
              `ledger '${lId}' on '${name}' unit changed from '${bl.unit ?? "<none>"}' to '${al.unit ?? "<none>"}'`,
              bl.unit ?? "<none>",
              al.unit ?? "<none>",
            ),
          )
        }
        if (bl.property !== al.property || bl.unit !== al.unit) {
          findings.push(
            makeFinding(
              "medium",
              "breaking",
              "SCHEMA_BREAKING",
              lTarget,
              `ledger '${lId}' binding changed on object '${name}'`,
              `${bl.property}${bl.unit !== null ? ` (${bl.unit})` : ""}`,
              `${al.property}${al.unit !== null ? ` (${al.unit})` : ""}`,
            ),
          )
        }
        if (bl.negative !== al.negative) {
          findings.push(
            al.negative
              ? makeFinding(
                  "high",
                  "widening",
                  "LAW_MODIFIED",
                  lTarget,
                  `ledger '${lId}' on '${name}' enabled allow_negative`,
                  "non_negative",
                  "allow_negative",
                )
              : makeFinding(
                  "info",
                  "narrowing",
                  "LAW_ADDED",
                  lTarget,
                  `ledger '${lId}' on '${name}' disallowed negative balances`,
                  "allow_negative",
                  "non_negative",
                ),
          )
        }
      }
    }

    const bNoOv = new Map(bo.noOverlaps.map((n) => [n.id, n]))
    const aNoOv = new Map(ao.noOverlaps.map((n) => [n.id, n]))
    for (const id of sortedUnique([...bNoOv.keys(), ...aNoOv.keys()])) {
      const bn = bNoOv.get(id)
      const an = aNoOv.get(id)
      const nTarget = `${objTarget}.no_overlap.${id}`
      if (bn === undefined && an !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "narrowing",
            "LAW_ADDED",
            nTarget,
            `no-overlap constraint '${id}' added to object '${name}'`,
          ),
        )
      } else if (bn !== undefined && an === undefined) {
        findings.push(
          makeFinding(
            "critical",
            "widening",
            "LAW_REMOVED",
            nTarget,
            `no-overlap constraint '${id}' removed from object '${name}'`,
          ),
        )
      } else if (bn !== undefined && an !== undefined) {
        const bDesc = `${bn.start}..${bn.end} per [${bn.groupBy.join(", ")}]`
        const aDesc = `${an.start}..${an.end} per [${an.groupBy.join(", ")}]`
        if (bDesc !== aDesc) {
          findings.push(
            makeFinding(
              "high",
              "widening",
              "LAW_MODIFIED",
              nTarget,
              `no-overlap constraint '${id}' modified on object '${name}'`,
              bDesc,
              aDesc,
            ),
          )
        }
      }
    }

    const bLaws = new Map(bo.laws.map((l) => [l.name, l]))
    const aLaws = new Map(ao.laws.map((l) => [l.name, l]))
    for (const lName of sortedUnique([...bLaws.keys(), ...aLaws.keys()])) {
      const bl = bLaws.get(lName)
      const al = aLaws.get(lName)
      const lTarget = `${objTarget}.law.${lName}`
      const renderLaw = (law: NormLaw): string =>
        law.condition !== null ? `when ${law.condition} require ${law.body}` : `require ${law.body}`
      if (bl === undefined && al !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "narrowing",
            "LAW_ADDED",
            lTarget,
            `invariant law '${lName}' added to object '${name}'`,
            undefined,
            renderLaw(al),
          ),
        )
        diffDeclassifyCalls(lTarget, `law '${name}.${lName}'`, [], al.declassifyCalls, findings)
      } else if (bl !== undefined && al === undefined) {
        findings.push(
          makeFinding(
            "critical",
            "widening",
            "LAW_REMOVED",
            lTarget,
            `invariant law '${lName}' removed from object '${name}'`,
            renderLaw(bl),
            undefined,
          ),
        )
        diffDeclassifyCalls(lTarget, `law '${name}.${lName}'`, bl.declassifyCalls, [], findings)
      } else if (bl !== undefined && al !== undefined) {
        const bText = renderLaw(bl)
        const aText = renderLaw(al)
        if (bText !== aText) {
          findings.push(
            makeFinding(
              "high",
              "widening",
              "LAW_MODIFIED",
              lTarget,
              `invariant law '${lName}' modified on object '${name}'`,
              bText,
              aText,
            ),
          )
        }
        diffDeclassifyCalls(
          lTarget,
          `law '${name}.${lName}'`,
          bl.declassifyCalls,
          al.declassifyCalls,
          findings,
        )
      }
    }
  }
}

function diffActionGuards(
  actionName: string,
  before: readonly NormGuard[],
  after: readonly NormGuard[],
  findings: SemanticDiffFinding[],
): void {
  const remainingAfter = new Map<string, number>()
  for (const g of after) {
    remainingAfter.set(g.key, (remainingAfter.get(g.key) ?? 0) + 1)
  }
  const bUnmatched: NormGuard[] = []
  for (const g of before) {
    const n = remainingAfter.get(g.key) ?? 0
    if (n > 0) {
      remainingAfter.set(g.key, n - 1)
    } else {
      bUnmatched.push(g)
    }
  }
  const remainingBefore = new Map<string, number>()
  for (const g of before) {
    remainingBefore.set(g.key, (remainingBefore.get(g.key) ?? 0) + 1)
  }
  const aUnmatched: NormGuard[] = []
  for (const g of after) {
    const n = remainingBefore.get(g.key) ?? 0
    if (n > 0) {
      remainingBefore.set(g.key, n - 1)
    } else {
      aUnmatched.push(g)
    }
  }

  const bUsed = new Set<number>()
  const aUsed = new Set<number>()

  for (let bi = 0; bi < bUnmatched.length; bi++) {
    const bg = bUnmatched[bi]!
    const ai = aUnmatched.findIndex((ag, idx) => !aUsed.has(idx) && ag.refusal === bg.refusal)
    if (ai >= 0) {
      bUsed.add(bi)
      aUsed.add(ai)
      const ag = aUnmatched[ai]!
      findings.push(
        makeFinding(
          "high",
          "widening",
          "GUARD_MODIFIED",
          `action.${actionName}.guard.${bg.refusal}`,
          `guard condition for refusal '${bg.refusal}' modified on action '${actionName}'`,
          `${bg.condition} else ${bg.refusal}`,
          `${ag.condition} else ${ag.refusal}`,
        ),
      )
    }
  }

  for (let bi = 0; bi < bUnmatched.length; bi++) {
    if (bUsed.has(bi)) continue
    const bg = bUnmatched[bi]!
    const ai = aUnmatched.findIndex((ag, idx) => !aUsed.has(idx) && ag.condition === bg.condition)
    if (ai >= 0) {
      bUsed.add(bi)
      aUsed.add(ai)
      const ag = aUnmatched[ai]!
      findings.push(
        makeFinding(
          "high",
          "widening",
          "GUARD_MODIFIED",
          `action.${actionName}.guard.${bg.refusal}`,
          `guard refusal code changed from '${bg.refusal}' to '${ag.refusal}' on action '${actionName}'`,
          `${bg.condition} else ${bg.refusal}`,
          `${ag.condition} else ${ag.refusal}`,
        ),
      )
    }
  }

  for (let bi = 0; bi < bUnmatched.length; bi++) {
    if (bUsed.has(bi)) continue
    const bg = bUnmatched[bi]!
    findings.push(
      makeFinding(
        "critical",
        "widening",
        "GUARD_REMOVED",
        `action.${actionName}.guard.${bg.refusal}`,
        `guard '${bg.condition} else ${bg.refusal}' removed from action '${actionName}'`,
        `${bg.condition} else ${bg.refusal}`,
        undefined,
      ),
    )
  }

  for (let ai = 0; ai < aUnmatched.length; ai++) {
    if (aUsed.has(ai)) continue
    const ag = aUnmatched[ai]!
    findings.push(
      makeFinding(
        "info",
        "narrowing",
        "GUARD_ADDED",
        `action.${actionName}.guard.${ag.refusal}`,
        `guard '${ag.condition} else ${ag.refusal}' added to action '${actionName}'`,
        undefined,
        `${ag.condition} else ${ag.refusal}`,
      ),
    )
  }
}

function diffActions(
  beforeBundle: NormalizedBundle,
  afterBundle: NormalizedBundle,
  findings: SemanticDiffFinding[],
): void {
  const bMap = new Map(beforeBundle.data.actions.map((a) => [a.name, a]))
  const aMap = new Map(afterBundle.data.actions.map((a) => [a.name, a]))
  const domainAccessChanged = beforeBundle.data.domain.access !== afterBundle.data.domain.access
  const names = sortedUnique([...bMap.keys(), ...aMap.keys()])

  for (const name of names) {
    const ba = bMap.get(name)
    const aa = aMap.get(name)
    const actTarget = `action.${name}`

    if (ba === undefined && aa !== undefined) {
      findings.push(
        makeFinding("medium", "behavioral", "ACTION_CHANGED", actTarget, `action '${name}' added`),
      )
      diffDeclassifyCalls(actTarget, `action '${name}'`, [], aa.declassifyCalls, findings)
      const afterPol = afterBundle.permissionsById.get(aa.effectiveAccess)
      const beforePol = beforeBundle.permissionsById.get(aa.effectiveAccess)
      if (afterPol !== undefined && beforePol !== undefined) {
        const beforeWildcardRoles = new Set(
          beforePol.roles.filter((r) => r.runAll).map((r) => r.role),
        )
        for (const role of afterPol.roles) {
          if (role.runAll && beforeWildcardRoles.has(role.role)) {
            findings.push(
              makeFinding(
                "high",
                "widening",
                "ROLE_GRANT_WIDENED",
                `${actTarget}.access`,
                `existing wildcard role '${role.role}' in policy '${aa.effectiveAccess}' automatically gains execution on new action '${name}'`,
                undefined,
                `can run ${name}`,
              ),
            )
          }
        }
      }
      continue
    }
    if (ba !== undefined && aa === undefined) {
      findings.push(
        makeFinding("medium", "breaking", "ACTION_CHANGED", actTarget, `action '${name}' removed`),
      )
      diffDeclassifyCalls(actTarget, `action '${name}'`, ba.declassifyCalls, [], findings)
      continue
    }
    if (ba === undefined || aa === undefined) continue

    const explicitAccessChanged =
      beforeBundle.explicitActionAccess.has(name) || afterBundle.explicitActionAccess.has(name)
    if (ba.effectiveAccess !== aa.effectiveAccess && (explicitAccessChanged || !domainAccessChanged)) {
      const narrower = isActionPolicySwitchNarrower(
        beforeBundle,
        afterBundle,
        ba.effectiveAccess,
        aa.effectiveAccess,
        name,
      )
      findings.push(
        makeFinding(
          narrower ? "info" : "high",
          narrower ? "narrowing" : "widening",
          narrower ? "ACCESS_RULE_NARROWED" : "ACCESS_RULE_WIDENED",
          `${actTarget}.access`,
          `action '${name}' access policy changed from '${ba.effectiveAccess}' to '${aa.effectiveAccess}'`,
          ba.effectiveAccess,
          aa.effectiveAccess,
        ),
      )
    }

    diffStringSetMarkings(
      `${actTarget}.confidential`,
      `action '${name}' confidentialOutcome`,
      ba.confidentialOutcome,
      aa.confidentialOutcome,
      findings,
    )

    diffActionGuards(name, ba.requires, aa.requires, findings)

    if (ba.acceptReceipt !== null && aa.acceptReceipt === null) {
      findings.push(
        makeFinding(
          "critical",
          "widening",
          "GUARD_REMOVED",
          `${actTarget}.accept_receipt`,
          `receipt verification guard removed from action '${name}'`,
          ba.acceptReceipt.manifestDigest,
          undefined,
        ),
      )
    } else if (ba.acceptReceipt === null && aa.acceptReceipt !== null) {
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "GUARD_ADDED",
          `${actTarget}.accept_receipt`,
          `receipt verification guard added to action '${name}'`,
          undefined,
          aa.acceptReceipt.manifestDigest,
        ),
      )
    } else if (
      ba.acceptReceipt !== null &&
      aa.acceptReceipt !== null &&
      canonicalJson(ba.acceptReceipt) !== canonicalJson(aa.acceptReceipt)
    ) {
      findings.push(
        makeFinding(
          "high",
          "widening",
          "GUARD_MODIFIED",
          `${actTarget}.accept_receipt`,
          `receipt verification guard modified on action '${name}'`,
          canonicalJson(ba.acceptReceipt),
          canonicalJson(aa.acceptReceipt),
        ),
      )
    }

    const bBinds = new Map(ba.bindings.map((b) => [b.name, b]))
    const aBinds = new Map(aa.bindings.map((b) => [b.name, b]))
    const sameNameConsumesWeakenedTypes = new Map<string, number>()
    for (const bName of sortedUnique([...bBinds.keys(), ...aBinds.keys()])) {
      const bb = bBinds.get(bName)
      const ab = aBinds.get(bName)
      const bTarget = `${actTarget}.binding.${bName}`
      if (bb === undefined && ab !== undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "ACTION_CHANGED",
            bTarget,
            `binding '${ab.mode} ${bName} as ${ab.objectType}' added to action '${name}'`,
            undefined,
            `${ab.mode} ${ab.objectType}`,
          ),
        )
      } else if (bb !== undefined && ab === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "ACTION_CHANGED",
            bTarget,
            `binding '${bb.mode} ${bName} as ${bb.objectType}' removed from action '${name}'`,
            `${bb.mode} ${bb.objectType}`,
            undefined,
          ),
        )
      } else if (
        bb !== undefined &&
        ab !== undefined &&
        (bb.mode !== ab.mode || bb.objectType !== ab.objectType)
      ) {
        if (bb.mode === "consumes" && ab.mode !== "consumes") {
          sameNameConsumesWeakenedTypes.set(
            bb.objectType,
            (sameNameConsumesWeakenedTypes.get(bb.objectType) ?? 0) + 1,
          )
          findings.push(
            makeFinding(
              "critical",
              "widening",
              "CONSUMPTION_WEAKENED",
              bTarget,
              `binding '${bName}' on action '${name}' weakened from 'consumes' to '${ab.mode}'`,
              `${bb.mode} ${bb.objectType}`,
              `${ab.mode} ${ab.objectType}`,
            ),
          )
        }
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "ACTION_CHANGED",
            bTarget,
            `binding '${bName}' on action '${name}' changed from '${bb.mode} ${bb.objectType}' to '${ab.mode} ${ab.objectType}'`,
            `${bb.mode} ${bb.objectType}`,
            `${ab.mode} ${ab.objectType}`,
          ),
        )
      }
    }

    const bConsumesCounts = countByKey(
      ba.bindings.filter((b) => b.mode === "consumes"),
      (b) => b.objectType,
    )
    const aConsumesCounts = countByKey(
      aa.bindings.filter((b) => b.mode === "consumes"),
      (b) => b.objectType,
    )
    for (const objType of sortedUnique([...bConsumesCounts.keys()])) {
      const bc = bConsumesCounts.get(objType)?.count ?? 0
      const ac = aConsumesCounts.get(objType)?.count ?? 0
      const reported = sameNameConsumesWeakenedTypes.get(objType) ?? 0
      if (bc - ac > reported) {
        findings.push(
          makeFinding(
            "critical",
            "widening",
            "CONSUMPTION_WEAKENED",
            `${actTarget}.consumes.${objType}`,
            `action '${name}' reduced 'consumes ${objType}' bindings from ${bc} to ${ac}`,
            `${bc}x consumes ${objType}`,
            `${ac}x consumes ${objType}`,
          ),
        )
      }
    }

    const bOwnedKeys = new Set(ba.ownedRows.map((o) => o.key))
    const aOwnedKeys = new Set(aa.ownedRows.map((o) => o.key))
    for (const o of ba.ownedRows) {
      if (!aOwnedKeys.has(o.key)) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "ACTION_CHANGED",
            `${actTarget}.owns.${o.binding}.${o.collection}`,
            `owned rows binding '${o.key}' removed from action '${name}'`,
            o.key,
            undefined,
          ),
        )
      }
    }
    for (const o of aa.ownedRows) {
      if (!bOwnedKeys.has(o.key)) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "ACTION_CHANGED",
            `${actTarget}.owns.${o.binding}.${o.collection}`,
            `owned rows binding '${o.key}' added to action '${name}'`,
            undefined,
            o.key,
          ),
        )
      }
    }

    const bInputs = new Map(ba.inputs.map((i) => [i.name, i]))
    const aInputs = new Map(aa.inputs.map((i) => [i.name, i]))
    for (const iName of sortedUnique([...bInputs.keys(), ...aInputs.keys()])) {
      const bi = bInputs.get(iName)
      const ai = aInputs.get(iName)
      const iTarget = `${actTarget}.input.${iName}`
      if (bi === undefined && ai !== undefined) {
        findings.push(
          makeFinding(
            "medium",
            ai.ty.optional ? "behavioral" : "breaking",
            "ACTION_CHANGED",
            iTarget,
            `${ai.ty.optional ? "optional" : "required"} input '${iName}' added to action '${name}'`,
            undefined,
            ai.ty.canonical,
          ),
        )
      } else if (bi !== undefined && ai === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "ACTION_CHANGED",
            iTarget,
            `input '${iName}' removed from action '${name}'`,
            bi.ty.canonical,
            undefined,
          ),
        )
      } else if (bi !== undefined && ai !== undefined && bi.ty.canonical !== ai.ty.canonical) {
        const loosenedOnly =
          !bi.ty.optional &&
          ai.ty.optional &&
          `${bi.ty.canonical}?` === ai.ty.canonical
        const enumAddedOnly =
          bi.ty.optional === ai.ty.optional &&
          bi.ty.enumValues !== null &&
          ai.ty.enumValues !== null &&
          isSubset(bi.ty.enumValues, new Set(ai.ty.enumValues))
        findings.push(
          makeFinding(
            "medium",
            loosenedOnly || enumAddedOnly ? "behavioral" : "breaking",
            "ACTION_CHANGED",
            iTarget,
            `input '${iName}' type on action '${name}' changed from '${bi.ty.canonical}' to '${ai.ty.canonical}'`,
            bi.ty.canonical,
            ai.ty.canonical,
          ),
        )
      }
    }

    const bSets = new Map(ba.sets.map((w) => [w.key, w]))
    const aSets = new Map(aa.sets.map((w) => [w.key, w]))
    for (const wKey of sortedUnique([...bSets.keys(), ...aSets.keys()])) {
      const bw = bSets.get(wKey)
      const aw = aSets.get(wKey)
      const wTarget = `${actTarget}.set.${wKey}`
      if (bw === undefined && aw !== undefined) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            wTarget,
            `write '${wKey} = ${aw.value}' added to action '${name}'`,
            undefined,
            aw.value,
          ),
        )
      } else if (bw !== undefined && aw === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            wTarget,
            `write '${wKey} = ${bw.value}' removed from action '${name}'`,
            bw.value,
            undefined,
          ),
        )
      } else if (bw !== undefined && aw !== undefined && bw.value !== aw.value) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            wTarget,
            `write '${wKey}' expression changed on action '${name}'`,
            bw.value,
            aw.value,
          ),
        )
      }
    }

    diffDeclassifyCalls(
      actTarget,
      `action '${name}'`,
      ba.declassifyCalls,
      aa.declassifyCalls,
      findings,
    )

    const bTransCounts = countByKey(ba.transfers, (t) => t.key)
    const aTransCounts = countByKey(aa.transfers, (t) => t.key)
    for (const key of sortedUnique([...bTransCounts.keys(), ...aTransCounts.keys()])) {
      const bEntry = bTransCounts.get(key)
      const aEntry = aTransCounts.get(key)
      const bc = bEntry?.count ?? 0
      const ac = aEntry?.count ?? 0
      const ledger = bEntry?.item.ledger ?? aEntry!.item.ledger
      if (bc > 0 && ac === 0) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            `${actTarget}.transfer.${ledger}`,
            `transfer '${key}' removed from action '${name}'`,
            bc > 1 ? `${bc}x ${key}` : key,
            undefined,
          ),
        )
      } else if (bc === 0 && ac > 0) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            `${actTarget}.transfer.${ledger}`,
            `transfer '${key}' added to action '${name}'`,
            undefined,
            ac > 1 ? `${ac}x ${key}` : key,
          ),
        )
      } else if (bc !== ac) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            `${actTarget}.transfer.${ledger}`,
            `transfer '${key}' multiplicity changed from ${bc} to ${ac} on action '${name}'`,
            `${bc}x ${key}`,
            `${ac}x ${key}`,
          ),
        )
      }
    }

    const bTimers = new Map(ba.timers.map((t) => [t.id, t]))
    const aTimers = new Map(aa.timers.map((t) => [t.id, t]))
    for (const tId of sortedUnique([...bTimers.keys(), ...aTimers.keys()])) {
      const bt = bTimers.get(tId)
      const at = aTimers.get(tId)
      const tTarget = `${actTarget}.timer.${tId}`
      if (bt === undefined && at !== undefined) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            tTarget,
            `timer '${tId}' added to action '${name}'`,
            undefined,
            `after ${at.after} run ${at.action}`,
          ),
        )
      } else if (bt !== undefined && at === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            tTarget,
            `timer '${tId}' removed from action '${name}'`,
            `after ${bt.after} run ${bt.action}`,
            undefined,
          ),
        )
      } else if (bt !== undefined && at !== undefined && (bt.after !== at.after || bt.action !== at.action)) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            tTarget,
            `timer '${tId}' modified on action '${name}'`,
            `after ${bt.after} run ${bt.action}`,
            `after ${at.after} run ${at.action}`,
          ),
        )
      }
    }

    const bCmdCounts = countByKey(ba.commands, (c) => c.key)
    const aCmdCounts = countByKey(aa.commands, (c) => c.key)
    for (const key of sortedUnique([...bCmdCounts.keys(), ...aCmdCounts.keys()])) {
      const bEntry = bCmdCounts.get(key)
      const aEntry = aCmdCounts.get(key)
      const bc = bEntry?.count ?? 0
      const ac = aEntry?.count ?? 0
      const sample = bEntry?.item ?? aEntry!.item
      const cmdTarget = `${actTarget}.command.${sample.connector}.${sample.operation}`
      if (bc > 0 && ac === 0) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            cmdTarget,
            `command '${key}' removed from action '${name}'`,
            bc > 1 ? `${bc}x ${key}` : key,
            undefined,
          ),
        )
      } else if (bc === 0 && ac > 0) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            cmdTarget,
            `command '${key}' added to action '${name}'`,
            undefined,
            ac > 1 ? `${ac}x ${key}` : key,
          ),
        )
      } else if (bc !== ac) {
        findings.push(
          makeFinding(
            "medium",
            "behavioral",
            "ACTION_CHANGED",
            cmdTarget,
            `command '${key}' multiplicity changed from ${bc} to ${ac} on action '${name}'`,
            `${bc}x ${key}`,
            `${ac}x ${key}`,
          ),
        )
      }
    }
  }
}

function diffViews(
  beforeBundle: NormalizedBundle,
  afterBundle: NormalizedBundle,
  findings: SemanticDiffFinding[],
): void {
  const bMap = new Map(beforeBundle.data.views.map((v) => [v.name, v]))
  const aMap = new Map(afterBundle.data.views.map((v) => [v.name, v]))
  const domainAccessChanged = beforeBundle.data.domain.access !== afterBundle.data.domain.access
  const names = sortedUnique([...bMap.keys(), ...aMap.keys()])

  for (const name of names) {
    const bv = bMap.get(name)
    const av = aMap.get(name)
    const vTarget = `view.${name}`

    if (bv === undefined && av !== undefined) {
      findings.push(
        makeFinding("info", "additive", "SCHEMA_ADDITIVE", vTarget, `view '${name}' added`),
      )
      diffDeclassifyCalls(vTarget, `view '${name}'`, [], av.declassifyCalls, findings)
      continue
    }
    if (bv !== undefined && av === undefined) {
      findings.push(
        makeFinding("medium", "breaking", "SCHEMA_BREAKING", vTarget, `view '${name}' removed`),
      )
      diffDeclassifyCalls(vTarget, `view '${name}'`, bv.declassifyCalls, [], findings)
      continue
    }
    if (bv === undefined || av === undefined) continue

    if (bv.from !== av.from) {
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `${vTarget}.from`,
          `view '${name}' source object changed from '${bv.from}' to '${av.from}'`,
          bv.from,
          av.from,
        ),
      )
    }

    const explicitAccessChanged =
      beforeBundle.explicitViewAccess.has(name) || afterBundle.explicitViewAccess.has(name)
    if (bv.effectiveAccess !== av.effectiveAccess && (explicitAccessChanged || !domainAccessChanged)) {
      const narrower = isViewPolicySwitchNarrower(
        beforeBundle,
        afterBundle,
        bv.effectiveAccess,
        av.effectiveAccess,
      )
      findings.push(
        makeFinding(
          narrower ? "info" : "high",
          narrower ? "narrowing" : "widening",
          narrower ? "ACCESS_RULE_NARROWED" : "ACCESS_RULE_WIDENED",
          `${vTarget}.access`,
          `view '${name}' access policy changed from '${bv.effectiveAccess}' to '${av.effectiveAccess}'`,
          bv.effectiveAccess,
          av.effectiveAccess,
        ),
      )
    }

    if (bv.only !== av.only) {
      if (bv.only !== null && av.only === null) {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "ACCESS_RULE_WIDENED",
            `${vTarget}.only`,
            `filter predicate removed from view '${name}'`,
            bv.only,
            undefined,
          ),
        )
      } else if (bv.only === null && av.only !== null) {
        findings.push(
          makeFinding(
            "info",
            "narrowing",
            "ACCESS_RULE_NARROWED",
            `${vTarget}.only`,
            `filter predicate added to view '${name}'`,
            undefined,
            av.only,
          ),
        )
      } else {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "ACCESS_RULE_WIDENED",
            `${vTarget}.only`,
            `filter predicate modified on view '${name}'`,
            bv.only ?? undefined,
            av.only ?? undefined,
          ),
        )
      }
    }
    diffDeclassifyCalls(vTarget, `view '${name}'`, bv.declassifyCalls, av.declassifyCalls, findings)

    const bGroup = bv.groupBy.join(", ")
    const aGroup = av.groupBy.join(", ")
    if (bGroup !== aGroup) {
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `${vTarget}.group_by`,
          `view '${name}' group_by changed from [${bGroup}] to [${aGroup}]`,
          bGroup,
          aGroup,
        ),
      )
    }

    const bShow = new Map(bv.show.map((s) => [s.alias, s.expr]))
    const aShow = new Map(av.show.map((s) => [s.alias, s.expr]))
    for (const alias of sortedUnique([...bShow.keys(), ...aShow.keys()])) {
      const be = bShow.get(alias)
      const ae = aShow.get(alias)
      const sTarget = `${vTarget}.show.${alias}`
      if (be === undefined && ae !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            sTarget,
            `column '${alias}' added to view '${name}'`,
            undefined,
            ae,
          ),
        )
      } else if (be !== undefined && ae === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            sTarget,
            `column '${alias}' removed from view '${name}'`,
            be,
            undefined,
          ),
        )
      } else if (be !== undefined && ae !== undefined && be !== ae) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            sTarget,
            `column '${alias}' expression changed on view '${name}'`,
            be,
            ae,
          ),
        )
      }
    }

    const bSort = bv.sortBy.map((o) => `${o.column} ${o.direction}`).join(", ")
    const aSort = av.sortBy.map((o) => `${o.column} ${o.direction}`).join(", ")
    if (bSort !== aSort) {
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `${vTarget}.sort_by`,
          `view '${name}' sort_by changed from [${bSort}] to [${aSort}]`,
          bSort,
          aSort,
        ),
      )
    }

    if (bv.limitDefault !== av.limitDefault || bv.limitMax !== av.limitMax) {
      const bLim =
        bv.limitDefault === null ? "<none>" : `${bv.limitDefault} max ${bv.limitMax ?? bv.limitDefault}`
      const aLim =
        av.limitDefault === null ? "<none>" : `${av.limitDefault} max ${av.limitMax ?? av.limitDefault}`
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `${vTarget}.limit`,
          `view '${name}' limit changed from '${bLim}' to '${aLim}'`,
          bLim,
          aLim,
        ),
      )
    }
  }
}

function diffGoals(
  before: readonly NormGoal[],
  after: readonly NormGoal[],
  findings: SemanticDiffFinding[],
): void {
  const bMap = new Map(before.map((g) => [g.id, g]))
  const aMap = new Map(after.map((g) => [g.id, g]))
  for (const id of sortedUnique([...bMap.keys(), ...aMap.keys()])) {
    const bg = bMap.get(id)
    const ag = aMap.get(id)
    const gTarget = `goal.${id}`
    if (bg === undefined && ag !== undefined) {
      findings.push(
        makeFinding("info", "additive", "SCHEMA_ADDITIVE", gTarget, `goal '${id}' added`),
      )
      continue
    }
    if (bg !== undefined && ag === undefined) {
      findings.push(
        makeFinding("medium", "breaking", "SCHEMA_BREAKING", gTarget, `goal '${id}' removed`),
      )
      continue
    }
    if (bg === undefined || ag === undefined) continue

    const bCons = new Set(bg.constraints)
    const aCons = new Set(ag.constraints)
    for (const c of bg.constraints) {
      if (!aCons.has(c)) {
        findings.push(
          makeFinding(
            "critical",
            "widening",
            "LAW_REMOVED",
            `${gTarget}.constraint.${c}`,
            `law constraint '${c}' removed from goal '${id}'`,
            c,
            undefined,
          ),
        )
      }
    }
    for (const c of ag.constraints) {
      if (!bCons.has(c)) {
        findings.push(
          makeFinding(
            "info",
            "narrowing",
            "LAW_ADDED",
            `${gTarget}.constraint.${c}`,
            `law constraint '${c}' added to goal '${id}'`,
            undefined,
            c,
          ),
        )
      }
    }

    const bObjs = new Map(bg.objectives.map((o) => [o.name, o]))
    const aObjs = new Map(ag.objectives.map((o) => [o.name, o]))
    for (const oName of sortedUnique([...bObjs.keys(), ...aObjs.keys()])) {
      const bo = bObjs.get(oName)
      const ao = aObjs.get(oName)
      const oTarget = `${gTarget}.objective.${oName}`
      if (bo === undefined && ao !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            oTarget,
            `objective '${oName}' added to goal '${id}'`,
          ),
        )
      } else if (bo !== undefined && ao === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            oTarget,
            `objective '${oName}' removed from goal '${id}'`,
          ),
        )
      } else if (bo !== undefined && ao !== undefined && canonicalJson(bo) !== canonicalJson(ao)) {
        const structuralBreak =
          bo.view !== ao.view ||
          bo.column !== ao.column ||
          bo.unit !== ao.unit ||
          bo.direction !== ao.direction
        findings.push(
          makeFinding(
            structuralBreak ? "medium" : "info",
            structuralBreak ? "breaking" : "behavioral",
            structuralBreak ? "SCHEMA_BREAKING" : "PACK_METADATA_CHANGED",
            oTarget,
            `objective '${oName}' modified on goal '${id}'`,
            canonicalJson(bo),
            canonicalJson(ao),
          ),
        )
      }
    }
  }
}

function diffRoleGrant(
  policyId: string,
  roleName: string,
  br: NormRoleGrant | undefined,
  ar: NormRoleGrant | undefined,
  findings: SemanticDiffFinding[],
): void {
  const rTarget = `permissions.${policyId}.role.${roleName}`
  if (br === undefined && ar !== undefined) {
    let emitted = false
    if (ar.runAll) {
      emitted = true
      findings.push(
        makeFinding(
          "critical",
          "widening",
          "WILDCARD_ROLE_ADDED",
          rTarget,
          `role '${roleName}' added with wildcard action execution in policy '${policyId}'`,
          undefined,
          "can run all",
        ),
      )
    } else if (ar.run.length > 0) {
      emitted = true
      for (const act of ar.run) {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "ROLE_GRANT_WIDENED",
            rTarget,
            `role '${roleName}' added with grant to run '${act}' in policy '${policyId}'`,
            undefined,
            `can run ${act}`,
          ),
        )
      }
    }
    for (const m of ar.reveal) {
      emitted = true
      findings.push(
        makeFinding(
          "high",
          "widening",
          "ACCESS_RULE_WIDENED",
          rTarget,
          `role '${roleName}' added with reveal grant for '${m}' in policy '${policyId}'`,
          undefined,
          `can reveal ${m}`,
        ),
      )
    }
    for (const m of ar.declassify) {
      emitted = true
      findings.push(
        makeFinding(
          "high",
          "widening",
          "ACCESS_RULE_WIDENED",
          rTarget,
          `role '${roleName}' added with declassify grant for '${m}' in policy '${policyId}'`,
          undefined,
          `can declassify ${m}`,
        ),
      )
    }
    if (!emitted) {
      findings.push(
        makeFinding(
          "info",
          "additive",
          "SCHEMA_ADDITIVE",
          rTarget,
          `empty role '${roleName}' added to policy '${policyId}'`,
        ),
      )
    }
    return
  }

  if (br !== undefined && ar === undefined) {
    let emitted = false
    if (br.runAll || br.run.length > 0) {
      emitted = true
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "ROLE_GRANT_NARROWED",
          rTarget,
          `role '${roleName}' removed from policy '${policyId}'`,
          br.runAll ? "can run all" : `can run ${br.run.join(", ")}`,
          undefined,
        ),
      )
    }
    for (const m of br.reveal) {
      emitted = true
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "ACCESS_RULE_NARROWED",
          rTarget,
          `reveal grant for '${m}' removed with role '${roleName}' in policy '${policyId}'`,
          `can reveal ${m}`,
          undefined,
        ),
      )
    }
    for (const m of br.declassify) {
      emitted = true
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "ACCESS_RULE_NARROWED",
          rTarget,
          `declassify grant for '${m}' removed with role '${roleName}' in policy '${policyId}'`,
          `can declassify ${m}`,
          undefined,
        ),
      )
    }
    if (!emitted) {
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "ROLE_GRANT_NARROWED",
          rTarget,
          `role '${roleName}' removed from policy '${policyId}'`,
        ),
      )
    }
    return
  }

  if (br === undefined || ar === undefined) return

  if (!br.runAll && ar.runAll) {
    findings.push(
      makeFinding(
        "critical",
        "widening",
        "WILDCARD_ROLE_ADDED",
        rTarget,
        `role '${roleName}' widened to wildcard action execution in policy '${policyId}'`,
        br.run.length > 0 ? `can run ${br.run.join(", ")}` : "<no run grants>",
        "can run all",
      ),
    )
  } else if (br.runAll && !ar.runAll) {
    findings.push(
      makeFinding(
        "info",
        "narrowing",
        "ROLE_GRANT_NARROWED",
        rTarget,
        `role '${roleName}' narrowed from wildcard action execution in policy '${policyId}'`,
        "can run all",
        ar.run.length > 0 ? `can run ${ar.run.join(", ")}` : "<no run grants>",
      ),
    )
  } else if (!br.runAll && !ar.runAll) {
    const bRun = new Set(br.run)
    const aRun = new Set(ar.run)
    for (const act of ar.run) {
      if (!bRun.has(act)) {
        findings.push(
          makeFinding(
            "high",
            "widening",
            "ROLE_GRANT_WIDENED",
            rTarget,
            `role '${roleName}' gained grant to run '${act}' in policy '${policyId}'`,
            undefined,
            `can run ${act}`,
          ),
        )
      }
    }
    for (const act of br.run) {
      if (!aRun.has(act)) {
        findings.push(
          makeFinding(
            "info",
            "narrowing",
            "ROLE_GRANT_NARROWED",
            rTarget,
            `role '${roleName}' lost grant to run '${act}' in policy '${policyId}'`,
            `can run ${act}`,
            undefined,
          ),
        )
      }
    }
  }

  const bRev = new Set(br.reveal)
  const aRev = new Set(ar.reveal)
  for (const m of ar.reveal) {
    if (!bRev.has(m)) {
      findings.push(
        makeFinding(
          "high",
          "widening",
          "ACCESS_RULE_WIDENED",
          rTarget,
          `role '${roleName}' gained reveal grant for '${m}' in policy '${policyId}'`,
          undefined,
          `can reveal ${m}`,
        ),
      )
    }
  }
  for (const m of br.reveal) {
    if (!aRev.has(m)) {
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "ACCESS_RULE_NARROWED",
          rTarget,
          `role '${roleName}' lost reveal grant for '${m}' in policy '${policyId}'`,
          `can reveal ${m}`,
          undefined,
        ),
      )
    }
  }

  const bDec = new Set(br.declassify)
  const aDec = new Set(ar.declassify)
  for (const m of ar.declassify) {
    if (!bDec.has(m)) {
      findings.push(
        makeFinding(
          "high",
          "widening",
          "ACCESS_RULE_WIDENED",
          rTarget,
          `role '${roleName}' gained declassify grant for '${m}' in policy '${policyId}'`,
          undefined,
          `can declassify ${m}`,
        ),
      )
    }
  }
  for (const m of br.declassify) {
    if (!aDec.has(m)) {
      findings.push(
        makeFinding(
          "info",
          "narrowing",
          "ACCESS_RULE_NARROWED",
          rTarget,
          `role '${roleName}' lost declassify grant for '${m}' in policy '${policyId}'`,
          `can declassify ${m}`,
          undefined,
        ),
      )
    }
  }
}

function diffPermissions(
  before: readonly NormPermissions[],
  after: readonly NormPermissions[],
  findings: SemanticDiffFinding[],
): void {
  const bMap = new Map(before.map((p) => [p.id, p]))
  const aMap = new Map(after.map((p) => [p.id, p]))
  for (const id of sortedUnique([...bMap.keys(), ...aMap.keys()])) {
    const bp = bMap.get(id)
    const ap = aMap.get(id)
    if (bp === undefined && ap !== undefined) {
      if (ap.roles.length === 0) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            `permissions.${id}`,
            `empty permissions policy '${id}' added`,
          ),
        )
      } else {
        for (const r of ap.roles) {
          diffRoleGrant(id, r.role, undefined, r, findings)
        }
      }
      continue
    }
    if (bp !== undefined && ap === undefined) {
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "SCHEMA_BREAKING",
          `permissions.${id}`,
          `permissions policy '${id}' removed`,
        ),
      )
      for (const r of bp.roles) {
        diffRoleGrant(id, r.role, r, undefined, findings)
      }
      continue
    }
    if (bp === undefined || ap === undefined) continue

    const bRoles = new Map(bp.roles.map((r) => [r.role, r]))
    const aRoles = new Map(ap.roles.map((r) => [r.role, r]))
    for (const rName of sortedUnique([...bRoles.keys(), ...aRoles.keys()])) {
      diffRoleGrant(id, rName, bRoles.get(rName), aRoles.get(rName), findings)
    }
  }
}

function diffLabels(
  before: readonly NormLabels[],
  after: readonly NormLabels[],
  findings: SemanticDiffFinding[],
): void {
  const bMap = new Map(before.map((l) => [l.id, l]))
  const aMap = new Map(after.map((l) => [l.id, l]))
  for (const id of sortedUnique([...bMap.keys(), ...aMap.keys()])) {
    const bl = bMap.get(id)
    const al = aMap.get(id)
    const lTarget = `labels.${id}`
    if (bl === undefined && al !== undefined) {
      findings.push(
        makeFinding("info", "additive", "SCHEMA_ADDITIVE", lTarget, `labels pack '${id}' added`),
      )
      continue
    }
    if (bl !== undefined && al === undefined) {
      findings.push(
        makeFinding("medium", "breaking", "SCHEMA_BREAKING", lTarget, `labels pack '${id}' removed`),
      )
      continue
    }
    if (bl === undefined || al === undefined) continue

    if (bl.layer !== al.layer) {
      findings.push(
        makeFinding(
          "medium",
          "breaking",
          "PACK_METADATA_CHANGED",
          `${lTarget}.layer`,
          `labels pack '${id}' layer changed from '${bl.layer}' to '${al.layer}'`,
          bl.layer,
          al.layer,
        ),
      )
    }

    const bReq = new Set(bl.requiredLocales)
    const aReq = new Set(al.requiredLocales)
    for (const loc of al.requiredLocales) {
      if (!bReq.has(loc)) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            `${lTarget}.locale.${loc}`,
            `required locale '${loc}' added to labels pack '${id}'`,
            undefined,
            loc,
          ),
        )
      }
    }
    for (const loc of bl.requiredLocales) {
      if (!aReq.has(loc)) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            `${lTarget}.locale.${loc}`,
            `required locale '${loc}' removed from labels pack '${id}'`,
            loc,
            undefined,
          ),
        )
      }
    }

    const bEntries = new Map(bl.entries.map((e) => [e.key, e]))
    const aEntries = new Map(al.entries.map((e) => [e.key, e]))
    for (const key of sortedUnique([...bEntries.keys(), ...aEntries.keys()])) {
      const be = bEntries.get(key)
      const ae = aEntries.get(key)
      const eTarget = `${lTarget}.${key}`
      if (be === undefined && ae !== undefined) {
        findings.push(
          makeFinding(
            "info",
            "additive",
            "SCHEMA_ADDITIVE",
            eTarget,
            `label entry '${key}' added to labels pack '${id}'`,
          ),
        )
      } else if (be !== undefined && ae === undefined) {
        findings.push(
          makeFinding(
            "medium",
            "breaking",
            "SCHEMA_BREAKING",
            eTarget,
            `label entry '${key}' removed from labels pack '${id}'`,
          ),
        )
      } else if (be !== undefined && ae !== undefined) {
        const bTr = new Map(be.translations)
        const aTr = new Map(ae.translations)
        for (const loc of sortedUnique([...bTr.keys(), ...aTr.keys()])) {
          const bt = bTr.get(loc)
          const at = aTr.get(loc)
          if (bt === undefined && at !== undefined) {
            findings.push(
              makeFinding(
                "info",
                "additive",
                "SCHEMA_ADDITIVE",
                `${eTarget}.${loc}`,
                `translation '${loc}' added for label '${key}'`,
                undefined,
                at,
              ),
            )
          } else if (bt !== undefined && at === undefined) {
            findings.push(
              makeFinding(
                "medium",
                "breaking",
                "SCHEMA_BREAKING",
                `${eTarget}.${loc}`,
                `translation '${loc}' removed from label '${key}'`,
                bt,
                undefined,
              ),
            )
          } else if (bt !== undefined && at !== undefined && bt !== at) {
            findings.push(
              makeFinding(
                "info",
                "behavioral",
                "PACK_METADATA_CHANGED",
                `${eTarget}.${loc}`,
                `translation '${loc}' updated for label '${key}'`,
                bt,
                at,
              ),
            )
          }
        }
      }
    }
  }
}

function sortFindings(findings: SemanticDiffFinding[]): readonly SemanticDiffFinding[] {
  return findings.sort(
    (a, b) =>
      SEVERITY_RANK[a.severity] - SEVERITY_RANK[b.severity] ||
      cmpAscii(a.impact, b.impact) ||
      cmpAscii(a.category, b.category) ||
      cmpAscii(a.target, b.target) ||
      cmpAscii(a.detail, b.detail) ||
      cmpAscii(a.before ?? "", b.before ?? "") ||
      cmpAscii(a.after ?? "", b.after ?? ""),
  )
}

export function diffAst(before: NornFile, after: NornFile): SemanticDiffReport {
  const beforeBundle = normalizeModule(before)
  const afterBundle = normalizeModule(after)
  const beforeHash = sha256Hex(canonicalJson(beforeBundle.data))
  const afterHash = sha256Hex(canonicalJson(afterBundle.data))

  const rawFindings: SemanticDiffFinding[] = []
  if (beforeHash !== afterHash) {
    diffDomain(beforeBundle, afterBundle, rawFindings)
    diffRefusals(beforeBundle.data.refusals, afterBundle.data.refusals, rawFindings)
    diffObjects(beforeBundle.data.objects, afterBundle.data.objects, rawFindings)
    diffActions(beforeBundle, afterBundle, rawFindings)
    diffViews(beforeBundle, afterBundle, rawFindings)
    diffGoals(beforeBundle.data.goals, afterBundle.data.goals, rawFindings)
    diffPermissions(beforeBundle.data.permissions, afterBundle.data.permissions, rawFindings)
    diffLabels(beforeBundle.data.labels, afterBundle.data.labels, rawFindings)
  }

  const findings = sortFindings(rawFindings)
  let critical = 0
  let high = 0
  let medium = 0
  let info = 0
  let hasWidening = false
  let hasBreaking = false
  for (const f of findings) {
    if (f.severity === "critical") critical += 1
    else if (f.severity === "high") high += 1
    else if (f.severity === "medium") medium += 1
    else info += 1
    if (f.impact === "widening") hasWidening = true
    if (f.impact === "breaking") hasBreaking = true
  }

  const highestSeverity: DiffSeverity | "none" =
    critical > 0 ? "critical" : high > 0 ? "high" : medium > 0 ? "medium" : info > 0 ? "info" : "none"

  return {
    version: 1,
    beforeHash,
    afterHash,
    unchanged: beforeHash === afterHash && findings.length === 0,
    hasWidening,
    hasBreaking,
    highestSeverity,
    counts: { critical, high, medium, info },
    findings,
  }
}

export function diffNorn(
  beforeSource: string,
  afterSource: string,
  options?: DiffNornOptions,
): SemanticDiffReport {
  const beforeAst = parseNorn(beforeSource, options?.beforeFile ?? "<before>.norn")
  const afterAst = parseNorn(afterSource, options?.afterFile ?? "<after>.norn")
  return diffAst(beforeAst, afterAst)
}

export function formatDiffReport(report: SemanticDiffReport): string {
  const status = report.unchanged
    ? "unchanged"
    : `changed (widening=${report.hasWidening ? "yes" : "no"}, breaking=${report.hasBreaking ? "yes" : "no"}, highest=${report.highestSeverity})`
  const lines: string[] = [
    "Norn Semantic Diff (v1)",
    `  before: ${report.beforeHash}`,
    `  after:  ${report.afterHash}`,
    `  status: ${status}`,
    `  counts: critical=${report.counts.critical} high=${report.counts.high} medium=${report.counts.medium} info=${report.counts.info}`,
  ]
  if (report.findings.length === 0) {
    lines.push("", "No semantic differences.")
  } else {
    lines.push("", "Findings:")
    for (const f of report.findings) {
      lines.push(`  [${f.severity.toUpperCase()}/${f.impact}] ${f.category} ${f.target}: ${f.detail}`)
      if (f.before !== undefined) {
        lines.push(`    before: ${f.before}`)
      }
      if (f.after !== undefined) {
        lines.push(`    after:  ${f.after}`)
      }
    }
  }
  return `${lines.join("\n")}\n`
}
