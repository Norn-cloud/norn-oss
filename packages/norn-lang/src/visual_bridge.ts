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
import { parseNorn } from "./parser.ts"
import { printIrToNorn } from "./print_ir.ts"
import { checkNorn, compileNorn, compileTsFile, testNorn, type RunOptions, type ScenarioTestResult } from "./runner.ts"
import { NornLangError, type Diagnostic, type Span } from "./span.ts"

const ZERO_SPAN: Span = { file: "<visual>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 }
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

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

class OpaqueIdGenerator {
  private counter = 0

  next(): VisualNodeId {
    this.counter += 1
    return `nd_${String(this.counter).padStart(6, "0")}`
  }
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
        for (const u of decl.unique) out.set(`${dk}:uniq:${u.fields.join(",")}`, u.nodeId)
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
                  states: [...decl.lifecycle.states],
                  transitions: decl.lifecycle.transitions.map(({ nodeId: _id, ...rest }) => rest),
                  endings: [...decl.lifecycle.endings],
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
    pointer: "/payload",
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
        anchors.push({ nodeId: decl.nodeId, kind: "permissions", nornSpan: dSpan, tsLine: tsLineFor(dSpan), artifactId, pointer: "/payload" })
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

function findBestAnchorForSpan(anchors: readonly SelectionAnchor[], span: Span): SelectionAnchor | null {
  let best: SelectionAnchor | null = null
  let bestSize = Number.POSITIVE_INFINITY
  for (const a of anchors) {
    if (a.nornSpan === null) continue
    const containsLine = span.line >= a.nornSpan.line && span.line <= a.nornSpan.endLine
    if (!containsLine) continue
    const size = a.nornSpan.end - a.nornSpan.start
    if (size < bestSize) {
      bestSize = size
      best = a
    }
  }
  return best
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
    matched = anchors.find((a) => a.artifactId === artifactId && a.pointer === pointer) ?? null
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

function withFreshIds<T extends Record<string, unknown>>(raw: T, gen: OpaqueIdGenerator): T & { readonly nodeId: VisualNodeId } {
  const base = { ...raw, nodeId: gen.next() } as Record<string, unknown>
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
        el !== null && typeof el === "object" && !Array.isArray(el) ? withFreshIds(el as Record<string, unknown>, gen) : el,
      )
    }
  }
  if (base["lifecycle"] !== null && typeof base["lifecycle"] === "object" && !Array.isArray(base["lifecycle"])) {
    base["lifecycle"] = withFreshIds(base["lifecycle"] as Record<string, unknown>, gen)
  }
  if (base["acceptReceipt"] !== null && typeof base["acceptReceipt"] === "object" && !Array.isArray(base["acceptReceipt"])) {
    base["acceptReceipt"] = withFreshIds(base["acceptReceipt"] as Record<string, unknown>, gen)
  }
  return base as T & { readonly nodeId: VisualNodeId }
}

function parseSnippetExpr(exprSource: string): ExprNode {
  const wrapped = `domain _tmp version 1.0.0\n  access _tmp.d\nobject _O\n  x as Bool\naction _a\n  pins o as _O\n  set\n    | o.x = ${exprSource}\n`
  const ast = parseNorn(wrapped, "<expr>.norn")
  const act = ast.declarations.find((d) => d.kind === "action")
  if (act === undefined || act.kind !== "action" || act.sets[0] === undefined) {
    throw new Error(`invalid expression '${exprSource}'`)
  }
  return act.sets[0].value
}

function parseSnippetType(typeSource: string): TypeNode {
  const wrapped = `domain _tmp version 1.0.0\n  access _tmp.d\nobject _O\n  x as ${typeSource}\n`
  const ast = parseNorn(wrapped, "<type>.norn")
  const obj = ast.declarations.find((d) => d.kind === "object")
  if (obj === undefined || obj.kind !== "object" || obj.properties[0] === undefined) {
    throw new Error(`invalid type '${typeSource}'`)
  }
  return obj.properties[0].ty
}

function updateRecordField<T extends Record<string, unknown>>(node: T, fieldPath: string, value: unknown): T {
  const next = { ...node } as Record<string, unknown>
  if (fieldPath === "ty" && typeof value === "string") {
    next[fieldPath] = parseSnippetType(value)
  } else if ((fieldPath === "value" || fieldPath === "condition" || fieldPath === "body" || fieldPath === "amount" || fieldPath === "only") && typeof value === "string") {
    next[fieldPath] = parseSnippetExpr(value)
  } else if (value === undefined) {
    delete next[fieldPath]
  } else {
    next[fieldPath] = value
  }
  return next as T
}

