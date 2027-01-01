import type {
  ActionBindingNode,
  ActionInputNode,
  ActionNode,
  ActionOwnedRowNode,
  CommandNode,
  ConsumptionKind,
  DomainNode,
  ExprNode,
  GoalNode,
  GoalObjectiveNode,
  GuardNode,
  LabelEntryNode,
  LabelsNode,
  LedgerClauseNode,
  LifecycleNode,
  LinkNode,
  NoOverlapNode,
  NornFile,
  ObjectLawNode,
  ObjectNode,
  OwnedRowsNode,
  PermissionsNode,
  PropertyNode,
  ReceiptNode,
  RefusalEntry,
  RefusalsNode,
  RoleGrantNode,
  TimerNode,
  TopLevelDecl,
  TransferNode,
  TransitionNode,
  TypeNode,
  ViewNode,
  ViewOrderItem,
  ViewSelectItem,
  WriteNode,
} from "./ast.ts"
import { emitTs, type EmittedTs } from "./emit_ts.ts"
import { formatAst } from "./fmt.ts"
import { canonicalJson, sha256Hex } from "./hash.ts"
import { lexWithMeta } from "./lexer.ts"
import { parseNorn } from "./parser.ts"
import { printIrToNorn } from "./print_ir.ts"
import { checkNorn, compileNorn, compileTsFile, testNorn, type RunOptions, type ScenarioTestResult } from "./runner.ts"
import { NornLangError, type Diagnostic, type Span } from "./span.ts"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

const ZERO_SPAN: Span = { file: "<visual>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 }
const MAX_COMMAND_ID_LEN = 128
const MAX_COMMAND_LOG = 256
const FORBIDDEN_KEYS: ReadonlySet<string> = new Set(["__proto__", "constructor", "prototype", "nodeId", "kind", "span"])

export type VisualNodeId = string

export interface VisualRefusalEntry extends RefusalEntry {
  readonly nodeId: VisualNodeId
}

export interface VisualRefusalsDecl extends Omit<RefusalsNode, "entries"> {
  readonly nodeId: VisualNodeId
  readonly entries: readonly VisualRefusalEntry[]
}

export interface VisualProperty extends PropertyNode {
  readonly nodeId: VisualNodeId
}

export interface VisualLink extends LinkNode {
  readonly nodeId: VisualNodeId
}

export interface VisualOwnedRow extends OwnedRowsNode {
  readonly nodeId: VisualNodeId
}

export interface VisualUniqueKey {
  readonly nodeId: VisualNodeId
  readonly fields: readonly string[]
}

export interface VisualTransition extends TransitionNode {
  readonly nodeId: VisualNodeId
}

export interface VisualLifecycle extends Omit<LifecycleNode, "transitions"> {
  readonly nodeId: VisualNodeId
  readonly transitions: readonly VisualTransition[]
}

export interface VisualLedger extends LedgerClauseNode {
  readonly nodeId: VisualNodeId
}

export interface VisualNoOverlap extends NoOverlapNode {
  readonly nodeId: VisualNodeId
}

export interface VisualObjectLaw extends ObjectLawNode {
  readonly nodeId: VisualNodeId
}

export interface VisualObjectDecl
  extends Omit<
    ObjectNode,
    "properties" | "links" | "ownedRows" | "unique" | "lifecycle" | "ledgers" | "noOverlaps" | "laws"
  > {
  readonly nodeId: VisualNodeId
  readonly properties: readonly VisualProperty[]
  readonly links: readonly VisualLink[]
  readonly ownedRows: readonly VisualOwnedRow[]
  readonly unique: readonly VisualUniqueKey[]
  readonly lifecycle?: VisualLifecycle
  readonly ledgers: readonly VisualLedger[]
  readonly noOverlaps: readonly VisualNoOverlap[]
  readonly laws: readonly VisualObjectLaw[]
}

export interface VisualActionBinding extends ActionBindingNode {
  readonly nodeId: VisualNodeId
}

export interface VisualActionOwnedRow extends ActionOwnedRowNode {
  readonly nodeId: VisualNodeId
}

export interface VisualActionInput extends ActionInputNode {
  readonly nodeId: VisualNodeId
}

export interface VisualGuard extends GuardNode {
  readonly nodeId: VisualNodeId
}

export interface VisualWrite extends WriteNode {
  readonly nodeId: VisualNodeId
}

export interface VisualTransfer extends TransferNode {
  readonly nodeId: VisualNodeId
}

export interface VisualTimer extends TimerNode {
  readonly nodeId: VisualNodeId
}

export interface VisualCommand extends CommandNode {
  readonly nodeId: VisualNodeId
}

export interface VisualReceipt extends ReceiptNode {
  readonly nodeId: VisualNodeId
}

export interface VisualActionDecl
  extends Omit<
    ActionNode,
    "bindings" | "ownedRows" | "inputs" | "requires" | "sets" | "transfers" | "timers" | "commands" | "acceptReceipt"
  > {
  readonly nodeId: VisualNodeId
  readonly bindings: readonly VisualActionBinding[]
  readonly ownedRows: readonly VisualActionOwnedRow[]
  readonly inputs: readonly VisualActionInput[]
  readonly requires: readonly VisualGuard[]
  readonly sets: readonly VisualWrite[]
  readonly transfers: readonly VisualTransfer[]
  readonly timers: readonly VisualTimer[]
  readonly commands: readonly VisualCommand[]
  readonly acceptReceipt?: VisualReceipt
}

export interface VisualViewSelectItem extends ViewSelectItem {
  readonly nodeId: VisualNodeId
}

export interface VisualViewOrderItem extends ViewOrderItem {
  readonly nodeId: VisualNodeId
}

export interface VisualViewDecl extends Omit<ViewNode, "show" | "sortBy"> {
  readonly nodeId: VisualNodeId
  readonly show: readonly VisualViewSelectItem[]
  readonly sortBy: readonly VisualViewOrderItem[]
}

export interface VisualGoalObjective extends GoalObjectiveNode {
  readonly nodeId: VisualNodeId
}

export interface VisualGoalDecl extends Omit<GoalNode, "objectives"> {
  readonly nodeId: VisualNodeId
  readonly objectives: readonly VisualGoalObjective[]
}

export interface VisualRoleGrant extends RoleGrantNode {
  readonly nodeId: VisualNodeId
}

export interface VisualPermissionsDecl extends Omit<PermissionsNode, "roles"> {
  readonly nodeId: VisualNodeId
  readonly roles: readonly VisualRoleGrant[]
}

export interface VisualLabelEntry extends LabelEntryNode {
  readonly nodeId: VisualNodeId
}

export interface VisualLabelsDecl extends Omit<LabelsNode, "entries"> {
  readonly nodeId: VisualNodeId
  readonly entries: readonly VisualLabelEntry[]
}

export type VisualDecl =
  | VisualRefusalsDecl
  | VisualObjectDecl
  | VisualActionDecl
  | VisualViewDecl
  | VisualGoalDecl
  | VisualPermissionsDecl
  | VisualLabelsDecl

export interface VisualDomain extends DomainNode {
  readonly nodeId: VisualNodeId
}

export interface VisualDocument {
  readonly rootNodeId: VisualNodeId
  readonly file: string
  readonly domain: VisualDomain
  readonly declarations: readonly VisualDecl[]
}

export interface VisualDiagnostic {
  readonly code: string
  readonly severity: "error" | "warning"
  readonly message: string
  readonly nodeId: VisualNodeId | null
  readonly fieldPath: string | null
  readonly artifactId: string | null
  readonly pointer: string | null
  readonly span?: Span
}

export interface SelectionAnchor {
  readonly nodeId: VisualNodeId
  readonly kind: string
  readonly nornSpan: Span | null
  readonly tsLine: number | null
  readonly artifactId: string | null
  readonly pointer: string | null
}

export interface AdmittedSnapshot {
  readonly revision: number
  readonly semanticHash: string
  readonly definitionHashes: Readonly<Record<string, string>>
  readonly artifacts: readonly Record<string, unknown>[]
  readonly receiptSha256: string | null
  readonly nornSource: string
  readonly tsSource: string
  readonly document: VisualDocument
}

export type VisualCollectionName =
  | "declarations"
  | "entries"
  | "properties"
  | "links"
  | "ownedRows"
  | "unique"
  | "transitions"
  | "ledgers"
  | "noOverlaps"
  | "laws"
  | "bindings"
  | "inputs"
  | "requires"
  | "sets"
  | "transfers"
  | "timers"
  | "commands"
  | "show"
  | "sortBy"
  | "objectives"
  | "roles"

export type BridgeCommandOp =
  | {
      readonly kind: "updateDomain"
      readonly patch: Partial<{
        readonly namespace: string
        readonly version: string
        readonly scope: readonly string[]
        readonly access: string
        readonly timezone: string | null
      }>
    }
  | {
      readonly kind: "insertNode"
      readonly parentNodeId: VisualNodeId
      readonly collection: VisualCollectionName
      readonly beforeNodeId?: VisualNodeId
      readonly afterNodeId?: VisualNodeId
      readonly node: Record<string, unknown>
    }
  | {
      readonly kind: "moveNode"
      readonly nodeId: VisualNodeId
      readonly beforeNodeId?: VisualNodeId
      readonly afterNodeId?: VisualNodeId
    }
  | {
      readonly kind: "updateNodeField"
      readonly nodeId: VisualNodeId
      readonly fieldPath: string
      readonly value: unknown
    }
  | {
      readonly kind: "deleteNode"
      readonly nodeId: VisualNodeId
    }
  | {
      readonly kind: "replaceFromSource"
      readonly dsl: "norn" | "ts"
      readonly source: string
    }
  | {
      readonly kind: "discardInvalidSource"
    }

export interface BridgeCommand {
  readonly expectedRevision: number
  readonly commandId: string
  readonly op: BridgeCommandOp
}

export interface DraftSources {
  readonly norn: string | null
  readonly ts: string | null
  readonly rawInvalidSource: string | null
}

export type CommandResult =
  | {
      readonly ok: true
      readonly idempotentReplay: boolean
      readonly revision: number
      readonly changedNodeIds: readonly VisualNodeId[]
      readonly insertedNodeId?: VisualNodeId
      readonly diagnostics: readonly VisualDiagnostic[]
      readonly draft: VisualDocument
      readonly draftSource: DraftSources
      readonly selectionMap: readonly SelectionAnchor[]
      readonly admittedSnapshot: AdmittedSnapshot | null
    }
  | {
      readonly ok: false
      readonly code: string
      readonly message: string
      readonly currentRevision: number
      readonly diagnostics: readonly VisualDiagnostic[]
    }

export interface VerifyResult {
  readonly admitted: boolean
  readonly stale: boolean
  readonly verifiedRevision: number
  readonly revision: number
  readonly diagnostics: readonly VisualDiagnostic[]
  readonly admittedSnapshot: AdmittedSnapshot | null
}

export interface VisualScenarioResult extends ScenarioTestResult {
  readonly revision: number
  readonly target: "draft" | "admitted"
}

export interface VisualSessionSnapshot {
  readonly revision: number
  readonly draft: VisualDocument
  readonly draftSource: DraftSources
  readonly diagnostics: readonly VisualDiagnostic[]
  readonly selectionMap: readonly SelectionAnchor[]
  readonly admittedSnapshot: AdmittedSnapshot | null
}

interface CompactCommandRecord {
  readonly fingerprint: string
  readonly revision: number
  readonly changedNodeIds: readonly VisualNodeId[]
  readonly insertedNodeId?: VisualNodeId
}

const ALLOWED_FIELDS_BY_NODE_KIND: ReadonlyMap<string, ReadonlySet<string>> = new Map([
  ["domain", new Set(["namespace", "version", "scope", "access", "timezone"])],
  ["refusalEntry", new Set(["code", "category"])],
  ["object", new Set(["name", "implements", "extends", "consumption", "markings"])],
  ["property", new Set(["name", "ty", "markings", "protectedBy"])],
  ["link", new Set(["name", "target", "cardinality"])],
  ["ownedRow", new Set(["name", "of", "max", "cascade"])],
  ["uniqueKey", new Set(["fields"])],
  ["lifecycle", new Set(["initial", "states"])],
  ["transition", new Set(["from", "to", "by"])],
  ["ledger", new Set(["id", "property", "unit", "negative"])],
  ["noOverlap", new Set(["id", "start", "end", "groupBy"])],
  ["objectLaw", new Set(["name", "alias", "condition", "body"])],
  ["action", new Set(["name", "access", "confidentialOutcome"])],
  ["actionBinding", new Set(["mode", "name", "objectType"])],
  ["actionOwnedRow", new Set(["binding", "collection", "inputKey"])],
  ["actionInput", new Set(["name", "ty"])],
  ["guard", new Set(["condition", "refusal"])],
  ["write", new Set(["binding", "property", "value"])],
  ["transfer", new Set(["ledger", "from", "to", "amount"])],
  ["timer", new Set(["id", "after", "action"])],
  ["command", new Set(["connector", "operation", "doctype", "fields"])],
  ["receipt", new Set(["referenceField", "manifestDigest", "digestProperty", "resultBindings"])],
  ["view", new Set(["name", "from", "access", "only", "groupBy", "limitDefault", "limitMax"])],
  ["viewSelect", new Set(["alias", "expr"])],
  ["viewOrder", new Set(["column", "direction"])],
  ["goal", new Set(["id", "constraints"])],
  ["goalObjective", new Set(["name", "view", "column", "unit", "per", "direction", "weight", "minWeight", "maxWeight"])],
  ["permissions", new Set(["id"])],
  ["roleGrant", new Set(["role", "run", "reveal", "declassify"])],
  ["labels", new Set(["id", "layer", "requiredLocales"])],
  ["labelEntry", new Set(["targetKind", "target", "translations"])],
])

const VALID_COLLECTIONS: ReadonlySet<string> = new Set([
  "declarations",
  "entries",
  "properties",
  "links",
  "ownedRows",
  "unique",
  "transitions",
  "ledgers",
  "noOverlaps",
  "laws",
  "bindings",
  "inputs",
  "requires",
  "sets",
  "transfers",
  "timers",
  "commands",
  "show",
  "sortBy",
  "objectives",
  "roles",
])

const CHILD_COLLECTIONS: readonly VisualCollectionName[] = [
  "entries",
  "properties",
  "links",
  "ownedRows",
  "unique",
  "ledgers",
  "noOverlaps",
  "laws",
  "bindings",
  "inputs",
  "requires",
  "sets",
  "transfers",
  "timers",
  "commands",
  "show",
  "sortBy",
  "objectives",
  "roles",
]

class OpaqueIdGenerator {
  private counter = 0

  next(): VisualNodeId {
    this.counter += 1
    return `nd_${String(this.counter).padStart(6, "0")}`
  }
}

function isPlainRecord(v: unknown): v is Record<string, unknown> {
  return v !== null && typeof v === "object" && !Array.isArray(v)
}

function hasForbiddenKeysDeep(value: unknown, depth = 0): boolean {
  if (depth > 32) return true
  if (value === null || typeof value !== "object") return false
  if (Array.isArray(value)) {
    return value.some((item) => hasForbiddenKeysDeep(item, depth + 1))
  }
  for (const key of Object.keys(value as Record<string, unknown>)) {
    if (key === "__proto__" || key === "constructor" || key === "prototype") {
      return true
    }
    if (hasForbiddenKeysDeep((value as Record<string, unknown>)[key], depth + 1)) {
      return true
    }
  }
  return false
}

function canonicalizeLifecycleStates(lc: {
  readonly initial: string
  readonly states: readonly string[]
  readonly transitions: readonly { readonly from: string; readonly to: string }[]
}): readonly string[] {
  const seen = new Set<string>()
  const ordered: string[] = []
  const add = (s: string): void => {
    if (!seen.has(s)) {
      seen.add(s)
      ordered.push(s)
    }
  }
  add(lc.initial)
  for (const tr of lc.transitions) {
    add(tr.from)
    add(tr.to)
  }
  for (const s of lc.states) {
    add(s)
  }
  return ordered
}

function normalizeDocument(doc: VisualDocument): VisualDocument {
  let changed = false
  const nextDecls = doc.declarations.map((decl) => {
    if (decl.kind !== "object" || decl.lifecycle === undefined) return decl
    const canonicalStates = canonicalizeLifecycleStates(decl.lifecycle)
    const statesChanged =
      canonicalStates.length !== decl.lifecycle.states.length ||
      canonicalStates.some((s, i) => s !== decl.lifecycle!.states[i])
    const endingsMissing = !Array.isArray(decl.lifecycle.endings)
    if (!statesChanged && !endingsMissing) return decl
    changed = true
    return {
      ...decl,
      lifecycle: {
        ...decl.lifecycle,
        states: canonicalStates,
        endings: endingsMissing ? [] : decl.lifecycle.endings,
      },
    }
  })
  return changed ? { ...doc, declarations: nextDecls } : doc
}

function deepFreeze<T>(value: T): T {
  if (value === null || typeof value !== "object" || Object.isFrozen(value)) {
    return value
  }
  Object.freeze(value)
  if (Array.isArray(value)) {
    for (const item of value) deepFreeze(item)
  } else {
    for (const key of Object.keys(value as Record<string, unknown>)) {
      deepFreeze((value as Record<string, unknown>)[key])
    }
  }
  return value
}

function stripAstSpans(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(stripAstSpans)
  }
  if (value !== null && typeof value === "object") {
    const out = Object.create(null) as Record<string, unknown>
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      if (key === "span") continue
      Object.defineProperty(out, key, {
        value: stripAstSpans((value as Record<string, unknown>)[key]),
        enumerable: true,
        configurable: true,
        writable: true,
      })
    }
    return out
  }
  return value
}