export class VisualBuilderSession {
  private readonly idGen: OpaqueIdGenerator
  private revision = 1
  private draft: VisualDocument
  private draftSource: DraftSources
  private diagnostics: readonly VisualDiagnostic[] = []
  private selectionMap: readonly SelectionAnchor[] = []
  private admittedSnapshot: AdmittedSnapshot | null = null
  private readonly commandLog = new Map<string, CommandResult>()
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
      draft: this.draft,
      draftSource: this.draftSource,
      diagnostics: this.diagnostics,
      selectionMap: this.selectionMap,
      admittedSnapshot: this.admittedSnapshot,
    }
  }

  getSelectionAnchor(nodeId: VisualNodeId): SelectionAnchor | null {
    return this.selectionMap.find((a) => a.nodeId === nodeId) ?? null
  }

  resolveNodeAtNornLine(line: number): VisualNodeId | null {
    const anchor = findBestAnchorForSpan(this.selectionMap, {
      file: this.draft.file,
      start: 0,
      end: 0,
      line,
      col: 1,
      endLine: line,
      endCol: 1,
    })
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
      nornText = formatAst(ast)
      parsed = parseNorn(nornText, doc.file)
      emitted = emitTs(parsed)
      tsText = emitted.code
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

  applyCommand(cmd: BridgeCommand): Promise<CommandResult> {
    return this.runSerialized(async () => {
      if (cmd.commandId.trim().length === 0) {
        return {
          ok: false,
          code: "NORN-BRIDGE-COMMAND-ID",
          message: "commandId must be a non-empty string",
          currentRevision: this.revision,
          diagnostics: this.diagnostics,
        }
      }

      const prior = this.commandLog.get(cmd.commandId)
      if (prior !== undefined) {
        return prior.ok ? { ...prior, idempotentReplay: true } : prior
      }

      if (cmd.expectedRevision !== this.revision) {
        return {
          ok: false,
          code: "NORN-BRIDGE-STALE-REVISION",
          message: `stale expectedRevision ${cmd.expectedRevision}; current revision is ${this.revision}`,
          currentRevision: this.revision,
          diagnostics: this.diagnostics,
        }
      }

      const applied = await this.executeOp(cmd.op)
      if (!applied.ok) {
        return {
          ok: false,
          code: applied.code,
          message: applied.message,
          currentRevision: this.revision,
          diagnostics: this.diagnostics,
        }
      }

      this.revision += 1
      this.draft = applied.nextDraft
      this.draftSource = applied.draftSource
      this.diagnostics = applied.diagnostics
      this.selectionMap = applied.selectionMap

      const result: CommandResult = {
        ok: true,
        idempotentReplay: false,
        revision: this.revision,
        changedNodeIds: applied.changedNodeIds,
        ...(applied.insertedNodeId !== undefined ? { insertedNodeId: applied.insertedNodeId } : {}),
        diagnostics: this.diagnostics,
        draft: this.draft,
        draftSource: this.draftSource,
        selectionMap: this.selectionMap,
        admittedSnapshot: this.admittedSnapshot,
      }
      this.commandLog.set(cmd.commandId, result)
      return result
    })
  }

  private async executeOp(
    op: BridgeCommandOp,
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
        const fresh = withFreshIds(op.node, this.idGen)
        const insertedNodeId = fresh.nodeId
        const res = this.insertIntoCollection(this.draft, op.parentNodeId, op.collection, fresh, op.beforeNodeId, op.afterNodeId)
        if ("error" in res) {
          return { ok: false, code: "NORN-BRIDGE-INSERT-INVALID", message: res.error }
        }
        const synced = this.syncDraftOutputs(res.nextDraft)
        return {
          ok: true,
          nextDraft: res.nextDraft,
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
        const synced = this.syncDraftOutputs(res.nextDraft)
        return {
          ok: true,
          nextDraft: res.nextDraft,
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
          nextDraft = res.nextDraft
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
        const synced = this.syncDraftOutputs(res.nextDraft)
        return {
          ok: true,
          nextDraft: res.nextDraft,
          changedNodeIds: [res.parentNodeId, op.nodeId],
          ...synced,
        }
      }

      case "replaceFromSource": {
        if (op.dsl === "norn") {
          try {
            const ast = parseNorn(op.source, this.draft.file)
            const nextDraft = astToVisualDocument(ast, this.idGen, this.draft)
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
                ? err.diagnostics.map((d) => mapDiagnosticToVisual(d, this.selectionMap))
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
          const compiled = await compileTsFile(tsPath, this.runOptions)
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
          const diags: VisualDiagnostic[] =
            err instanceof NornLangError
              ? err.diagnostics.map((d) => mapDiagnosticToVisual(d, this.selectionMap))
              : [
                  {
                    code: "NORN-BRIDGE-TS-REVERSE-ERROR",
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
        } finally {
          rmSync(dir, { recursive: true, force: true })
        }
      }
    }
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

    const childCollections: readonly VisualCollectionName[] = [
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
      for (const col of childCollections) {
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
    if (fieldPath === "nodeId" || fieldPath === "kind") {
      return { error: `field '${fieldPath}' is immutable` }
    }
    if (doc.domain.nodeId === nodeId) {
      const nextDomain = updateRecordField(doc.domain as unknown as Record<string, unknown>, fieldPath, value) as unknown as VisualDomain
      return { nextDraft: { ...doc, domain: nextDomain } }
    }

    const childCollections: readonly VisualCollectionName[] = [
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

    let found = false
    const nextDecls = doc.declarations.map((decl): VisualDecl => {
      if (decl.nodeId === nodeId) {
        found = true
        return updateRecordField(decl as unknown as Record<string, unknown>, fieldPath, value) as unknown as VisualDecl
      }
      if (decl.kind === "object" && decl.lifecycle !== undefined) {
        if (decl.lifecycle.nodeId === nodeId) {
          found = true
          const nextLc = updateRecordField(decl.lifecycle as unknown as Record<string, unknown>, fieldPath, value) as unknown as VisualLifecycle
          return { ...decl, lifecycle: nextLc }
        }
        if (decl.lifecycle.transitions.some((t) => t.nodeId === nodeId)) {
          found = true
          return {
            ...decl,
            lifecycle: {
              ...decl.lifecycle,
              transitions: decl.lifecycle.transitions.map((t) =>
                t.nodeId === nodeId
                  ? (updateRecordField(t as unknown as Record<string, unknown>, fieldPath, value) as unknown as VisualTransition)
                  : t,
              ),
            },
          }
        }
      }
      if (decl.kind === "action" && decl.acceptReceipt !== undefined && decl.acceptReceipt.nodeId === nodeId) {
        found = true
        return {
          ...decl,
          acceptReceipt: updateRecordField(
            decl.acceptReceipt as unknown as Record<string, unknown>,
            fieldPath,
            value,
          ) as unknown as VisualReceipt,
        }
      }
      const rec = decl as unknown as Record<string, unknown>
      for (const col of childCollections) {
        const arr = rec[col]
        if (!Array.isArray(arr)) continue
        const typed = arr as readonly (Record<string, unknown> & { readonly nodeId: VisualNodeId })[]
        if (typed.some((item) => item.nodeId === nodeId)) {
          found = true
          return {
            ...decl,
            [col]: typed.map((item) => (item.nodeId === nodeId ? updateRecordField(item, fieldPath, value) : item)),
          } as VisualDecl
        }
      }
      return decl
    })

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

    const childCollections: readonly VisualCollectionName[] = [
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
      for (const col of childCollections) {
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
      targetDoc: structuredClone(this.draft),
      targetSelection: this.selectionMap,
      targetFile: this.draft.file,
      targetDiagnostics: this.diagnostics,
      targetAdmitted: this.admittedSnapshot,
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
    const checked = await checkNorn(nornSource, merged)
    const mapped = checked.diagnostics.map((d) => mapDiagnosticToVisual(d, captured.targetSelection))
    const compiled = checked.admitted ? await compileNorn(nornSource, merged) : null

    return this.runSerialized(async () => {
      if (this.revision !== captured.targetRevision) {
        return {
          admitted: false,
          stale: true,
          verifiedRevision: captured.targetRevision,
          revision: this.revision,
          diagnostics: this.diagnostics,
          admittedSnapshot: this.admittedSnapshot,
        }
      }

      this.diagnostics = mapped
      if (!checked.admitted || compiled === null) {
        return {
          admitted: false,
          stale: false,
          verifiedRevision: captured.targetRevision,
          revision: this.revision,
          diagnostics: this.diagnostics,
          admittedSnapshot: this.admittedSnapshot,
        }
      }

      const snapshot: AdmittedSnapshot = {
        revision: captured.targetRevision,
        semanticHash: compiled.semanticHash,
        definitionHashes: Object.fromEntries(compiled.definitionHashes),
        artifacts: compiled.artifacts,
        receiptSha256: checked.receiptSha256 ?? null,
        nornSource,
        tsSource: captured.targetTs,
        document: captured.targetDoc,
      }
      this.admittedSnapshot = snapshot
      return {
        admitted: true,
        stale: false,
        verifiedRevision: captured.targetRevision,
        revision: this.revision,
        diagnostics: this.diagnostics,
        admittedSnapshot: this.admittedSnapshot,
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
    const result = await testNorn(captured.source, scenario, { ...this.runOptions, ...options, file: captured.file })
    return {
      ...result,
      revision: captured.revision,
      target,
    }
  }
}

export type VisualConsumption = ConsumptionKind