function publishAdmitted(snap: AdmittedSnapshot | null): AdmittedSnapshot | null {
  return snap === null ? null : deepFreeze(cloneSafe(snap))
}

function cloneSafe<T>(value: T): T {
  return structuredClone(value)
}

function declMatchKey(decl: TopLevelDecl | VisualDecl): string {
  switch (decl.kind) {
    case "refusals":
      return "refusals"
    case "object":
      return `object:${decl.name}`
    case "action":
      return `action:${decl.name}`
    case "view":
      return `view:${decl.name}`
    case "goal":
      return `goal:${decl.id}`
    case "permissions":
      return `permissions:${decl.id}`
    case "labels":
      return `labels:${decl.id}`
  }
}

function reconcileId(map: Map<string, VisualNodeId>, key: string, gen: OpaqueIdGenerator): VisualNodeId {
  const existing = map.get(key)
  if (existing !== undefined) {
    map.delete(key)
    return existing
  }
  return gen.next()
}

function indexExistingIds(doc: VisualDocument | undefined): Map<string, VisualNodeId> {
  const out = new Map<string, VisualNodeId>()
  if (doc === undefined) return out
  out.set("root", doc.rootNodeId)
  out.set("domain", doc.domain.nodeId)
  for (const decl of doc.declarations) {
    const dk = declMatchKey(decl)
    out.set(dk, decl.nodeId)
    switch (decl.kind) {
      case "refusals":
        for (const e of decl.entries) out.set(`${dk}:entry:${e.code}`, e.nodeId)
        break
      case "object":
        for (const p of decl.properties) out.set(`${dk}:prop:${p.name}`, p.nodeId)
        for (const l of decl.links) out.set(`${dk}:link:${l.name}`, l.nodeId)
        for (const o of decl.ownedRows) out.set(`${dk}:owned:${o.name}`, o.nodeId)
        for (const u of decl.unique) {
          if (Array.isArray(u.fields)) out.set(`${dk}:uniq:${u.fields.join(",")}`, u.nodeId)
        }
        if (decl.lifecycle !== undefined) {
          out.set(`${dk}:lifecycle`, decl.lifecycle.nodeId)
          for (const t of decl.lifecycle.transitions) {
            out.set(`${dk}:tr:${t.from}->${t.to}:${t.by}`, t.nodeId)
          }
        }
        for (const led of decl.ledgers) out.set(`${dk}:ledger:${led.id}`, led.nodeId)
        for (const no of decl.noOverlaps) out.set(`${dk}:noOverlap:${no.id}`, no.nodeId)
        for (const law of decl.laws) out.set(`${dk}:law:${law.name}`, law.nodeId)
        break
      case "action":
        for (const b of decl.bindings) out.set(`${dk}:bind:${b.name}`, b.nodeId)
        for (const o of decl.ownedRows) out.set(`${dk}:owned:${o.binding}.${o.collection}`, o.nodeId)
        for (const inp of decl.inputs) out.set(`${dk}:input:${inp.name}`, inp.nodeId)
        decl.requires.forEach((g, idx) => out.set(`${dk}:guard:${g.refusal}:${idx}`, g.nodeId))
        decl.sets.forEach((w, idx) => out.set(`${dk}:write:${w.binding}.${w.property}:${idx}`, w.nodeId))
        decl.transfers.forEach((t, idx) => out.set(`${dk}:transfer:${t.ledger}:${t.from}->${t.to}:${idx}`, t.nodeId))
        for (const tm of decl.timers) out.set(`${dk}:timer:${tm.id}`, tm.nodeId)
        decl.commands.forEach((c, idx) => out.set(`${dk}:cmd:${c.connector}.${c.operation}.${c.doctype}:${idx}`, c.nodeId))
        if (decl.acceptReceipt !== undefined) out.set(`${dk}:receipt`, decl.acceptReceipt.nodeId)
        break
      case "view":
        for (const s of decl.show) out.set(`${dk}:show:${s.alias}`, s.nodeId)
        for (const o of decl.sortBy) out.set(`${dk}:sort:${o.column}`, o.nodeId)
        break
      case "goal":
        for (const o of decl.objectives) out.set(`${dk}:obj:${o.name}`, o.nodeId)
        break
      case "permissions":
        for (const r of decl.roles) out.set(`${dk}:role:${r.role}`, r.nodeId)
        break
      case "labels":
        for (const e of decl.entries) out.set(`${dk}:lbl:${e.targetKind}:${e.target}`, e.nodeId)
        break
    }
  }
  return out
}

function collectAllNodeIds(doc: VisualDocument): readonly VisualNodeId[] {
  const ids: VisualNodeId[] = [doc.rootNodeId, doc.domain.nodeId]
  for (const decl of doc.declarations) {
    ids.push(decl.nodeId)
    switch (decl.kind) {
      case "refusals":
        for (const e of decl.entries) ids.push(e.nodeId)
        break
      case "object":
        for (const p of decl.properties) ids.push(p.nodeId)
        for (const l of decl.links) ids.push(l.nodeId)
        for (const o of decl.ownedRows) ids.push(o.nodeId)
        for (const u of decl.unique) ids.push(u.nodeId)
        if (decl.lifecycle !== undefined) {
          ids.push(decl.lifecycle.nodeId)
          for (const t of decl.lifecycle.transitions) ids.push(t.nodeId)
        }
        for (const led of decl.ledgers) ids.push(led.nodeId)
        for (const no of decl.noOverlaps) ids.push(no.nodeId)
        for (const law of decl.laws) ids.push(law.nodeId)
        break
      case "action":
        for (const b of decl.bindings) ids.push(b.nodeId)
        for (const o of decl.ownedRows) ids.push(o.nodeId)
        for (const inp of decl.inputs) ids.push(inp.nodeId)
        for (const g of decl.requires) ids.push(g.nodeId)
        for (const w of decl.sets) ids.push(w.nodeId)
        for (const t of decl.transfers) ids.push(t.nodeId)
        for (const tm of decl.timers) ids.push(tm.nodeId)
        for (const c of decl.commands) ids.push(c.nodeId)
        if (decl.acceptReceipt !== undefined) ids.push(decl.acceptReceipt.nodeId)
        break
      case "view":
        for (const s of decl.show) ids.push(s.nodeId)
        for (const o of decl.sortBy) ids.push(o.nodeId)
        break
      case "goal":
        for (const o of decl.objectives) ids.push(o.nodeId)
        break
      case "permissions":
        for (const r of decl.roles) ids.push(r.nodeId)
        break
      case "labels":
        for (const e of decl.entries) ids.push(e.nodeId)
        break
    }
  }
  return ids
}

function assertUniqueNodeIds(doc: VisualDocument): { readonly ok: true } | { readonly ok: false; readonly error: string } {
  const seen = new Set<string>()
  for (const id of collectAllNodeIds(doc)) {
    if (typeof id !== "string" || id.length === 0) {
      return { ok: false, error: "document contains missing or empty nodeId" }
    }
    if (seen.has(id)) {
      return { ok: false, error: `document contains duplicate nodeId '${id}'` }
    }
    seen.add(id)
  }
  return { ok: true }
}

function astToVisualDocument(ast: NornFile, gen: OpaqueIdGenerator, previous?: VisualDocument): VisualDocument {
  const reuse = indexExistingIds(previous)
  const rootNodeId = reconcileId(reuse, "root", gen)
  const domain: VisualDomain = {
    ...ast.domain,
    nodeId: reconcileId(reuse, "domain", gen),
  }
  const declarations: VisualDecl[] = ast.declarations.map((decl) => {
    const dk = declMatchKey(decl)
    const nodeId = reconcileId(reuse, dk, gen)
    switch (decl.kind) {
      case "refusals":
        return {
          ...decl,
          nodeId,
          entries: decl.entries.map((e) => ({ ...e, nodeId: reconcileId(reuse, `${dk}:entry:${e.code}`, gen) })),
        }
      case "object": {
        const { lifecycle, ...objRest } = decl
        return {
          ...objRest,
          nodeId,
          properties: decl.properties.map((p) => ({ ...p, nodeId: reconcileId(reuse, `${dk}:prop:${p.name}`, gen) })),
          links: decl.links.map((l) => ({ ...l, nodeId: reconcileId(reuse, `${dk}:link:${l.name}`, gen) })),
          ownedRows: decl.ownedRows.map((o) => ({ ...o, nodeId: reconcileId(reuse, `${dk}:owned:${o.name}`, gen) })),
          unique: decl.unique.map((fields) => ({
            nodeId: reconcileId(reuse, `${dk}:uniq:${fields.join(",")}`, gen),
            fields: [...fields],
          })),
          ...(lifecycle !== undefined
            ? {
                lifecycle: {
                  ...lifecycle,
                  states: canonicalizeLifecycleStates(lifecycle),
                  endings: [...lifecycle.endings],
                  nodeId: reconcileId(reuse, `${dk}:lifecycle`, gen),
                  transitions: lifecycle.transitions.map((t) => ({
                    ...t,
                    nodeId: reconcileId(reuse, `${dk}:tr:${t.from}->${t.to}:${t.by}`, gen),
                  })),
                },
              }
            : {}),
          ledgers: decl.ledgers.map((led) => ({ ...led, nodeId: reconcileId(reuse, `${dk}:ledger:${led.id}`, gen) })),
          noOverlaps: decl.noOverlaps.map((no) => ({ ...no, nodeId: reconcileId(reuse, `${dk}:noOverlap:${no.id}`, gen) })),
          laws: decl.laws.map((law) => ({ ...law, nodeId: reconcileId(reuse, `${dk}:law:${law.name}`, gen) })),
        }
      }
      case "action": {
        const { acceptReceipt, ...actRest } = decl
        return {
          ...actRest,
          nodeId,
          bindings: decl.bindings.map((b) => ({ ...b, nodeId: reconcileId(reuse, `${dk}:bind:${b.name}`, gen) })),
          ownedRows: decl.ownedRows.map((o) => ({ ...o, nodeId: reconcileId(reuse, `${dk}:owned:${o.binding}.${o.collection}`, gen) })),
          inputs: decl.inputs.map((inp) => ({ ...inp, nodeId: reconcileId(reuse, `${dk}:input:${inp.name}`, gen) })),
          requires: decl.requires.map((g, idx) => ({ ...g, nodeId: reconcileId(reuse, `${dk}:guard:${g.refusal}:${idx}`, gen) })),
          sets: decl.sets.map((w, idx) => ({ ...w, nodeId: reconcileId(reuse, `${dk}:write:${w.binding}.${w.property}:${idx}`, gen) })),
          transfers: decl.transfers.map((t, idx) => ({
            ...t,
            nodeId: reconcileId(reuse, `${dk}:transfer:${t.ledger}:${t.from}->${t.to}:${idx}`, gen),
          })),
          timers: decl.timers.map((tm) => ({ ...tm, nodeId: reconcileId(reuse, `${dk}:timer:${tm.id}`, gen) })),
          commands: decl.commands.map((c, idx) => ({
            ...c,
            nodeId: reconcileId(reuse, `${dk}:cmd:${c.connector}.${c.operation}.${c.doctype}:${idx}`, gen),
          })),
          ...(acceptReceipt !== undefined
            ? { acceptReceipt: { ...acceptReceipt, nodeId: reconcileId(reuse, `${dk}:receipt`, gen) } }
            : {}),
        }
      }
      case "view":
        return {
          ...decl,
          nodeId,
          show: decl.show.map((s) => ({ ...s, nodeId: reconcileId(reuse, `${dk}:show:${s.alias}`, gen) })),
          sortBy: decl.sortBy.map((o) => ({ ...o, nodeId: reconcileId(reuse, `${dk}:sort:${o.column}`, gen) })),
        }
      case "goal":
        return {
          ...decl,
          nodeId,
          objectives: decl.objectives.map((o) => ({ ...o, nodeId: reconcileId(reuse, `${dk}:obj:${o.name}`, gen) })),
        }
      case "permissions":
        return {
          ...decl,
          nodeId,
          roles: decl.roles.map((r) => ({ ...r, nodeId: reconcileId(reuse, `${dk}:role:${r.role}`, gen) })),
        }
      case "labels":
        return {
          ...decl,
          nodeId,
          entries: decl.entries.map((e) => ({ ...e, nodeId: reconcileId(reuse, `${dk}:lbl:${e.targetKind}:${e.target}`, gen) })),
        }
    }
  })

  return { rootNodeId, file: ast.file, domain, declarations }
}

export function visualDocumentToAst(doc: VisualDocument): NornFile {
  const domain: DomainNode = {
    kind: "domain",
    namespace: doc.domain.namespace,
    version: doc.domain.version,
    scope: [...doc.domain.scope],
    access: doc.domain.access,
    ...(doc.domain.timezone !== undefined ? { timezone: doc.domain.timezone } : {}),
    span: doc.domain.span,
  }
  const declarations: TopLevelDecl[] = doc.declarations.map((decl): TopLevelDecl => {
    switch (decl.kind) {
      case "refusals":
        return {
          kind: "refusals",
          entries: decl.entries.map(({ nodeId: _id, ...rest }) => rest),
          span: decl.span,
        }
      case "object":
        return {
          kind: "object",
          name: decl.name,
          implements: [...decl.implements],
          ...(decl.extends !== undefined ? { extends: decl.extends } : {}),
          consumption: decl.consumption,
          markings: [...decl.markings],
          properties: decl.properties.map(({ nodeId: _id, ...rest }) => rest),
          links: decl.links.map(({ nodeId: _id, ...rest }) => rest),
          ownedRows: decl.ownedRows.map(({ nodeId: _id, ...rest }) => rest),
          unique: decl.unique.map((u) => [...u.fields]),
          ...(decl.lifecycle !== undefined
            ? {
                lifecycle: {
                  initial: decl.lifecycle.initial,
                  states: [...canonicalizeLifecycleStates(decl.lifecycle)],
                  transitions: decl.lifecycle.transitions.map(({ nodeId: _id, ...rest }) => rest),
                  endings: Array.isArray(decl.lifecycle.endings) ? [...decl.lifecycle.endings] : [],
                  span: decl.lifecycle.span,
                },
              }
            : {}),
          ledgers: decl.ledgers.map(({ nodeId: _id, ...rest }) => rest),
          noOverlaps: decl.noOverlaps.map(({ nodeId: _id, ...rest }) => rest),
          laws: decl.laws.map(({ nodeId: _id, ...rest }) => rest),
          span: decl.span,
        }
      case "action":
        return {
          kind: "action",
          name: decl.name,
          ...(decl.access !== undefined ? { access: decl.access } : {}),
          confidentialOutcome: [...decl.confidentialOutcome],
          bindings: decl.bindings.map(({ nodeId: _id, ...rest }) => rest),
          ownedRows: decl.ownedRows.map(({ nodeId: _id, ...rest }) => rest),
          inputs: decl.inputs.map(({ nodeId: _id, ...rest }) => rest),
          requires: decl.requires.map(({ nodeId: _id, ...rest }) => rest),
          sets: decl.sets.map(({ nodeId: _id, ...rest }) => rest),
          transfers: decl.transfers.map(({ nodeId: _id, ...rest }) => rest),
          timers: decl.timers.map(({ nodeId: _id, ...rest }) => rest),
          commands: decl.commands.map(({ nodeId: _id, ...rest }) => rest),
          ...(decl.acceptReceipt !== undefined
            ? {
                acceptReceipt: {
                  referenceField: decl.acceptReceipt.referenceField,
                  manifestDigest: decl.acceptReceipt.manifestDigest,
                  digestProperty: decl.acceptReceipt.digestProperty,
                  resultBindings: [...decl.acceptReceipt.resultBindings],
                  span: decl.acceptReceipt.span,
                },
              }
            : {}),
          span: decl.span,
        }
      case "view":
        return {
          kind: "view",
          name: decl.name,
          from: decl.from,
          ...(decl.access !== undefined ? { access: decl.access } : {}),
          ...(decl.only !== undefined ? { only: decl.only } : {}),
          groupBy: [...decl.groupBy],
          show: decl.show.map(({ nodeId: _id, ...rest }) => rest),
          sortBy: decl.sortBy.map(({ nodeId: _id, ...rest }) => rest),
          ...(decl.limitDefault !== undefined ? { limitDefault: decl.limitDefault } : {}),
          ...(decl.limitMax !== undefined ? { limitMax: decl.limitMax } : {}),
          span: decl.span,
        }
      case "goal":
        return {
          kind: "goal",
          id: decl.id,
          constraints: [...decl.constraints],
          objectives: decl.objectives.map(({ nodeId: _id, ...rest }) => rest),
          span: decl.span,
        }
      case "permissions":
        return {
          kind: "permissions",
          id: decl.id,
          roles: decl.roles.map(({ nodeId: _id, ...rest }) => rest),
          span: decl.span,
        }
      case "labels":
        return {
          kind: "labels",
          id: decl.id,
          layer: decl.layer,
          requiredLocales: [...decl.requiredLocales],
          entries: decl.entries.map(({ nodeId: _id, ...rest }) => rest),
          span: decl.span,
        }
    }
  })

  return { file: doc.file, domain, declarations, span: ZERO_SPAN }
}

function buildSelectionMap(doc: VisualDocument, parsed: NornFile | null, emitted: EmittedTs | null): readonly SelectionAnchor[] {
  const ns = doc.domain.namespace
  const tsLineBySpanStart = new Map<number, number>()
  if (emitted !== null) {
    for (const [line, span] of emitted.lineSpans.entries()) {
      if (!tsLineBySpanStart.has(span.start)) {
        tsLineBySpanStart.set(span.start, line)
      }
    }
  }
  const tsLineFor = (span: Span | null): number | null => {
    if (span === null) return null
    return tsLineBySpanStart.get(span.start) ?? null
  }

  const anchors: SelectionAnchor[] = []
  const domainSpan = parsed?.domain.span ?? null
  anchors.push({
    nodeId: doc.domain.nodeId,
    kind: "domain",
    nornSpan: domainSpan,
    tsLine: tsLineFor(domainSpan),
    artifactId: `${ns}.${doc.domain.access.includes(".") ? doc.domain.access.split(".").pop() : doc.domain.access}.policy`,
    pointer: "/payload/extensions/norn.v2~11.0.0/domain",
  })

  doc.declarations.forEach((decl, di) => {
    const pDecl = parsed?.declarations[di]
    const dSpan = pDecl?.span ?? null
    switch (decl.kind) {
      case "refusals": {
        anchors.push({ nodeId: decl.nodeId, kind: "refusals", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId: null, pointer: null })
        const pEntries = pDecl?.kind === "refusals" ? pDecl.entries : []
        decl.entries.forEach((e, i) => {
          const s = pEntries[i]?.span ?? null
          anchors.push({ nodeId: e.nodeId, kind: "refusalEntry", nornSpan: s, tsLine: tsLineFor(s), artifactId: null, pointer: null })
        })
        break
      }
      case "object": {
        const artifactId = `${ns}.${decl.name}.entity`
        anchors.push({ nodeId: decl.nodeId, kind: "object", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId, pointer: "/payload" })
        const pObj = pDecl?.kind === "object" ? pDecl : null
        decl.properties.forEach((p, i) => {
          const s = pObj?.properties[i]?.span ?? null
          anchors.push({
            nodeId: p.nodeId,
            kind: "property",
            nornSpan: s,
            tsLine: tsLineFor(s),
            artifactId,
            pointer: `/payload/extensions/norn.v2~11.0.0/object/properties/${p.name}`,
          })
        })
        decl.links.forEach((l, i) => {
          const s = pObj?.links[i]?.span ?? null
          anchors.push({
            nodeId: l.nodeId,
            kind: "link",
            nornSpan: s,
            tsLine: tsLineFor(s),
            artifactId,
            pointer: `/payload/extensions/norn.v2~11.0.0/object/links/${l.name}`,
          })
        })
        decl.ownedRows.forEach((o, i) => {
          const s = pObj?.ownedRows[i]?.span ?? null
          anchors.push({
            nodeId: o.nodeId,
            kind: "ownedRow",
            nornSpan: s,
            tsLine: tsLineFor(s),
            artifactId,
            pointer: `/payload/extensions/norn.v2~11.0.0/object/ownedRows/${o.name}`,
          })
        })
        decl.unique.forEach((u) => {
          anchors.push({ nodeId: u.nodeId, kind: "uniqueKey", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId, pointer: null })
        })
        if (decl.lifecycle !== undefined) {
          const lSpan = pObj?.lifecycle?.span ?? null
          anchors.push({
            nodeId: decl.lifecycle.nodeId,
            kind: "lifecycle",
            nornSpan: lSpan,
            tsLine: tsLineFor(lSpan),
            artifactId,
            pointer: "/payload/objectType/lifecycles/0",
          })
          decl.lifecycle.transitions.forEach((t, i) => {
            const s = pObj?.lifecycle?.transitions[i]?.span ?? null
            anchors.push({ nodeId: t.nodeId, kind: "transition", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
          })
        }
        decl.ledgers.forEach((led, i) => {
          const s = pObj?.ledgers[i]?.span ?? null
          anchors.push({
            nodeId: led.nodeId,
            kind: "ledger",
            nornSpan: s,
            tsLine: tsLineFor(s),
            artifactId,
            pointer: `/payload/extensions/norn.v2~11.0.0/ledgers/${i}`,
          })
        })
        decl.noOverlaps.forEach((no, i) => {
          const s = pObj?.noOverlaps[i]?.span ?? null
          anchors.push({ nodeId: no.nodeId, kind: "noOverlap", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        decl.laws.forEach((law, i) => {
          const s = pObj?.laws[i]?.span ?? null
          anchors.push({
            nodeId: law.nodeId,
            kind: "objectLaw",
            nornSpan: s,
            tsLine: tsLineFor(s),
            artifactId,
            pointer: `/payload/extensions/norn.v2~11.0.0/laws/${i}`,
          })
        })
        break
      }
      case "action": {
        const artifactId = `${ns}.${decl.name}.action`
        anchors.push({ nodeId: decl.nodeId, kind: "action", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId, pointer: "/payload" })
        const pAct = pDecl?.kind === "action" ? pDecl : null
        decl.bindings.forEach((b, i) => {
          const s = pAct?.bindings[i]?.span ?? null
          anchors.push({ nodeId: b.nodeId, kind: "actionBinding", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        decl.ownedRows.forEach((o, i) => {
          const s = pAct?.ownedRows[i]?.span ?? null
          anchors.push({ nodeId: o.nodeId, kind: "actionOwnedRow", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        decl.inputs.forEach((inp, i) => {
          const s = pAct?.inputs[i]?.span ?? null
          anchors.push({ nodeId: inp.nodeId, kind: "actionInput", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        decl.requires.forEach((g, i) => {
          const s = pAct?.requires[i]?.span ?? null
          anchors.push({
            nodeId: g.nodeId,
            kind: "guard",
            nornSpan: s,
            tsLine: tsLineFor(s),
            artifactId,
            pointer: `/payload/extensions/norn.v2~11.0.0/action/preconditions/${i}`,
          })
        })
        decl.sets.forEach((w, i) => {
          const s = pAct?.sets[i]?.span ?? null
          anchors.push({
            nodeId: w.nodeId,
            kind: "write",
            nornSpan: s,
            tsLine: tsLineFor(s),
            artifactId,
            pointer: `/payload/extensions/norn.v2~11.0.0/action/writes/${i}`,
          })
        })
        decl.transfers.forEach((t, i) => {
          const s = pAct?.transfers[i]?.span ?? null
          anchors.push({ nodeId: t.nodeId, kind: "transfer", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        decl.timers.forEach((tm, i) => {
          const s = pAct?.timers[i]?.span ?? null
          anchors.push({ nodeId: tm.nodeId, kind: "timer", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        decl.commands.forEach((c, i) => {
          const s = pAct?.commands[i]?.span ?? null
          anchors.push({ nodeId: c.nodeId, kind: "command", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        if (decl.acceptReceipt !== undefined) {
          const s = pAct?.acceptReceipt?.span ?? null
          anchors.push({ nodeId: decl.acceptReceipt.nodeId, kind: "receipt", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        }
        break
      }
      case "view": {
        const artifactId = `${ns}.${decl.from}.entity`
        anchors.push({ nodeId: decl.nodeId, kind: "view", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId, pointer: null })
        const pView = pDecl?.kind === "view" ? pDecl : null
        decl.show.forEach((sItem, i) => {
          const s = pView?.show[i]?.span ?? null
          anchors.push({ nodeId: sItem.nodeId, kind: "viewSelect", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        decl.sortBy.forEach((oItem, i) => {
          const s = pView?.sortBy[i]?.span ?? null
          anchors.push({ nodeId: oItem.nodeId, kind: "viewOrder", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        break
      }
      case "goal": {
        anchors.push({ nodeId: decl.nodeId, kind: "goal", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId: null, pointer: null })
        const pGoal = pDecl?.kind === "goal" ? pDecl : null
        decl.objectives.forEach((o, i) => {
          const s = pGoal?.objectives[i]?.span ?? null
          anchors.push({ nodeId: o.nodeId, kind: "goalObjective", nornSpan: s, tsLine: tsLineFor(s), artifactId: null, pointer: null })
        })
        break
      }
      case "permissions": {
        const artifactId = `${ns}.${decl.id}.policy`
        anchors.push({
          nodeId: decl.nodeId,
          kind: "permissions",
          nornSpan: dSpan,
          tsLine: tsLineFor(dSpan),
          artifactId,
          pointer: "/payload/extensions/norn.v2~11.0.0/access",
        })
        const pPerm = pDecl?.kind === "permissions" ? pDecl : null
        decl.roles.forEach((r, i) => {
          const s = pPerm?.roles[i]?.span ?? null
          anchors.push({ nodeId: r.nodeId, kind: "roleGrant", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        break
      }
      case "labels": {
        const artifactId = `${ns}.${decl.id}.labels`
        anchors.push({ nodeId: decl.nodeId, kind: "labels", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId, pointer: "/payload" })
        const pLbl = pDecl?.kind === "labels" ? pDecl : null
        decl.entries.forEach((e, i) => {
          const s = pLbl?.entries[i]?.span ?? null
          anchors.push({ nodeId: e.nodeId, kind: "labelEntry", nornSpan: s, tsLine: tsLineFor(s), artifactId, pointer: null })
        })
        break
      }
    }
  })

  return anchors
}

function findBestAnchorForSpan(anchors: readonly SelectionAnchor[], span: Span, matchCol = false): SelectionAnchor | null {
  let best: SelectionAnchor | null = null
  let bestSize = Number.POSITIVE_INFINITY
  for (const a of anchors) {
    if (a.nornSpan === null) continue
    const containsLine = span.line >= a.nornSpan.line && span.line <= a.nornSpan.endLine
    if (!containsLine) continue
    if (matchCol && a.nornSpan.line === a.nornSpan.endLine && span.line === a.nornSpan.line) {
      if (span.col < a.nornSpan.col || span.col > a.nornSpan.endCol) continue
    }
    const size = a.nornSpan.end - a.nornSpan.start
    if (size < bestSize) {
      bestSize = size
      best = a
    }
  }
  return best
}

function pointerPrefixMatches(anchorPointer: string, diagPointer: string): boolean {
  return diagPointer === anchorPointer || diagPointer.startsWith(`${anchorPointer}/`)
}

function inferFieldPathFromPointer(pointer: string | null): string | null {
  if (pointer === null) return null
  if (pointer.includes("/writes/")) return "value"
  if (pointer.includes("/preconditions/")) return "condition"
  if (pointer.includes("/properties/")) return "ty"
  if (pointer.includes("/lifecycles/")) return "transitions"
  if (pointer.includes("/ledgers/")) return "property"
  if (pointer.includes("/laws/")) return "body"
  return null
}

function mapDiagnosticToVisual(diag: Diagnostic, anchors: readonly SelectionAnchor[]): VisualDiagnostic {
  const artifactId = diag.artifactId ?? null
  const pointer = diag.pointer ?? null
  let matched: SelectionAnchor | null = null
  if (artifactId !== null && pointer !== null) {
    let bestLen = -1
    for (const a of anchors) {
      if (a.artifactId !== artifactId || a.pointer === null) continue
      if (pointerPrefixMatches(a.pointer, pointer) && a.pointer.length > bestLen) {
        bestLen = a.pointer.length
        matched = a
      }
    }
  }
  if (matched === null) {
    matched = findBestAnchorForSpan(anchors, diag.span)
  }
  if (matched === null && artifactId !== null) {
    matched = anchors.find((a) => a.artifactId === artifactId) ?? null
  }
  return {
    code: diag.code,
    severity: diag.severity,
    message: diag.message,
    nodeId: matched?.nodeId ?? null,
    fieldPath: inferFieldPathFromPointer(pointer),
    artifactId,
    pointer,
    span: diag.span,
  }
}

function computeInsertIndex<T extends { readonly nodeId: VisualNodeId }>(
  items: readonly T[],
  beforeNodeId?: VisualNodeId,
  afterNodeId?: VisualNodeId,
): number | { readonly error: string } {
  if (beforeNodeId !== undefined && afterNodeId !== undefined) {
    return { error: "specify at most one of beforeNodeId or afterNodeId" }
  }
  if (beforeNodeId !== undefined) {
    const idx = items.findIndex((x) => x.nodeId === beforeNodeId)
    if (idx < 0) return { error: `unknown sibling beforeNodeId '${beforeNodeId}'` }
    return idx
  }
  if (afterNodeId !== undefined) {
    const idx = items.findIndex((x) => x.nodeId === afterNodeId)
    if (idx < 0) return { error: `unknown sibling afterNodeId '${afterNodeId}'` }
    return idx + 1
  }
  return items.length
}

function spliceAt<T>(items: readonly T[], index: number, item: T): readonly T[] {
  return [...items.slice(0, index), item, ...items.slice(index)]
}

function moveInArray<T extends { readonly nodeId: VisualNodeId }>(
  items: readonly T[],
  nodeId: VisualNodeId,
  beforeNodeId?: VisualNodeId,
  afterNodeId?: VisualNodeId,
): { readonly next: readonly T[] } | { readonly error: string } {
  if (beforeNodeId !== undefined && afterNodeId !== undefined) {
    return { error: "specify at most one of beforeNodeId or afterNodeId" }
  }
  if (beforeNodeId === nodeId || afterNodeId === nodeId) {
    return { error: "cannot move a node relative to itself" }
  }
  const fromIdx = items.findIndex((x) => x.nodeId === nodeId)
  if (fromIdx < 0) {
    return { error: `node '${nodeId}' not found` }
  }
  const item = items[fromIdx]!
  const without = [...items.slice(0, fromIdx), ...items.slice(fromIdx + 1)]
  const insertIdx = computeInsertIndex(without, beforeNodeId, afterNodeId)
  if (typeof insertIdx !== "number") return insertIdx
  return { next: spliceAt(without, insertIdx, item) }
}

function isStringArray(v: unknown): v is readonly string[] {
  return Array.isArray(v) && v.every((x) => typeof x === "string")
}

function validateInsertNode(
  collection: VisualCollectionName,
  parentKind: string,
  raw: unknown,
): { readonly ok: true } | { readonly ok: false; readonly error: string } {
  if (!isPlainRecord(raw)) {
    return { ok: false, error: "inserted node must be a non-null JSON object" }
  }
  if (hasForbiddenKeysDeep(raw)) {
    return { ok: false, error: "inserted node contains forbidden property name" }
  }

  if (collection === "declarations") {
    const kind = raw["kind"]
    if (kind === "refusals") {
      if (!Array.isArray(raw["entries"])) return { ok: false, error: "refusals declaration requires entries array" }
      for (const el of raw["entries"]) {
        const sub = validateInsertNode("entries", "refusals", el)
        if (!sub.ok) return sub
      }
      return { ok: true }
    }
    if (kind === "object") {
      if (typeof raw["name"] !== "string" || raw["name"].length === 0) {
        return { ok: false, error: "object declaration requires non-empty string name" }
      }
      if (!isStringArray(raw["implements"]) || !isStringArray(raw["markings"])) {
        return { ok: false, error: "object declaration requires string arrays 'implements' and 'markings'" }
      }
      const nestedCollections = ["properties", "links", "ownedRows", "unique", "ledgers", "noOverlaps", "laws"] as const
      for (const k of nestedCollections) {
        const arr = raw[k]
        if (!Array.isArray(arr)) return { ok: false, error: `object declaration requires array '${k}'` }
        for (const el of arr) {
          const sub = validateInsertNode(k, "object", el)
          if (!sub.ok) return sub
        }
      }
      if (raw["lifecycle"] !== undefined) {
        const lc = raw["lifecycle"]
        if (
          !isPlainRecord(lc) ||
          !isStringArray(lc["states"]) ||
          typeof lc["initial"] !== "string" ||
          lc["initial"].length === 0 ||
          !Array.isArray(lc["transitions"])
        ) {
          return { ok: false, error: "object lifecycle requires states, initial, and transitions" }
        }
        if (lc["endings"] !== undefined && (!Array.isArray(lc["endings"]) || lc["endings"].length > 0)) {
          return { ok: false, error: "object lifecycle endings must be omitted or an empty array" }
        }
        for (const tr of lc["transitions"]) {
          const sub = validateInsertNode("transitions", "lifecycle", tr)
          if (!sub.ok) return sub
        }
      }
      const cons = raw["consumption"]
      if (cons !== "unrestricted" && cons !== "affine" && cons !== "linear") {
        return { ok: false, error: "object declaration requires valid consumption ('unrestricted' | 'affine' | 'linear')" }
      }
      return { ok: true }
    }
    if (kind === "action") {
      if (typeof raw["name"] !== "string" || raw["name"].length === 0) {
        return { ok: false, error: "action declaration requires non-empty string name" }
      }
      if (!isStringArray(raw["confidentialOutcome"])) {
        return { ok: false, error: "action declaration requires string array 'confidentialOutcome'" }
      }
      const nestedCollections = ["bindings", "ownedRows", "inputs", "requires", "sets", "transfers", "timers", "commands"] as const
      for (const k of nestedCollections) {
        const arr = raw[k]
        if (!Array.isArray(arr)) return { ok: false, error: `action declaration requires array '${k}'` }
        for (const el of arr) {
          const sub = validateInsertNode(k, "action", el)
          if (!sub.ok) return sub
        }
      }
      if (raw["acceptReceipt"] !== undefined) {
        const rc = raw["acceptReceipt"]
        if (
          !isPlainRecord(rc) ||
          typeof rc["referenceField"] !== "string" ||
          rc["referenceField"].length === 0 ||
          typeof rc["manifestDigest"] !== "string" ||
          rc["manifestDigest"].length === 0 ||
          typeof rc["digestProperty"] !== "string" ||
          rc["digestProperty"].length === 0 ||
          !isKeyValueArray(rc["resultBindings"])
        ) {
          return {
            ok: false,
            error: "action acceptReceipt requires referenceField, manifestDigest, digestProperty, and resultBindings array",
          }
        }
      }
      return { ok: true }
    }
    if (kind === "view") {
      if (typeof raw["name"] !== "string" || typeof raw["from"] !== "string") {
        return { ok: false, error: "view declaration requires string name and from" }
      }
      if (!isStringArray(raw["groupBy"]) || !Array.isArray(raw["show"]) || !Array.isArray(raw["sortBy"])) {
        return { ok: false, error: "view declaration requires groupBy, show, and sortBy arrays" }
      }
      for (const el of raw["show"]) {
        const sub = validateInsertNode("show", "view", el)
        if (!sub.ok) return sub
      }
      for (const el of raw["sortBy"]) {
        const sub = validateInsertNode("sortBy", "view", el)
        if (!sub.ok) return sub
      }
      return { ok: true }
    }
    if (kind === "goal") {
      if (typeof raw["id"] !== "string" || !isStringArray(raw["constraints"]) || !Array.isArray(raw["objectives"])) {
        return { ok: false, error: "goal declaration requires id, constraints, and objectives" }
      }
      for (const el of raw["objectives"]) {
        const sub = validateInsertNode("objectives", "goal", el)
        if (!sub.ok) return sub
      }
      return { ok: true }
    }
    if (kind === "permissions") {
      if (typeof raw["id"] !== "string" || !Array.isArray(raw["roles"])) {
        return { ok: false, error: "permissions declaration requires string id and roles array" }
      }
      for (const el of raw["roles"]) {
        const sub = validateInsertNode("roles", "permissions", el)
        if (!sub.ok) return sub
      }
      return { ok: true }
    }
    if (kind === "labels") {
      if (
        typeof raw["id"] !== "string" ||
        (raw["layer"] !== "base" && raw["layer"] !== "industry" && raw["layer"] !== "tenant") ||
        !isStringArray(raw["requiredLocales"]) ||
        !Array.isArray(raw["entries"])
      ) {
        return { ok: false, error: "labels declaration requires id, layer, requiredLocales, and entries" }
      }
      for (const el of raw["entries"]) {
        const sub = validateInsertNode("entries", "labels", el)
        if (!sub.ok) return sub
      }
      return { ok: true }
    }
    return { ok: false, error: `unsupported declaration kind '${String(kind)}'` }
  }

  if (collection === "properties") {
    if (typeof raw["name"] !== "string" || !isPlainRecord(raw["ty"]) || !isStringArray(raw["markings"])) {
      return { ok: false, error: "property requires string name, ty object, and markings array" }
    }
    return { ok: true }
  }
  if (collection === "links") {
    if (typeof raw["name"] !== "string" || typeof raw["target"] !== "string" || typeof raw["cardinality"] !== "string") {
      return { ok: false, error: "link requires name, target, and cardinality" }
    }
    return { ok: true }
  }
  if (collection === "ownedRows" && parentKind === "object") {
    if (typeof raw["name"] !== "string" || typeof raw["of"] !== "string" || typeof raw["max"] !== "number" || typeof raw["cascade"] !== "boolean") {
      return { ok: false, error: "object ownedRow requires name, of, max, and cascade" }
    }
    return { ok: true }
  }
  if (collection === "ownedRows" && parentKind === "action") {
    if (typeof raw["binding"] !== "string" || typeof raw["collection"] !== "string" || typeof raw["inputKey"] !== "string") {
      return { ok: false, error: "action ownedRow requires binding, collection, and inputKey" }
    }
    return { ok: true }
  }
  if (collection === "unique") {
    if (!isStringArray(raw["fields"]) || raw["fields"].length === 0) {
      return { ok: false, error: "unique key requires non-empty string fields array" }
    }
    return { ok: true }
  }
  if (collection === "transitions") {
    if (typeof raw["from"] !== "string" || typeof raw["to"] !== "string" || typeof raw["by"] !== "string") {
      return { ok: false, error: "transition requires string from, to, and by" }
    }
    return { ok: true }
  }
  if (collection === "ledgers") {
    if (typeof raw["id"] !== "string" || typeof raw["property"] !== "string" || typeof raw["negative"] !== "boolean") {
      return { ok: false, error: "ledger requires id, property, and negative" }
    }
    return { ok: true }
  }
  if (collection === "noOverlaps") {
    if (typeof raw["id"] !== "string" || typeof raw["start"] !== "string" || typeof raw["end"] !== "string" || !isStringArray(raw["groupBy"])) {
      return { ok: false, error: "noOverlap requires id, start, end, and groupBy" }
    }
    return { ok: true }
  }
  if (collection === "laws") {
    if (typeof raw["name"] !== "string" || typeof raw["alias"] !== "string" || !isPlainRecord(raw["body"])) {
      return { ok: false, error: "object law requires name, alias, and body expression" }
    }
    return { ok: true }
  }
  if (collection === "entries" && parentKind === "refusals") {
    if (typeof raw["code"] !== "string" || raw["code"].length === 0) {
      return { ok: false, error: "refusal entry requires non-empty code" }
    }
    return { ok: true }
  }
  if (collection === "entries" && parentKind === "labels") {
    if (typeof raw["targetKind"] !== "string" || typeof raw["target"] !== "string" || !isTranslationsArray(raw["translations"])) {
      return { ok: false, error: "label entry requires targetKind, target, and translations array" }
    }
    return { ok: true }
  }
  if (collection === "bindings") {
    if (typeof raw["mode"] !== "string" || typeof raw["name"] !== "string" || typeof raw["objectType"] !== "string") {
      return { ok: false, error: "action binding requires mode, name, and objectType" }
    }
    return { ok: true }
  }
  if (collection === "inputs") {
    if (typeof raw["name"] !== "string" || !isPlainRecord(raw["ty"])) {
      return { ok: false, error: "action input requires name and ty" }
    }
    return { ok: true }
  }
  if (collection === "requires") {
    if (!isPlainRecord(raw["condition"]) || typeof raw["refusal"] !== "string") {
      return { ok: false, error: "guard requires condition expression and refusal" }
    }
    return { ok: true }
  }
  if (collection === "sets") {
    if (typeof raw["binding"] !== "string" || typeof raw["property"] !== "string" || !isPlainRecord(raw["value"])) {
      return { ok: false, error: "write requires binding, property, and value expression" }
    }
    return { ok: true }
  }
  if (collection === "transfers") {
    if (typeof raw["ledger"] !== "string" || typeof raw["from"] !== "string" || typeof raw["to"] !== "string" || !isPlainRecord(raw["amount"])) {
      return { ok: false, error: "transfer requires ledger, from, to, and amount expression" }
    }
    return { ok: true }
  }
  if (collection === "timers") {
    if (typeof raw["id"] !== "string" || typeof raw["after"] !== "string" || typeof raw["action"] !== "string") {
      return { ok: false, error: "timer requires id, after, and action" }
    }
    return { ok: true }
  }
  if (collection === "commands") {
    if (typeof raw["connector"] !== "string" || typeof raw["operation"] !== "string" || typeof raw["doctype"] !== "string" || !isKeyValueArray(raw["fields"])) {
      return { ok: false, error: "command requires connector, operation, doctype, and fields array" }
    }
    return { ok: true }
  }
  if (collection === "show") {
    if (typeof raw["alias"] !== "string" || !isPlainRecord(raw["expr"])) {
      return { ok: false, error: "view select requires alias and expr" }
    }
    return { ok: true }
  }
  if (collection === "sortBy") {
    if (typeof raw["column"] !== "string" || (raw["direction"] !== "asc" && raw["direction"] !== "desc")) {
      return { ok: false, error: "view sortBy requires column and direction ('asc' | 'desc')" }
    }
    return { ok: true }
  }
  if (collection === "objectives") {
    if (
      typeof raw["name"] !== "string" ||
      typeof raw["view"] !== "string" ||
      typeof raw["column"] !== "string" ||
      typeof raw["unit"] !== "string" ||
      typeof raw["per"] !== "string" ||
      (raw["direction"] !== "min" && raw["direction"] !== "max") ||
      typeof raw["weight"] !== "number" ||
      typeof raw["minWeight"] !== "number" ||
      typeof raw["maxWeight"] !== "number"
    ) {
      return { ok: false, error: "goal objective requires name, view, column, unit, per, direction, weight, minWeight, and maxWeight" }
    }
    return { ok: true }
  }
  if (collection === "roles") {
    if (typeof raw["role"] !== "string" || !isStringArray(raw["run"]) || !isStringArray(raw["reveal"]) || !isStringArray(raw["declassify"])) {
      return { ok: false, error: "role grant requires role, run, reveal, and declassify arrays" }
    }
    return { ok: true }
  }
  return { ok: false, error: `unsupported collection '${collection}' for parent '${parentKind}'` }
}

function withFreshIds<T extends Record<string, unknown>>(raw: T, gen: OpaqueIdGenerator): T & { readonly nodeId: VisualNodeId } {
  const base = cloneSafe(raw) as Record<string, unknown>
  base["nodeId"] = gen.next()
  if (base["span"] === undefined) {
    base["span"] = ZERO_SPAN
  }
  const arrayKeys = [
    "entries",
    "properties",
    "links",
    "ownedRows",
    "unique",
    "transitions",
    "ledgers",
    "noOverlaps",
    "laws",
    "bindings",
    "inputs",
    "requires",
    "sets",
    "transfers",
    "timers",
    "commands",
    "show",
    "sortBy",
    "objectives",
    "roles",
  ] as const
  for (const key of arrayKeys) {
    const val = base[key]
    if (Array.isArray(val)) {
      base[key] = val.map((el) =>
        isPlainRecord(el) ? withFreshIds(el, gen) : el,
      )
    }
  }
  if (isPlainRecord(base["lifecycle"])) {
    const lc = withFreshIds(base["lifecycle"], gen) as Record<string, unknown>
    if (!Array.isArray(lc["endings"])) {
      lc["endings"] = []
    }
    if (typeof lc["initial"] === "string" && isStringArray(lc["states"]) && Array.isArray(lc["transitions"])) {
      lc["states"] = canonicalizeLifecycleStates({
        initial: lc["initial"],
        states: lc["states"],
        transitions: lc["transitions"] as readonly { readonly from: string; readonly to: string }[],
      })
    }
    base["lifecycle"] = lc
  }
  if (isPlainRecord(base["acceptReceipt"])) {
    const rc = withFreshIds(base["acceptReceipt"], gen) as Record<string, unknown>
    if (Array.isArray(rc["resultBindings"])) {
      rc["resultBindings"] = rc["resultBindings"].map((rb) =>
        isPlainRecord(rb) ? { ...rb, span: rb["span"] ?? ZERO_SPAN } : rb,
      )
    }
    base["acceptReceipt"] = rc
  }
  if (Array.isArray(base["fields"]) && typeof base["connector"] === "string") {
    base["fields"] = base["fields"].map((f) =>
      isPlainRecord(f) ? { ...f, span: f["span"] ?? ZERO_SPAN } : f,
    )
  }
  if (Array.isArray(base["translations"]) && typeof base["targetKind"] === "string") {
    base["translations"] = base["translations"].map((t) =>
      isPlainRecord(t) ? { ...t, span: t["span"] ?? ZERO_SPAN } : t,
    )
  }
  return base as T & { readonly nodeId: VisualNodeId }
}

function parseSnippetExpr(exprSource: string): ExprNode {
  if (/[\r\n]/.test(exprSource)) {
    throw new Error("expression snippet must be single-line")
  }
  const wrapped = `domain _tmp version 1.0.0\n  access _tmp.d\nobject _O\n  x as Bool\naction _a\n  pins o as _O\n  set\n    | o.x = ${exprSource}\n`
  const ast = parseNorn(wrapped, "<expr>.norn")
  if (ast.declarations.length !== 2) {
    throw new Error(`invalid expression '${exprSource}'`)
  }
  const act = ast.declarations[1]
  if (
    act === undefined ||
    act.kind !== "action" ||
    act.sets.length !== 1 ||
    act.requires.length !== 0 ||
    act.transfers.length !== 0 ||
    act.timers.length !== 0 ||
    act.commands.length !== 0 ||
    act.acceptReceipt !== undefined
  ) {
    throw new Error(`invalid expression '${exprSource}'`)
  }
  return act.sets[0]!.value
}

function parseSnippetType(typeSource: string): TypeNode {
  if (/[\r\n]/.test(typeSource)) {
    throw new Error("type snippet must be single-line")
  }
  const wrapped = `domain _tmp version 1.0.0\n  access _tmp.d\nobject _O\n  x as ${typeSource}\n`
  const ast = parseNorn(wrapped, "<type>.norn")
  if (ast.declarations.length !== 1) {
    throw new Error(`invalid type '${typeSource}'`)
  }
  const obj = ast.declarations[0]
  if (
    obj === undefined ||
    obj.kind !== "object" ||
    obj.properties.length !== 1 ||
    obj.links.length !== 0 ||
    obj.ownedRows.length !== 0 ||
    obj.unique.length !== 0 ||
    obj.ledgers.length !== 0 ||
    obj.noOverlaps.length !== 0 ||
    obj.laws.length !== 0 ||
    obj.lifecycle !== undefined
  ) {
    throw new Error(`invalid type '${typeSource}'`)
  }
  const prop = obj.properties[0]!
  if (prop.markings.length !== 0 || prop.protectedBy !== undefined) {
    throw new Error("type snippet must not include property modifiers; edit markings or protectedBy fields directly")
  }
  return prop.ty
}

function isKeyValueArray(v: unknown): boolean {
  return (
    Array.isArray(v) &&
    v.every(
      (item) =>
        isPlainRecord(item) &&
        typeof item["key"] === "string" &&
        item["key"].length > 0 &&
        typeof item["value"] === "string",
    )
  )
}

function isTranslationsArray(v: unknown): boolean {
  return (
    Array.isArray(v) &&
    v.every(
      (item) =>
        isPlainRecord(item) &&
        typeof item["locale"] === "string" &&
        item["locale"].length > 0 &&
        typeof item["text"] === "string",
    )
  )
}

function isNonEmptyString(v: unknown): v is string {
  return typeof v === "string" && v.length > 0
}

function isOptionalString(v: unknown): boolean {
  return v === undefined || v === null || typeof v === "string"
}

function isFiniteNumber(v: unknown): v is number {
  return typeof v === "number" && Number.isFinite(v)
}

const VALID_REFUSAL_CATEGORIES: ReadonlySet<string> = new Set(["precondition", "permission", "conflict", "invalid", "limit"])
const VALID_CONSUMPTIONS: ReadonlySet<string> = new Set(["unrestricted", "affine", "linear"])
const VALID_CARDINALITIES: ReadonlySet<string> = new Set(["one", "optional", "many", "oneOrMore"])
const VALID_BINDING_MODES: ReadonlySet<string> = new Set(["pins", "consumes", "creates"])
const VALID_LABEL_LAYERS: ReadonlySet<string> = new Set(["base", "industry", "tenant"])

function validateEditableFieldValue(nodeKind: string, fieldPath: string, value: unknown): string | null {
  switch (`${nodeKind}.${fieldPath}`) {
    case "domain.namespace":
    case "domain.version":
    case "domain.access":
    case "refusalEntry.code":
    case "object.name":
    case "property.name":
    case "link.name":
    case "link.target":
    case "ownedRow.name":
    case "ownedRow.of":
    case "lifecycle.initial":
    case "transition.from":
    case "transition.to":
    case "transition.by":
    case "ledger.id":
    case "ledger.property":
    case "noOverlap.id":
    case "noOverlap.start":
    case "noOverlap.end":
    case "objectLaw.name":
    case "objectLaw.alias":
    case "action.name":
    case "actionBinding.name":
    case "actionBinding.objectType":
    case "actionOwnedRow.binding":
    case "actionOwnedRow.collection":
    case "actionOwnedRow.inputKey":
    case "actionInput.name":
    case "guard.refusal":
    case "write.binding":
    case "write.property":
    case "transfer.ledger":
    case "transfer.from":
    case "transfer.to":
    case "timer.id":
    case "timer.after":
    case "timer.action":
    case "command.connector":
    case "command.operation":
    case "command.doctype":
    case "receipt.referenceField":
    case "receipt.manifestDigest":
    case "receipt.digestProperty":
    case "view.name":
    case "view.from":
    case "viewSelect.alias":
    case "viewOrder.column":
    case "goal.id":
    case "goalObjective.name":
    case "goalObjective.view":
    case "goalObjective.column":
    case "goalObjective.unit":
    case "goalObjective.per":
    case "permissions.id":
    case "roleGrant.role":
    case "labels.id":
    case "labelEntry.targetKind":
    case "labelEntry.target":
      return isNonEmptyString(value) ? null : `${nodeKind}.${fieldPath} must be a non-empty string`

    case "domain.timezone":
    case "object.extends":
    case "property.protectedBy":
    case "ledger.unit":
    case "action.access":
    case "view.access":
      return isOptionalString(value) ? null : `${nodeKind}.${fieldPath} must be a string or null`

    case "refusalEntry.category":
      return value === undefined || value === null || (typeof value === "string" && VALID_REFUSAL_CATEGORIES.has(value))
        ? null
        : "refusalEntry.category must be a valid refusal category or null"

    case "object.consumption":
      return typeof value === "string" && VALID_CONSUMPTIONS.has(value)
        ? null
        : "object.consumption must be 'unrestricted', 'affine', or 'linear'"

    case "link.cardinality":
      return typeof value === "string" && VALID_CARDINALITIES.has(value)
        ? null
        : "link.cardinality must be 'one', 'optional', 'many', or 'oneOrMore'"

    case "actionBinding.mode":
      return typeof value === "string" && VALID_BINDING_MODES.has(value)
        ? null
        : "actionBinding.mode must be 'pins', 'consumes', or 'creates'"

    case "viewOrder.direction":
      return value === "asc" || value === "desc" ? null : "viewOrder.direction must be 'asc' or 'desc'"

    case "goalObjective.direction":
      return value === "min" || value === "max" ? null : "goalObjective.direction must be 'min' or 'max'"

    case "labels.layer":
      return typeof value === "string" && VALID_LABEL_LAYERS.has(value)
        ? null
        : "labels.layer must be 'base', 'industry', or 'tenant'"

    case "ownedRow.cascade":
    case "ledger.negative":
      return typeof value === "boolean" ? null : `${nodeKind}.${fieldPath} must be a boolean`

    case "ownedRow.max":
      return isFiniteNumber(value) && Number.isInteger(value) && value >= 1 ? null : "ownedRow.max must be a positive integer"

    case "goalObjective.weight":
    case "goalObjective.minWeight":
    case "goalObjective.maxWeight":
      return isFiniteNumber(value) ? null : `${nodeKind}.${fieldPath} must be a finite number`

    case "view.limitDefault":
    case "view.limitMax":
      return value === undefined || value === null || (isFiniteNumber(value) && Number.isInteger(value) && value >= 1)
        ? null
        : `${nodeKind}.${fieldPath} must be a positive integer or null`

    case "uniqueKey.fields":
      return isStringArray(value) && value.length > 0 ? null : "uniqueKey.fields must be a non-empty string array"

    case "domain.scope":
    case "object.implements":
    case "object.markings":
    case "property.markings":
    case "lifecycle.states":
    case "noOverlap.groupBy":
    case "action.confidentialOutcome":
    case "view.groupBy":
    case "goal.constraints":
    case "roleGrant.run":
    case "roleGrant.reveal":
    case "roleGrant.declassify":
    case "labels.requiredLocales":
      return isStringArray(value) ? null : `${nodeKind}.${fieldPath} must be a string array`

    case "command.fields":
    case "receipt.resultBindings":
      return isKeyValueArray(value) ? null : `${nodeKind}.${fieldPath} must be an array of { key, value } entries`

    case "labelEntry.translations":
      return isTranslationsArray(value) ? null : "labelEntry.translations must be an array of { locale, text } entries"

    case "property.ty":
    case "actionInput.ty":
      return typeof value === "string" || (isPlainRecord(value) && typeof value["kind"] === "string")
        ? null
        : `${nodeKind}.ty must be a type snippet string or typed TypeNode object`

    case "guard.condition":
    case "write.value":
    case "transfer.amount":
    case "objectLaw.body":
      return typeof value === "string" || (isPlainRecord(value) && typeof value["kind"] === "string")
        ? null
        : `${nodeKind}.${fieldPath} must be an expression snippet string or ExprNode object`

    case "objectLaw.condition":
    case "view.only":
      return value === undefined || value === null || typeof value === "string" || (isPlainRecord(value) && typeof value["kind"] === "string")
        ? null
        : `${nodeKind}.${fieldPath} must be an expression snippet string, ExprNode object, or null`

    case "viewSelect.expr":
      return isPlainRecord(value) && (value["kind"] === "field" || value["kind"] === "agg")
        ? null
        : "viewSelect.expr must be a valid ViewSelectExpr object"

    default:
      return `unsupported field '${nodeKind}.${fieldPath}'`
  }
}

function updateRecordField<T extends Record<string, unknown>>(
  node: T,
  nodeKind: string,
  fieldPath: string,
  value: unknown,
): { readonly ok: true; readonly next: T } | { readonly ok: false; readonly error: string } {
  if (FORBIDDEN_KEYS.has(fieldPath)) {
    return { ok: false, error: `field '${fieldPath}' is forbidden` }
  }
  const allowed = ALLOWED_FIELDS_BY_NODE_KIND.get(nodeKind)
  if (allowed === undefined || !allowed.has(fieldPath)) {
    return { ok: false, error: `field '${fieldPath}' is not editable on '${nodeKind}'` }
  }
  if (hasForbiddenKeysDeep(value)) {
    return { ok: false, error: `value for '${fieldPath}' contains forbidden property name or exceeds nesting depth` }
  }
  const valueErr = validateEditableFieldValue(nodeKind, fieldPath, value)
  if (valueErr !== null) {
    return { ok: false, error: valueErr }
  }
  const next = cloneSafe(node) as Record<string, unknown>
  if (value === undefined || value === null) {
    delete next[fieldPath]
  } else if (fieldPath === "ty" && typeof value === "string") {
    next[fieldPath] = parseSnippetType(value)
  } else if (
    (fieldPath === "value" || fieldPath === "condition" || fieldPath === "body" || fieldPath === "amount" || fieldPath === "only") &&
    typeof value === "string"
  ) {
    next[fieldPath] = parseSnippetExpr(value)
  } else if (fieldPath === "fields" && nodeKind === "command" && Array.isArray(value)) {
    next[fieldPath] = cloneSafe(value).map((f) => ({ ...(f as Record<string, unknown>), span: (f as Record<string, unknown>)["span"] ?? ZERO_SPAN }))
  } else if (fieldPath === "resultBindings" && nodeKind === "receipt" && Array.isArray(value)) {
    next[fieldPath] = cloneSafe(value).map((f) => ({ ...(f as Record<string, unknown>), span: (f as Record<string, unknown>)["span"] ?? ZERO_SPAN }))
  } else if (fieldPath === "translations" && nodeKind === "labelEntry" && Array.isArray(value)) {
    next[fieldPath] = cloneSafe(value).map((f) => ({ ...(f as Record<string, unknown>), span: (f as Record<string, unknown>)["span"] ?? ZERO_SPAN }))
  } else {
    next[fieldPath] = cloneSafe(value)
  }
  return { ok: true, next: next as T }
}

function validateOpRuntime(raw: unknown): { readonly ok: true; readonly op: BridgeCommandOp } | { readonly ok: false; readonly error: string } {
  if (!isPlainRecord(raw) || typeof raw["kind"] !== "string") {
    return { ok: false, error: "command op must be an object with string kind" }
  }
  if (hasForbiddenKeysDeep(raw)) {
    return { ok: false, error: "command op contains forbidden property name" }
  }
  const kind = raw["kind"]
  switch (kind) {
    case "updateDomain": {
      if (!isPlainRecord(raw["patch"])) {
        return { ok: false, error: "updateDomain requires a patch object" }
      }
      const allowedDomain = ALLOWED_FIELDS_BY_NODE_KIND.get("domain")!
      for (const k of Object.keys(raw["patch"])) {
        if (!allowedDomain.has(k)) {
          return { ok: false, error: `unknown domain patch field '${k}'` }
        }
      }
      const p = raw["patch"]
      if (p["namespace"] !== undefined && typeof p["namespace"] !== "string") return { ok: false, error: "domain.namespace must be a string" }
      if (p["version"] !== undefined && typeof p["version"] !== "string") return { ok: false, error: "domain.version must be a string" }
      if (p["access"] !== undefined && typeof p["access"] !== "string") return { ok: false, error: "domain.access must be a string" }
      if (p["scope"] !== undefined && !isStringArray(p["scope"])) return { ok: false, error: "domain.scope must be a string array" }
      if (p["timezone"] !== undefined && p["timezone"] !== null && typeof p["timezone"] !== "string") {
        return { ok: false, error: "domain.timezone must be a string or null" }
      }
      return { ok: true, op: cloneSafe(raw) as unknown as BridgeCommandOp }
    }
    case "insertNode": {
      if (typeof raw["parentNodeId"] !== "string" || typeof raw["collection"] !== "string" || !VALID_COLLECTIONS.has(raw["collection"])) {
        return { ok: false, error: "insertNode requires string parentNodeId and valid collection" }
      }
      if (raw["beforeNodeId"] !== undefined && typeof raw["beforeNodeId"] !== "string") {
        return { ok: false, error: "beforeNodeId must be a string" }
      }
      if (raw["afterNodeId"] !== undefined && typeof raw["afterNodeId"] !== "string") {
        return { ok: false, error: "afterNodeId must be a string" }
      }
      if (!isPlainRecord(raw["node"])) {
        return { ok: false, error: "insertNode requires a non-null node object" }
      }
      return { ok: true, op: cloneSafe(raw) as unknown as BridgeCommandOp }
    }
    case "moveNode": {
      if (typeof raw["nodeId"] !== "string") {
        return { ok: false, error: "moveNode requires string nodeId" }
      }
      if (raw["beforeNodeId"] !== undefined && typeof raw["beforeNodeId"] !== "string") {
        return { ok: false, error: "beforeNodeId must be a string" }
      }
      if (raw["afterNodeId"] !== undefined && typeof raw["afterNodeId"] !== "string") {
        return { ok: false, error: "afterNodeId must be a string" }
      }
      return { ok: true, op: cloneSafe(raw) as unknown as BridgeCommandOp }
    }
    case "updateNodeField": {
      if (typeof raw["nodeId"] !== "string" || typeof raw["fieldPath"] !== "string" || raw["fieldPath"].length === 0) {
        return { ok: false, error: "updateNodeField requires string nodeId and non-empty fieldPath" }
      }
      return { ok: true, op: cloneSafe(raw) as unknown as BridgeCommandOp }
    }
    case "deleteNode": {
      if (typeof raw["nodeId"] !== "string") {
        return { ok: false, error: "deleteNode requires string nodeId" }
      }
      return { ok: true, op: cloneSafe(raw) as unknown as BridgeCommandOp }
    }
    case "replaceFromSource": {
      if ((raw["dsl"] !== "norn" && raw["dsl"] !== "ts") || typeof raw["source"] !== "string") {
        return { ok: false, error: "replaceFromSource requires dsl ('norn' | 'ts') and string source" }
      }
      return { ok: true, op: cloneSafe(raw) as unknown as BridgeCommandOp }
    }
    case "discardInvalidSource":
      return { ok: true, op: { kind: "discardInvalidSource" } }
    default:
      return { ok: false, error: `unknown command op kind '${kind}'` }
  }
}

function childNodeKind(collection: VisualCollectionName, parentKind: string): string {
  switch (collection) {
    case "entries":
      return parentKind === "labels" ? "labelEntry" : "refusalEntry"
    case "properties":
      return "property"
    case "links":
      return "link"
    case "ownedRows":
      return parentKind === "action" ? "actionOwnedRow" : "ownedRow"
    case "unique":
      return "uniqueKey"
    case "transitions":
      return "transition"
    case "ledgers":
      return "ledger"
    case "noOverlaps":
      return "noOverlap"
    case "laws":
      return "objectLaw"
    case "bindings":
      return "actionBinding"
    case "inputs":
      return "actionInput"
    case "requires":
      return "guard"
    case "sets":
      return "write"
    case "transfers":
      return "transfer"
    case "timers":
      return "timer"
    case "commands":
      return "command"
    case "show":
      return "viewSelect"
    case "sortBy":
      return "viewOrder"
    case "objectives":
      return "goalObjective"
    case "roles":
      return "roleGrant"
    case "declarations":
      return "declaration"
  }
}

export class VisualBuilderSession {
  private readonly idGen: OpaqueIdGenerator
  private revision = 1
  private draft: VisualDocument
  private draftSource: DraftSources
  private diagnostics: readonly VisualDiagnostic[] = []
  private selectionMap: readonly SelectionAnchor[] = []
  private admittedSnapshot: AdmittedSnapshot | null = null
  private readonly commandLog = new Map<string, CompactCommandRecord>()
  private readonly runOptions: RunOptions
  private commandQueue: Promise<void> = Promise.resolve()

  private constructor(initialDoc: VisualDocument, idGen: OpaqueIdGenerator, runOptions: RunOptions) {
    this.idGen = idGen
    this.draft = initialDoc
    this.runOptions = runOptions
    const synced = this.syncDraftOutputs(initialDoc)
    this.draftSource = synced.draftSource
    this.diagnostics = synced.diagnostics
    this.selectionMap = synced.selectionMap
  }

  private runSerialized<T>(fn: () => Promise<T>): Promise<T> {
    const prev = this.commandQueue
    let release!: () => void
    this.commandQueue = new Promise<void>((resolve) => {
      release = resolve
    })
    return prev.then(async () => {
      try {
        return await fn()
      } finally {
        release()
      }
    })
  }

  static fromNorn(source: string, options: RunOptions = {}): VisualBuilderSession {
    const file = options.file ?? "pack.norn"
    const ast = parseNorn(source, file)
    const idGen = new OpaqueIdGenerator()
    return new VisualBuilderSession(astToVisualDocument(ast, idGen), idGen, { ...options, file })
  }

  static empty(
    init: {
      readonly file?: string
      readonly namespace: string
      readonly version?: string
      readonly scope?: readonly string[]
      readonly access?: string
      readonly timezone?: string
    },
    options: RunOptions = {},
  ): VisualBuilderSession {
    const file = init.file ?? `${init.namespace}.norn`
    const scopeLine = init.scope && init.scope.length > 0 ? `  scoped_by ${init.scope.join(", ")}\n` : ""
    const tzLine = init.timezone ? `  timezone ${JSON.stringify(init.timezone)}\n` : ""
    const src = `domain ${init.namespace} version ${init.version ?? "1.0.0"}\n${scopeLine}  access ${init.access ?? `${init.namespace}.desk`}\n${tzLine}\npermissions desk\n  role clerk\n`
    return VisualBuilderSession.fromNorn(src, { ...options, file })
  }

  getSnapshot(): VisualSessionSnapshot {
    return {
      revision: this.revision,
      draft: cloneSafe(this.draft),
      draftSource: cloneSafe(this.draftSource),
      diagnostics: cloneSafe(this.diagnostics),
      selectionMap: cloneSafe(this.selectionMap),
      admittedSnapshot: publishAdmitted(this.admittedSnapshot),
    }
  }

  getSelectionAnchor(nodeId: VisualNodeId): SelectionAnchor | null {
    const found = this.selectionMap.find((a) => a.nodeId === nodeId)
    return found === undefined ? null : cloneSafe(found)
  }

  resolveNodeAtNornLine(line: number, col?: number): VisualNodeId | null {
    const anchor = findBestAnchorForSpan(
      this.selectionMap,
      {
        file: this.draft.file,
        start: 0,
        end: 0,
        line,
        col: col ?? 1,
        endLine: line,
        endCol: col ?? 1,
      },
      col !== undefined,
    )
    return anchor?.nodeId ?? null
  }

  resolveNodeAtTsLine(line: number): VisualNodeId | null {
    let best: SelectionAnchor | null = null
    for (const a of this.selectionMap) {
      if (a.tsLine === null) continue
      if (a.tsLine <= line && (best === null || a.tsLine >= (best.tsLine ?? 0))) {
        best = a
      }
    }
    return best?.nodeId ?? null
  }

  private syncDraftOutputs(doc: VisualDocument): {
    readonly draftSource: DraftSources
    readonly diagnostics: readonly VisualDiagnostic[]
    readonly selectionMap: readonly SelectionAnchor[]
  } {
    let nornText: string | null = null
    let tsText: string | null = null
    let parsed: NornFile | null = null
    let emitted: EmittedTs | null = null
    const rawDiags: Diagnostic[] = []

    try {
      const ast = visualDocumentToAst(doc)
      const candidateNorn = formatAst(ast)
      const reparsed = parseNorn(candidateNorn, doc.file)
      const expectedCanonical = canonicalJson(stripAstSpans(ast))
      const actualCanonical = canonicalJson(stripAstSpans(reparsed))
      if (expectedCanonical !== actualCanonical) {
        rawDiags.push({
          code: "NORN-BRIDGE-AST-DRIFT",
          severity: "error",
          message: "draft field values produced syntax that does not round-trip to the same AST",
          span: ZERO_SPAN,
        })
      } else {
        parsed = reparsed
        emitted = emitTs(reparsed)
        nornText = candidateNorn
        tsText = emitted.code
      }
    } catch (err) {
      if (err instanceof NornLangError) {
        rawDiags.push(...err.diagnostics)
      } else {
        rawDiags.push({
          code: "NORN-BRIDGE-DRAFT-ERROR",
          severity: "error",
          message: err instanceof Error ? err.message : String(err),
          span: ZERO_SPAN,
        })
      }
    }

    const selectionMap = buildSelectionMap(doc, parsed, emitted)
    const diagnostics = rawDiags.map((d) => mapDiagnosticToVisual(d, selectionMap))
    return {
      draftSource: { norn: nornText, ts: tsText, rawInvalidSource: null },
      diagnostics,
      selectionMap,
    }
  }

  private recordCommand(commandId: string, record: CompactCommandRecord): void {
    if (this.commandLog.size >= MAX_COMMAND_LOG) {
      const oldest = this.commandLog.keys().next().value
      if (oldest !== undefined) {
        this.commandLog.delete(oldest)
      }
    }
    this.commandLog.set(commandId, record)
  }

  applyCommand(cmd: BridgeCommand, runOverrides?: Pick<RunOptions, "org" | "env">): Promise<CommandResult> {
    return this.runSerialized(async () => {
      if (typeof cmd.commandId !== "string" || cmd.commandId.trim().length === 0 || cmd.commandId.length > MAX_COMMAND_ID_LEN) {
        return {
          ok: false,
          code: "NORN-BRIDGE-COMMAND-ID",
          message: `commandId must be a non-empty string up to ${MAX_COMMAND_ID_LEN} characters`,
          currentRevision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
        }
      }

      const validatedOp = validateOpRuntime(cmd.op)
      if (!validatedOp.ok) {
        return {
          ok: false,
          code: "NORN-BRIDGE-INVALID-OP",
          message: validatedOp.error,
          currentRevision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
        }
      }

      const fingerprint = sha256Hex(canonicalJson({ expectedRevision: cmd.expectedRevision, op: validatedOp.op }))
      const prior = this.commandLog.get(cmd.commandId)
      if (prior !== undefined) {
        if (prior.fingerprint !== fingerprint) {
          return {
            ok: false,
            code: "NORN-BRIDGE-COMMAND-ID-REUSED",
            message: `commandId '${cmd.commandId}' was already used with a different request payload`,
            currentRevision: this.revision,
            diagnostics: cloneSafe(this.diagnostics),
          }
        }
        return {
          ok: true,
          idempotentReplay: true,
          revision: this.revision,
          changedNodeIds: [...prior.changedNodeIds],
          ...(prior.insertedNodeId !== undefined ? { insertedNodeId: prior.insertedNodeId } : {}),
          diagnostics: cloneSafe(this.diagnostics),
          draft: cloneSafe(this.draft),
          draftSource: cloneSafe(this.draftSource),
          selectionMap: cloneSafe(this.selectionMap),
          admittedSnapshot: publishAdmitted(this.admittedSnapshot),
        }
      }

      if (cmd.expectedRevision !== this.revision) {
        return {
          ok: false,
          code: "NORN-BRIDGE-STALE-REVISION",
          message: `stale expectedRevision ${cmd.expectedRevision}; current revision is ${this.revision}`,
          currentRevision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
        }
      }

      if (
        this.draftSource.rawInvalidSource !== null &&
        validatedOp.op.kind !== "replaceFromSource" &&
        validatedOp.op.kind !== "discardInvalidSource"
      ) {
        return {
          ok: false,
          code: "NORN-BRIDGE-INVALID-RAW-SOURCE",
          message: "current draft has unparsed source edits; repair via replaceFromSource or discard via discardInvalidSource before visual edits",
          currentRevision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
        }
      }

      const applied = await this.executeOp(validatedOp.op, runOverrides)
      if (!applied.ok) {
        return {
          ok: false,
          code: applied.code,
          message: applied.message,
          currentRevision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
        }
      }

      const idCheck = assertUniqueNodeIds(applied.nextDraft)
      if (!idCheck.ok) {
        return {
          ok: false,
          code: "NORN-BRIDGE-DUPLICATE-NODE-ID",
          message: idCheck.error,
          currentRevision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
        }
      }

      this.revision += 1
      this.draft = applied.nextDraft
      this.draftSource = applied.draftSource
      this.diagnostics = applied.diagnostics
      this.selectionMap = applied.selectionMap

      this.recordCommand(cmd.commandId, {
        fingerprint,
        revision: this.revision,
        changedNodeIds: applied.changedNodeIds,
        ...(applied.insertedNodeId !== undefined ? { insertedNodeId: applied.insertedNodeId } : {}),
      })

      return {
        ok: true,
        idempotentReplay: false,
        revision: this.revision,
        changedNodeIds: [...applied.changedNodeIds],
        ...(applied.insertedNodeId !== undefined ? { insertedNodeId: applied.insertedNodeId } : {}),
        diagnostics: cloneSafe(this.diagnostics),
        draft: cloneSafe(this.draft),
        draftSource: cloneSafe(this.draftSource),
        selectionMap: cloneSafe(this.selectionMap),
        admittedSnapshot: publishAdmitted(this.admittedSnapshot),
      }
    })
  }

  private async executeOp(
    op: BridgeCommandOp,
    runOverrides?: Pick<RunOptions, "org" | "env">,
  ): Promise<
    | {
        readonly ok: true
        readonly nextDraft: VisualDocument
        readonly changedNodeIds: readonly VisualNodeId[]
        readonly insertedNodeId?: VisualNodeId
        readonly draftSource: DraftSources
        readonly diagnostics: readonly VisualDiagnostic[]
        readonly selectionMap: readonly SelectionAnchor[]
      }
    | { readonly ok: false; readonly code: string; readonly message: string }
  > {
    switch (op.kind) {
      case "discardInvalidSource": {
        const synced = this.syncDraftOutputs(this.draft)
        return {
          ok: true,
          nextDraft: this.draft,
          changedNodeIds: [this.draft.rootNodeId],
          ...synced,
        }
      }

      case "updateDomain": {
        const prev = this.draft.domain
        const nextDomain: VisualDomain = {
          ...prev,
          ...(op.patch.namespace !== undefined ? { namespace: op.patch.namespace } : {}),
          ...(op.patch.version !== undefined ? { version: op.patch.version } : {}),
          ...(op.patch.scope !== undefined ? { scope: [...op.patch.scope] } : {}),
          ...(op.patch.access !== undefined ? { access: op.patch.access } : {}),
          ...(op.patch.timezone === null
            ? {}
            : op.patch.timezone !== undefined
              ? { timezone: op.patch.timezone }
              : prev.timezone !== undefined
                ? { timezone: prev.timezone }
                : {}),
        }
        if (op.patch.timezone === null) {
          delete (nextDomain as { timezone?: string }).timezone
        }
        const nextDraft: VisualDocument = { ...this.draft, domain: nextDomain }
        const synced = this.syncDraftOutputs(nextDraft)
        return { ok: true, nextDraft, changedNodeIds: [nextDomain.nodeId], ...synced }
      }

      case "insertNode": {
        const parentKind = this.findParentKind(this.draft, op.parentNodeId)
        if (parentKind === null) {
          return { ok: false, code: "NORN-BRIDGE-INSERT-INVALID", message: `parentNodeId '${op.parentNodeId}' not found` }
        }
        const shapeCheck = validateInsertNode(op.collection, parentKind, op.node)
        if (!shapeCheck.ok) {
          return { ok: false, code: "NORN-BRIDGE-INSERT-INVALID", message: shapeCheck.error }
        }
        const fresh = withFreshIds(op.node, this.idGen)
        const insertedNodeId = fresh.nodeId
        const res = this.insertIntoCollection(this.draft, op.parentNodeId, op.collection, fresh, op.beforeNodeId, op.afterNodeId)
        if ("error" in res) {
          return { ok: false, code: "NORN-BRIDGE-INSERT-INVALID", message: res.error }
        }
        const normalized = normalizeDocument(res.nextDraft)
        const synced = this.syncDraftOutputs(normalized)
        return {
          ok: true,
          nextDraft: normalized,
          changedNodeIds: [op.parentNodeId, insertedNodeId],
          insertedNodeId,
          ...synced,
        }
      }

      case "moveNode": {
        const res = this.moveInDocument(this.draft, op.nodeId, op.beforeNodeId, op.afterNodeId)
        if ("error" in res) {
          return { ok: false, code: "NORN-BRIDGE-MOVE-INVALID", message: res.error }
        }
        const normalized = normalizeDocument(res.nextDraft)
        const synced = this.syncDraftOutputs(normalized)
        return {
          ok: true,
          nextDraft: normalized,
          changedNodeIds: [res.parentNodeId, op.nodeId],
          ...synced,
        }
      }

      case "updateNodeField": {
        let nextDraft: VisualDocument
        try {
          const res = this.updateFieldInDocument(this.draft, op.nodeId, op.fieldPath, op.value)
          if ("error" in res) {
            return { ok: false, code: "NORN-BRIDGE-UPDATE-INVALID", message: res.error }
          }
          nextDraft = normalizeDocument(res.nextDraft)
        } catch (err) {
          return {
            ok: false,
            code: "NORN-BRIDGE-FIELD-VALUE",
            message: err instanceof Error ? err.message : String(err),
          }
        }
        const synced = this.syncDraftOutputs(nextDraft)
        return {
          ok: true,
          nextDraft,
          changedNodeIds: [op.nodeId],
          ...synced,
        }
      }

      case "deleteNode": {
        const res = this.deleteFromDocument(this.draft, op.nodeId)
        if ("error" in res) {
          return { ok: false, code: "NORN-BRIDGE-DELETE-INVALID", message: res.error }
        }
        const normalized = normalizeDocument(res.nextDraft)
        const synced = this.syncDraftOutputs(normalized)
        return {
          ok: true,
          nextDraft: normalized,
          changedNodeIds: [res.parentNodeId, op.nodeId],
          ...synced,
        }
      }

      case "replaceFromSource": {
        if (op.dsl === "norn") {
          try {
            const lexed = lexWithMeta(op.source, this.draft.file)
            if (lexed.commentSpans.length > 0) {
              throw new NornLangError([
                {
                  code: "NORN-LANG-FMT-COMMENTS",
                  severity: "error",
                  message: "visual bridge refuses to strip '#' comments; remove comments before syncing source",
                  span: lexed.commentSpans[0]!,
                },
              ])
            }
            const ast = parseNorn(op.source, this.draft.file)
            const nextDraft = normalizeDocument(astToVisualDocument(ast, this.idGen, this.draft))
            const synced = this.syncDraftOutputs(nextDraft)
            return {
              ok: true,
              nextDraft,
              changedNodeIds: [nextDraft.rootNodeId],
              ...synced,
            }
          } catch (err) {
            const diags: VisualDiagnostic[] =
              err instanceof NornLangError
                ? err.diagnostics.map((d) => ({
                    code: d.code,
                    severity: d.severity,
                    message: d.message,
                    nodeId: null,
                    fieldPath: null,
                    artifactId: d.artifactId ?? null,
                    pointer: d.pointer ?? null,
                    span: d.span,
                  }))
                : [
                    {
                      code: "NORN-BRIDGE-PARSE-ERROR",
                      severity: "error",
                      message: err instanceof Error ? err.message : String(err),
                      nodeId: null,
                      fieldPath: null,
                      artifactId: null,
                      pointer: null,
                    },
                  ]
            return {
              ok: true,
              nextDraft: this.draft,
              changedNodeIds: [],
              draftSource: { norn: null, ts: null, rawInvalidSource: op.source },
              diagnostics: diags,
              selectionMap: this.selectionMap,
            }
          }
        }

        const dir = mkdtempSync(join(tmpdir(), "norn-bridge-ts-"))
        try {
          const tsPath = join(dir, "input.ts")
          writeFileSync(tsPath, op.source, "utf8")
          const mergedOpts: RunOptions = {
            ...this.runOptions,
            ...(runOverrides?.org !== undefined ? { org: runOverrides.org } : {}),
            ...(runOverrides?.env !== undefined ? { env: runOverrides.env } : {}),
          }
          const compiled = await compileTsFile(tsPath, mergedOpts)
          const printed = printIrToNorn(compiled.artifacts)
          const ast = parseNorn(printed, this.draft.file)
          const nextDraft = astToVisualDocument(ast, this.idGen, this.draft)
          const synced = this.syncDraftOutputs(nextDraft)
          return {
            ok: true,
            nextDraft,
            changedNodeIds: [nextDraft.rootNodeId],
            ...synced,
          }
        } catch (err) {
          const sanitize = (msg: string): string => msg.replaceAll(dir, "<ts-source>")
          const diags: VisualDiagnostic[] =
            err instanceof NornLangError
              ? err.diagnostics.map((d) => ({
                  code: d.code,
                  severity: d.severity,
                  message: sanitize(d.message),
                  nodeId: null,
                  fieldPath: null,
                  artifactId: d.artifactId ?? null,
                  pointer: d.pointer ?? null,
                  span: d.span,
                }))
              : [
                  {
                    code: "NORN-BRIDGE-TS-REVERSE-ERROR",
                    severity: "error",
                    message: sanitize(err instanceof Error ? err.message : String(err)),
                    nodeId: null,
                    fieldPath: null,
                    artifactId: null,
                    pointer: null,
                  },
                ]
          return {
            ok: true,
            nextDraft: this.draft,
            changedNodeIds: [],
            draftSource: { norn: null, ts: null, rawInvalidSource: op.source },
            diagnostics: diags,
            selectionMap: this.selectionMap,
          }
        } finally {
          rmSync(dir, { recursive: true, force: true })
        }
      }
    }
  }

  private findParentKind(doc: VisualDocument, parentNodeId: VisualNodeId): string | null {
    if (parentNodeId === doc.rootNodeId) return "root"
    for (const decl of doc.declarations) {
      if (decl.nodeId === parentNodeId) return decl.kind
      if (decl.kind === "object" && decl.lifecycle !== undefined && decl.lifecycle.nodeId === parentNodeId) {
        return "lifecycle"
      }
    }
    return null
  }

  private insertIntoCollection(
    doc: VisualDocument,
    parentNodeId: VisualNodeId,
    collection: VisualCollectionName,
    fresh: Record<string, unknown> & { readonly nodeId: VisualNodeId },
    beforeNodeId?: VisualNodeId,
    afterNodeId?: VisualNodeId,
  ): { readonly nextDraft: VisualDocument } | { readonly error: string } {
    if (parentNodeId === doc.rootNodeId && collection === "declarations") {
      const idx = computeInsertIndex(doc.declarations, beforeNodeId, afterNodeId)
      if (typeof idx !== "number") return idx
      return {
        nextDraft: { ...doc, declarations: spliceAt(doc.declarations, idx, fresh as unknown as VisualDecl) },
      }
    }

    let found = false
    let errorMsg: string | null = null
    const nextDecls = doc.declarations.map((decl): VisualDecl => {
      if (decl.kind === "object" && decl.lifecycle !== undefined && decl.lifecycle.nodeId === parentNodeId && collection === "transitions") {
        found = true
        const idx = computeInsertIndex(decl.lifecycle.transitions, beforeNodeId, afterNodeId)
        if (typeof idx !== "number") {
          errorMsg = idx.error
          return decl
        }
        const tr = fresh as unknown as VisualTransition
        const states = new Set(decl.lifecycle.states)
        states.add(tr.from)
        states.add(tr.to)
        return {
          ...decl,
          lifecycle: {
            ...decl.lifecycle,
            states: [...states],
            transitions: spliceAt(decl.lifecycle.transitions, idx, tr),
          },
        }
      }
      if (decl.nodeId !== parentNodeId) return decl
      found = true
      const rec = decl as unknown as Record<string, unknown>
      const arr = rec[collection]
      if (!Array.isArray(arr)) {
        errorMsg = `parent '${parentNodeId}' (${decl.kind}) has no collection '${collection}'`
        return decl
      }
      const typedArr = arr as readonly { readonly nodeId: VisualNodeId }[]
      const idx = computeInsertIndex(typedArr, beforeNodeId, afterNodeId)
      if (typeof idx !== "number") {
        errorMsg = idx.error
        return decl
      }
      return { ...decl, [collection]: spliceAt(typedArr, idx, fresh) } as VisualDecl
    })

    if (errorMsg !== null) return { error: errorMsg }
    if (!found) return { error: `parentNodeId '${parentNodeId}' not found for collection '${collection}'` }
    return { nextDraft: { ...doc, declarations: nextDecls } }
  }

  private moveInDocument(
    doc: VisualDocument,
    nodeId: VisualNodeId,
    beforeNodeId?: VisualNodeId,
    afterNodeId?: VisualNodeId,
  ): { readonly nextDraft: VisualDocument; readonly parentNodeId: VisualNodeId } | { readonly error: string } {
    if (doc.declarations.some((d) => d.nodeId === nodeId)) {
      const moved = moveInArray(doc.declarations, nodeId, beforeNodeId, afterNodeId)
      if ("error" in moved) return moved
      return { nextDraft: { ...doc, declarations: moved.next }, parentNodeId: doc.rootNodeId }
    }

    let parentNodeId: VisualNodeId | null = null
    let errorMsg: string | null = null
    const nextDecls = doc.declarations.map((decl): VisualDecl => {
      if (decl.kind === "object" && decl.lifecycle !== undefined && decl.lifecycle.transitions.some((t) => t.nodeId === nodeId)) {
        parentNodeId = decl.lifecycle.nodeId
        const moved = moveInArray(decl.lifecycle.transitions, nodeId, beforeNodeId, afterNodeId)
        if ("error" in moved) {
          errorMsg = moved.error
          return decl
        }
        return { ...decl, lifecycle: { ...decl.lifecycle, transitions: moved.next } }
      }
      const rec = decl as unknown as Record<string, unknown>
      for (const col of CHILD_COLLECTIONS) {
        const arr = rec[col]
        if (!Array.isArray(arr)) continue
        const typed = arr as readonly { readonly nodeId: VisualNodeId }[]
        if (typed.some((item) => item.nodeId === nodeId)) {
          parentNodeId = decl.nodeId
          const moved = moveInArray(typed, nodeId, beforeNodeId, afterNodeId)
          if ("error" in moved) {
            errorMsg = moved.error
            return decl
          }
          return { ...decl, [col]: moved.next } as VisualDecl
        }
      }
      return decl
    })

    if (errorMsg !== null) return { error: errorMsg }
    if (parentNodeId === null) return { error: `node '${nodeId}' not found in any movable collection` }
    return { nextDraft: { ...doc, declarations: nextDecls }, parentNodeId }
  }

  private updateFieldInDocument(
    doc: VisualDocument,
    nodeId: VisualNodeId,
    fieldPath: string,
    value: unknown,
  ): { readonly nextDraft: VisualDocument } | { readonly error: string } {
    if (doc.domain.nodeId === nodeId) {
      const updated = updateRecordField(doc.domain as unknown as Record<string, unknown>, "domain", fieldPath, value)
      if (!updated.ok) return { error: updated.error }
      return { nextDraft: { ...doc, domain: updated.next as unknown as VisualDomain } }
    }

    let found = false
    let errorMsg: string | null = null
    const nextDecls = doc.declarations.map((decl): VisualDecl => {
      if (decl.nodeId === nodeId) {
        found = true
        const updated = updateRecordField(decl as unknown as Record<string, unknown>, decl.kind, fieldPath, value)
        if (!updated.ok) {
          errorMsg = updated.error
          return decl
        }
        return updated.next as unknown as VisualDecl
      }
      if (decl.kind === "object" && decl.lifecycle !== undefined) {
        if (decl.lifecycle.nodeId === nodeId) {
          found = true
          const updated = updateRecordField(decl.lifecycle as unknown as Record<string, unknown>, "lifecycle", fieldPath, value)
          if (!updated.ok) {
            errorMsg = updated.error
            return decl
          }
          return { ...decl, lifecycle: updated.next as unknown as VisualLifecycle }
        }
        if (decl.lifecycle.transitions.some((t) => t.nodeId === nodeId)) {
          found = true
          const nextTrs = decl.lifecycle.transitions.map((t) => {
            if (t.nodeId !== nodeId) return t
            const updated = updateRecordField(t as unknown as Record<string, unknown>, "transition", fieldPath, value)
            if (!updated.ok) {
              errorMsg = updated.error
              return t
            }
            return updated.next as unknown as VisualTransition
          })
          return { ...decl, lifecycle: { ...decl.lifecycle, transitions: nextTrs } }
        }
      }
      if (decl.kind === "action" && decl.acceptReceipt !== undefined && decl.acceptReceipt.nodeId === nodeId) {
        found = true
        const updated = updateRecordField(decl.acceptReceipt as unknown as Record<string, unknown>, "receipt", fieldPath, value)
        if (!updated.ok) {
          errorMsg = updated.error
          return decl
        }
        return { ...decl, acceptReceipt: updated.next as unknown as VisualReceipt }
      }
      const rec = decl as unknown as Record<string, unknown>
      for (const col of CHILD_COLLECTIONS) {
        const arr = rec[col]
        if (!Array.isArray(arr)) continue
        const typed = arr as readonly (Record<string, unknown> & { readonly nodeId: VisualNodeId })[]
        if (typed.some((item) => item.nodeId === nodeId)) {
          found = true
          const itemKind = childNodeKind(col, decl.kind)
          const nextItems = typed.map((item) => {
            if (item.nodeId !== nodeId) return item
            const updated = updateRecordField(item, itemKind, fieldPath, value)
            if (!updated.ok) {
              errorMsg = updated.error
              return item
            }
            return updated.next
          })
          return { ...decl, [col]: nextItems } as VisualDecl
        }
      }
      return decl
    })

    if (errorMsg !== null) return { error: errorMsg }
    if (!found) return { error: `node '${nodeId}' not found` }
    return { nextDraft: { ...doc, declarations: nextDecls } }
  }

  private deleteFromDocument(
    doc: VisualDocument,
    nodeId: VisualNodeId,
  ): { readonly nextDraft: VisualDocument; readonly parentNodeId: VisualNodeId } | { readonly error: string } {
    if (nodeId === doc.rootNodeId || nodeId === doc.domain.nodeId) {
      return { error: "cannot delete root or domain node" }
    }
    if (doc.declarations.some((d) => d.nodeId === nodeId)) {
      return {
        nextDraft: { ...doc, declarations: doc.declarations.filter((d) => d.nodeId !== nodeId) },
        parentNodeId: doc.rootNodeId,
      }
    }

    let parentNodeId: VisualNodeId | null = null
    const nextDecls = doc.declarations.map((decl): VisualDecl => {
      if (decl.kind === "object" && decl.lifecycle !== undefined) {
        if (decl.lifecycle.nodeId === nodeId) {
          parentNodeId = decl.nodeId
          const next = { ...decl }
          delete (next as { lifecycle?: VisualLifecycle }).lifecycle
          return next
        }
        if (decl.lifecycle.transitions.some((t) => t.nodeId === nodeId)) {
          parentNodeId = decl.lifecycle.nodeId
          return {
            ...decl,
            lifecycle: {
              ...decl.lifecycle,
              transitions: decl.lifecycle.transitions.filter((t) => t.nodeId !== nodeId),
            },
          }
        }
      }
      if (decl.kind === "action" && decl.acceptReceipt !== undefined && decl.acceptReceipt.nodeId === nodeId) {
        parentNodeId = decl.nodeId
        const next = { ...decl }
        delete (next as { acceptReceipt?: VisualReceipt }).acceptReceipt
        return next
      }
      const rec = decl as unknown as Record<string, unknown>
      for (const col of CHILD_COLLECTIONS) {
        const arr = rec[col]
        if (!Array.isArray(arr)) continue
        const typed = arr as readonly { readonly nodeId: VisualNodeId }[]
        if (typed.some((item) => item.nodeId === nodeId)) {
          parentNodeId = decl.nodeId
          return { ...decl, [col]: typed.filter((item) => item.nodeId !== nodeId) } as VisualDecl
        }
      }
      return decl
    })

    if (parentNodeId === null) return { error: `node '${nodeId}' not found` }
    return { nextDraft: { ...doc, declarations: nextDecls }, parentNodeId }
  }

  async verify(options: RunOptions & { readonly expectedRevision?: number } = {}): Promise<VerifyResult> {
    const captured = await this.runSerialized(async () => ({
      targetRevision: this.revision,
      targetNorn: this.draftSource.norn,
      targetTs: this.draftSource.ts ?? "",
      targetDoc: cloneSafe(this.draft),
      targetSelection: cloneSafe(this.selectionMap),
      targetFile: this.draft.file,
      targetDiagnostics: cloneSafe(this.diagnostics),
      targetAdmitted: publishAdmitted(this.admittedSnapshot),
    }))

    if (options.expectedRevision !== undefined && options.expectedRevision !== captured.targetRevision) {
      return {
        admitted: false,
        stale: true,
        verifiedRevision: options.expectedRevision,
        revision: captured.targetRevision,
        diagnostics: captured.targetDiagnostics,
        admittedSnapshot: captured.targetAdmitted,
      }
    }

    if (captured.targetNorn === null) {
      return {
        admitted: false,
        stale: false,
        verifiedRevision: captured.targetRevision,
        revision: captured.targetRevision,
        diagnostics: captured.targetDiagnostics,
        admittedSnapshot: captured.targetAdmitted,
      }
    }

    const nornSource = captured.targetNorn
    const merged: RunOptions = { ...this.runOptions, ...options, file: captured.targetFile }
    let checked
    let compiled = null
    let mapped: VisualDiagnostic[] = []
    try {
      checked = await checkNorn(nornSource, merged)
      mapped = checked.diagnostics.map((d) => mapDiagnosticToVisual(d, captured.targetSelection))
      if (checked.admitted) {
        compiled = await compileNorn(nornSource, merged)
      }
    } catch (err) {
      checked = { admitted: false, receiptSha256: undefined, diagnostics: [] }
      mapped =
        err instanceof NornLangError
          ? err.diagnostics.map((d) => mapDiagnosticToVisual(d, captured.targetSelection))
          : [
              {
                code: "NORN-BRIDGE-VERIFY-ERROR",
                severity: "error",
                message: err instanceof Error ? err.message : String(err),
                nodeId: null,
                fieldPath: null,
                artifactId: null,
                pointer: null,
              },
            ]
    }

    return this.runSerialized(async () => {
      if (this.revision !== captured.targetRevision) {
        return {
          admitted: false,
          stale: true,
          verifiedRevision: captured.targetRevision,
          revision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
          admittedSnapshot: publishAdmitted(this.admittedSnapshot),
        }
      }

      this.diagnostics = mapped
      if (!checked.admitted || compiled === null) {
        return {
          admitted: false,
          stale: false,
          verifiedRevision: captured.targetRevision,
          revision: this.revision,
          diagnostics: cloneSafe(this.diagnostics),
          admittedSnapshot: publishAdmitted(this.admittedSnapshot),
        }
      }

      const verifiedAst = parseNorn(nornSource, captured.targetFile)
      const verifiedDoc = astToVisualDocument(verifiedAst, this.idGen, captured.targetDoc)
      const snapshot: AdmittedSnapshot = deepFreeze({
        revision: captured.targetRevision,
        semanticHash: compiled.semanticHash,
        definitionHashes: Object.fromEntries(compiled.definitionHashes),
        artifacts: cloneSafe(compiled.artifacts),
        receiptSha256: checked.receiptSha256 ?? null,
        nornSource,
        tsSource: captured.targetTs,
        document: verifiedDoc,
      })
      this.admittedSnapshot = snapshot
      return {
        admitted: true,
        stale: false,
        verifiedRevision: captured.targetRevision,
        revision: this.revision,
        diagnostics: cloneSafe(this.diagnostics),
        admittedSnapshot: publishAdmitted(snapshot),
      }
    })
  }

  async runScenario(
    scenario: Record<string, unknown>,
    options: RunOptions & { readonly target?: "draft" | "admitted"; readonly expectedRevision?: number } = {},
  ): Promise<VisualScenarioResult> {
    const target = options.target ?? "draft"
    const captured = await this.runSerialized(async () => ({
      revision: target === "admitted" ? this.admittedSnapshot?.revision ?? null : this.revision,
      currentRevision: this.revision,
      source: target === "admitted" ? this.admittedSnapshot?.nornSource ?? null : this.draftSource.norn,
      file: this.draft.file,
    }))
    if (options.expectedRevision !== undefined && options.expectedRevision !== captured.revision) {
      throw new NornLangError([
        {
          code: "NORN-BRIDGE-STALE-REVISION",
          severity: "error",
          message: `stale expectedRevision ${options.expectedRevision}; current ${target} revision is ${String(captured.revision)}`,
          span: ZERO_SPAN,
        },
      ])
    }
    if (captured.source === null || captured.revision === null) {
      throw new Error(target === "admitted" ? "no admitted snapshot exists yet" : "current draft has no valid .norn source")
    }
    const result = await testNorn(captured.source, cloneSafe(scenario), { ...this.runOptions, ...options, file: captured.file })
    return {
      ...result,
      revision: captured.revision,
      target,
    }
  }
}

export type VisualConsumption = ConsumptionKind
