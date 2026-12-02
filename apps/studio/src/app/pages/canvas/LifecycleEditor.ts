import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { LayoutGrid, Plus, Redo2, Save, Trash2, Undo2 } from "lucide"

import { words } from "../../../lib/format.ts"
import type { Artifact } from "../../../lib/wire.ts"
import { introduced, place, type CheckResult, type Finding, type Placed } from "#domain/flows/Check"
import * as G from "#domain/flows/Graph"
import { compile, decompile, newStep, STATE_H, STATE_W, stepKey, tidy } from "#domain/flows/LifecycleGraph"
import { ArtifactEnvelope } from "#domain/Workspace"
import { CheckDefinitions } from "#queries/Flows"
import { Button, Icon, StatusChip } from "#ui"

export const SAVE_BLOCKED = "Saving to the server needs its admission and governed-install route, which is not live yet."

const FLAGS = ["initial", "terminal", "immutable"] as const
const MARGIN = 32

export const LifecycleRefSchema = Schema.Struct({ artifactId: Schema.String, objectType: Schema.String, index: Schema.Number, property: Schema.String })

export const LifecycleEditorProps = Schema.Struct({
  artifacts: Schema.Array(ArtifactEnvelope),
  lifecycle: LifecycleRefSchema,
  typeName: Schema.NullOr(Schema.String),
  fieldName: Schema.NullOr(Schema.String),
})
export type LifecycleEditorProps = typeof LifecycleEditorProps.Type

const Drag = Schema.Struct({ id: Schema.String, startX: Schema.Number, startY: Schema.Number, originX: Schema.Number, originY: Schema.Number, moved: Schema.Boolean })

export const LifecycleEditorModel = Schema.Struct({
  history: G.History,
  selection: G.Selection,
  drag: Schema.NullOr(Drag),
  draft: Schema.NullOr(Schema.Struct({ field: Schema.String, value: Schema.String })),
  notice: Schema.NullOr(Schema.String),
})
export type LifecycleEditorModel = typeof LifecycleEditorModel.Type

export const LifecycleEditorMessage = UiSchema.TaggedEnum({
  PressedState: { id: Schema.String, x: Schema.Number, y: Schema.Number, shift: Schema.Boolean },
  MovedPointer: { x: Schema.Number, y: Schema.Number },
  ReleasedPointer: {},
  ChoseState: { id: Schema.String, shift: Schema.Boolean },
  ChoseStep: { id: Schema.String, shift: Schema.Boolean },
  ClickedBackground: {},
  ClickedAddState: {},
  ClickedUndo: {},
  ClickedRedo: {},
  ClickedTidy: {},
  ClickedDelete: {},
  ToggledFlag: { flag: Schema.String, on: Schema.Boolean },
  EditedField: { field: Schema.String, value: Schema.String },
  CommittedField: { field: Schema.String, value: Schema.String },
  PickedStepTarget: { target: Schema.String },
  PickedRetarget: { edge: Schema.String, target: Schema.String },
  ClickedRemoveSource: { edge: Schema.String },
  PressedKey: { key: Schema.String, ctrl: Schema.Boolean, shift: Schema.Boolean },
})
export type LifecycleEditorMessage = typeof LifecycleEditorMessage.Type

const envelopeOf = (props: LifecycleEditorProps): Artifact | undefined => props.artifacts.find(({ artifactId }) => artifactId === props.lifecycle.artifactId)

export const checkedSet = (props: LifecycleEditorProps, graph: G.Graph): string | undefined => {
  const envelope = envelopeOf(props)
  if (envelope === undefined) return undefined
  const compiled = compile(envelope, props.lifecycle, graph)
  return JSON.stringify(props.artifacts.map((other) => (other.artifactId === envelope.artifactId ? compiled.envelope : other)))
}

export const initialModel = (props: LifecycleEditorProps): LifecycleEditorModel => {
  const envelope = envelopeOf(props)
  return { history: G.history(envelope === undefined ? { nodes: [], edges: [] } : tidy(decompile(envelope, props.lifecycle))), selection: G.NOTHING, drag: null, draft: null, notice: null }
}

const toggle = (list: readonly string[], id: string): readonly string[] => (list.includes(id) ? list.filter((one) => one !== id) : [...list, id])

const siblingsOf = (graph: G.Graph, id: string): readonly string[] => {
  const edge = graph.edges.find((one) => one.id === id)
  return edge === undefined ? [] : graph.edges.filter((other) => stepKey(other) === stepKey(edge)).map((other) => other.id)
}

const edit = (model: LifecycleEditorModel, next: G.Graph, selection?: G.Selection): LifecycleEditorModel => ({
  ...model,
  history: G.commit(model.history, next),
  selection: selection ?? model.selection,
  draft: null,
  notice: null,
})

export const removeSelected = (model: LifecycleEditorModel): LifecycleEditorModel =>
  model.selection.nodes.length + model.selection.edges.length === 0 ? model : edit(model, G.remove(model.history.present, model.selection.nodes, model.selection.edges), G.NOTHING)

export const commitField = (model: LifecycleEditorModel, field: string, value: string): LifecycleEditorModel => {
  const graph = model.history.present
  const node = graph.nodes.find(({ id }) => id === model.selection.nodes[0])
  const edgeId = model.selection.edges[0]
  if (field === "name" && node !== undefined) {
    const to = value.trim()
    if (to === "" || to === node.id) return { ...model, draft: null }
    if (graph.nodes.some(({ id }) => id === to)) return { ...model, draft: null, notice: `There is already a state named ${to}` }
    return edit(model, G.renameNode(graph, node.id, to), { nodes: [to], edges: [] })
  }
  if (edgeId === undefined) return { ...model, draft: null }
  const siblings = siblingsOf(graph, edgeId)
  if (field === "transition") {
    const id = value.trim()
    return id === "" ? { ...model, draft: null } : edit(model, G.configureEdges(graph, siblings, { transition: id }))
  }
  if (field === "guards" || field === "description") return edit(model, G.configureEdges(graph, siblings, { [field]: value }))
  return { ...model, draft: null }
}

export const addStepTo = (model: LifecycleEditorModel, target: string): LifecycleEditorModel => {
  const source = model.selection.nodes[0]
  if (source === undefined || target === "") return model
  const graph = model.history.present
  const step = newStep(graph, source, target)
  return edit(model, { ...graph, edges: [...graph.edges, step] }, { nodes: [], edges: [step.id] })
}

export const addState = (model: LifecycleEditorModel): LifecycleEditorModel => {
  const graph = model.history.present
  const id = G.freshId(graph, "new_state")
  return edit(model, G.addNode(graph, { id, kind: "state", position: { x: 40, y: 40 + graph.nodes.length * 20 }, config: {} }), { nodes: [id], edges: [] })
}

export const editorUpdate = (model: LifecycleEditorModel, message: LifecycleEditorMessage): LifecycleEditorModel =>
  LifecycleEditorMessage.match(message, {
    PressedState: ({ id, x, y, shift }) => {
      const node = model.history.present.nodes.find((one) => one.id === id)
      if (node === undefined) return model
      const selection = shift ? { nodes: toggle(model.selection.nodes, id), edges: model.selection.edges } : model.selection.nodes.includes(id) ? model.selection : { nodes: [id], edges: [] }
      return { ...model, selection, draft: null, drag: { id, startX: x, startY: y, originX: node.position.x, originY: node.position.y, moved: false } }
    },
    MovedPointer: ({ x, y }) => {
      const drag = model.drag
      if (drag === null) return model
      const dx = x - drag.startX
      const dy = y - drag.startY
      if (!drag.moved && Math.abs(dx) + Math.abs(dy) < 3) return model
      const base = drag.moved ? model.history : G.checkpoint(model.history)
      return { ...model, history: G.replace(base, G.moveNode(base.present, drag.id, { x: Math.max(0, drag.originX + dx), y: Math.max(0, drag.originY + dy) })), drag: { ...drag, moved: true } }
    },
    ReleasedPointer: () => ({ ...model, drag: null }),
    ChoseState: ({ id, shift }) => ({ ...model, draft: null, selection: shift ? { nodes: toggle(model.selection.nodes, id), edges: model.selection.edges } : { nodes: [id], edges: [] } }),
    ChoseStep: ({ id, shift }) => {
      const siblings = siblingsOf(model.history.present, id)
      return { ...model, draft: null, selection: shift ? { nodes: model.selection.nodes, edges: [...new Set([...model.selection.edges, ...siblings])] } : { nodes: [], edges: siblings } }
    },
    ClickedBackground: () => (model.drag === null ? { ...model, selection: G.NOTHING, draft: null } : model),
    ClickedAddState: () => addState(model),
    ClickedUndo: () => ({ ...model, history: G.undo(model.history), draft: null, notice: null }),
    ClickedRedo: () => ({ ...model, history: G.redo(model.history), draft: null, notice: null }),
    ClickedTidy: () => edit(model, tidy(model.history.present)),
    ClickedDelete: () => removeSelected(model),
    ToggledFlag: ({ flag, on }) => {
      const node = model.selection.nodes[0]
      return node === undefined ? model : edit(model, G.configureNode(model.history.present, node, { [flag]: on ? "yes" : "" }))
    },
    EditedField: ({ field, value }) => ({ ...model, draft: { field, value } }),
    CommittedField: ({ field, value }) => commitField(model, field, value),
    PickedStepTarget: ({ target }) => addStepTo(model, target),
    PickedRetarget: ({ edge, target }) => (target === "" ? model : edit(model, G.retarget(model.history.present, edge, target), { nodes: [], edges: [edge] })),
    ClickedRemoveSource: ({ edge }) => edit(model, G.remove(model.history.present, [], [edge]), { nodes: [], edges: model.selection.edges.filter((one) => one !== edge) }),
    PressedKey: ({ key, ctrl, shift }) => {
      if (ctrl && key.toLowerCase() === "z") return { ...model, history: shift ? G.redo(model.history) : G.undo(model.history), draft: null }
      if (ctrl && key.toLowerCase() === "y") return { ...model, history: G.redo(model.history), draft: null }
      if (key === "Delete" || key === "Backspace") return removeSelected(model)
      if (key === "Escape") return { ...model, selection: G.NOTHING, draft: null }
      return model
    },
  })

export interface Issue {
  readonly code: string
  readonly message: string
  readonly severity: string
  readonly node?: string
  readonly edge?: string
}

export type CheckerState =
  | { readonly kind: "loading" }
  | { readonly kind: "absent"; readonly reason: string }
  | { readonly kind: "checked"; readonly issues: readonly Issue[]; readonly standing: readonly Finding[] }

export const checkerState = (
  props: LifecycleEditorProps,
  graph: G.Graph,
  baseline: AsyncResult.AsyncResult<CheckResult, { readonly reason: string }>,
  current: AsyncResult.AsyncResult<CheckResult, { readonly reason: string }>,
): CheckerState => {
  if (AsyncResult.isFailure(baseline) || AsyncResult.isFailure(current)) return { kind: "absent", reason: "Checker not loaded: no diagnostics" }
  if (!AsyncResult.isSuccess(baseline) || !AsyncResult.isSuccess(current)) return { kind: "loading" }
  const envelope = envelopeOf(props)
  if (envelope === undefined) return { kind: "loading" }
  const { origins } = compile(envelope, props.lifecycle, graph)
  const placed: Placed[] = place(current.value.diagnostics.diagnostics, envelope.artifactId, origins, new Set(graph.nodes.map(({ id }) => id)))
  const base = baseline.value.diagnostics.diagnostics
  const issues = introduced(placed, base).added.map(({ finding: { code, message, severity }, node, edge }) => ({
    code,
    message,
    severity,
    ...(node === undefined ? {} : { node }),
    ...(edge === undefined ? {} : { edge }),
  }))
  return { kind: "checked", issues, standing: base.filter((finding) => (finding.artifactId ?? null) === envelope.artifactId) }
}

const IssueCard = <M>(h: Html.H<M>, issue: { readonly code: string; readonly message: string; readonly severity: string }, key: string) =>
  h.div.key(key).attr("role", "note").class("space-y-1 rounded-(--radius-row) border border-line px-3 py-2 text-meta").children(
    h.div.class(issue.severity === "error" ? "text-destructive-text" : "text-warning").children(issue.message),
    h.code.class("font-mono text-muted-foreground").children(issue.code),
  )

const FieldInput = (h: Html.H<LifecycleEditorMessage>, model: LifecycleEditorModel, options: { readonly field: string; readonly label: string; readonly value: string; readonly multiline?: boolean }) => {
  const value = model.draft?.field === options.field ? model.draft.value : options.value
  const edited = ({ value: typed }: { readonly value: string }) => LifecycleEditorMessage.EditedField({ field: options.field, value: typed })
  const committed = ({ value: typed }: { readonly value: string }) => LifecycleEditorMessage.CommittedField({ field: options.field, value: typed })
  return h.label.key(options.field).class("block space-y-1.5").children(
    h.span.class("text-meta text-muted-foreground").children(options.label),
    options.multiline === true
      ? h.textarea.attr("aria-label", options.label).class("min-h-20 w-full rounded-(--radius-search) border border-input bg-background px-3 py-2 font-mono text-body").value(value).on("input", edited).on("change", committed)
      : h.input.attr("type", "text").attr("aria-label", options.label).class("h-9 w-full rounded-(--radius-search) border border-input bg-background px-3 text-body").value(value).on("input", edited).on("change", committed),
  )
}

const NativeSelect = (h: Html.H<LifecycleEditorMessage>, label: string, choices: readonly string[], placeholder: string, pick: (value: string) => LifecycleEditorMessage) =>
  h.select
    .attr("aria-label", label)
    .class("h-8 rounded-full bg-input/50 px-2 text-meta max-sm:min-h-[44px]")
    .value("")
    .on("change", ({ value }) => (value === "" ? undefined : pick(value)))
    .children(h.option.attr("value", "").children(placeholder), choices.map((state) => h.option.key(state).attr("value", state).children(words(state))))

const Inspector = (h: Html.H<LifecycleEditorMessage>, model: LifecycleEditorModel, checker: CheckerState) => {
  const graph = model.history.present
  const { selection } = model
  const count = selection.nodes.length + selection.edges.length
  const issues = checker.kind === "checked" ? checker.issues : []
  if (count === 0) {
    const standing = checker.kind === "checked" ? checker.standing : []
    return h.div.class("space-y-3 text-body").children(
      h.p.class("text-muted-foreground").children("Select a state or a step. Pick a target under a selected state to add a step, or drag a state to move it. Shift-click selects several."),
      h.p.class("text-meta text-muted-foreground").children("Undo: Ctrl+Z · Redo: Ctrl+Shift+Z · Delete: Delete · Clear: Escape"),
      standing.length === 0
        ? null
        : h.details.class("text-meta text-muted-foreground").children(
            h.summary.class("cursor-pointer select-none").children(`${standing.length} findings the loaded definitions already had`),
            h.div.class("space-y-3 pt-2").children(standing.map((finding, index) => IssueCard(h, finding, String(index)))),
          ),
    )
  }
  const chosen = selection.edges.map((id) => graph.edges.find((one) => one.id === id))
  const oneStep = selection.nodes.length === 0 && chosen.length > 0 && new Set(chosen.map((one) => (one === undefined ? "" : stepKey(one)))).size === 1
  if (count > 1 && !oneStep) {
    return h.div.class("space-y-3 text-body").children(
      h.p.children(`${selection.nodes.length} states and ${selection.edges.length} steps selected.`),
      Button(h, { onPress: LifecycleEditorMessage.ClickedDelete(), variant: "outline", size: "sm" }).children(Icon(h, Trash2, { class: "size-3.5" }), "Delete selected"),
    )
  }
  const node = graph.nodes.find(({ id }) => id === selection.nodes[0])
  const edge = graph.edges.find(({ id }) => id === selection.edges[0])
  const siblings = edge === undefined ? [] : siblingsOf(graph, edge.id)
  const own = issues.filter((issue) => (node !== undefined && issue.node === node.id) || (edge !== undefined && issue.edge !== undefined && siblings.includes(issue.edge)))
  return h.div.class("space-y-3 text-body").children(
    h.div.class("space-y-0.5").children(
      h.div.class("text-meta text-muted-foreground").children(node === undefined ? "Step" : "State"),
      h.div.class("font-mono text-body").children(node !== undefined ? node.id : edge === undefined ? "" : `${words(edge.source)} → ${words(edge.target)}`),
    ),
    own.length === 0 ? null : h.div.class("space-y-2").children(own.map((issue, index) => IssueCard(h, issue, String(index)))),
    node === undefined
      ? null
      : h.div.class("space-y-3").children(
          FieldInput(h, model, { field: "name", label: "Name", value: node.id }),
          FLAGS.map((flag) =>
            h.label.key(flag).class("flex items-center gap-2 text-body").children(
              h.input.attr("type", "checkbox").attr("aria-label", words(flag)).checked(node.config[flag] === "yes").on("change", ({ checked }) => LifecycleEditorMessage.ToggledFlag({ flag, on: checked })),
              words(flag),
            ),
          ),
          h.label.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
            "Add a step to",
            NativeSelect(h, `Add a step from ${words(node.id)}`, graph.nodes.map(({ id }) => id), "Choose a state…", (target) => LifecycleEditorMessage.PickedStepTarget({ target })),
          ),
        ),
    edge === undefined || siblings.length <= 1
      ? null
      : h.section.attr("data-testid", "step-sources").class("space-y-2").children(
          h.h3.class("text-meta text-muted-foreground").children(`From ${siblings.length} states`),
          h.ul.class("-mx-1.5 flex flex-col").children(
            siblings.flatMap((id) => {
              const one = graph.edges.find((other) => other.id === id)
              if (one === undefined) return []
              return [
                h.li.key(id).class("flex min-h-10 items-center justify-between gap-2 rounded-(--radius-row) px-1.5 py-1 text-body").children(
                  h.span.children(`${words(one.source)} → ${words(one.target)}`),
                  h.span.class("flex items-center gap-1").children(
                    NativeSelect(
                      h,
                      `Change target of the step from ${words(one.source)}`,
                      graph.nodes.filter(({ id: state }) => state !== one.target && state !== one.source).map(({ id: state }) => state),
                      "Change target…",
                      (target) => LifecycleEditorMessage.PickedRetarget({ edge: id, target }),
                    ),
                    Button(h, { onPress: LifecycleEditorMessage.ClickedRemoveSource({ edge: id }), variant: "ghost", size: "xs" })
                      .attr("aria-label", `Remove the step from ${words(one.source)}`)
                      .children(Icon(h, Trash2, { class: "size-3.5" })),
                  ),
                ),
              ]
            }),
          ),
        ),
    edge === undefined
      ? null
      : h.div.class("space-y-3").children(
          FieldInput(h, model, { field: "transition", label: "Step id", value: edge.config["transition"] ?? "" }),
          FieldInput(h, model, { field: "guards", label: "Allowed only when (one rule per line)", value: edge.config["guards"] ?? "", multiline: true }),
          FieldInput(h, model, { field: "description", label: "Description", value: edge.config["description"] ?? "" }),
        ),
    h.div.class("border-t border-line pt-3").children(Button(h, { onPress: LifecycleEditorMessage.ClickedDelete(), variant: "destructive", size: "sm" }).children(Icon(h, Trash2, { class: "size-3.5" }), "Delete")),
  )
}

const edgePath = (from: G.CanvasNode, to: G.CanvasNode, lane: number): { readonly d: string; readonly x: number; readonly y: number } => {
  const sx = from.position.x + STATE_W + MARGIN
  const sy = from.position.y + STATE_H / 2 + MARGIN
  const tx = to.position.x + MARGIN
  const ty = to.position.y + STATE_H / 2 + MARGIN
  if (tx > sx + 8) {
    const bend = Math.max(24, (tx - sx) / 2)
    return { d: `M ${sx} ${sy} C ${sx + bend} ${sy}, ${tx - bend} ${ty}, ${tx} ${ty}`, x: (sx + tx) / 2, y: (sy + ty) / 2 }
  }
  const drop = Math.max(sy, ty) + STATE_H / 2 + 20 + lane * 14
  return { d: `M ${sx} ${sy} C ${sx + 40} ${sy}, ${sx + 40} ${drop}, ${(sx + tx) / 2} ${drop} S ${tx - 40} ${ty}, ${tx} ${ty}`, x: (sx + tx) / 2, y: drop }
}

const Drawing = (h: Html.H<LifecycleEditorMessage>, model: LifecycleEditorModel, checker: CheckerState) => {
  const graph = model.history.present
  const issues = checker.kind === "checked" ? checker.issues : []
  const width = Math.max(480, ...graph.nodes.map(({ position }) => position.x + STATE_W + MARGIN * 2))
  const height = Math.max(240, ...graph.nodes.map(({ position }) => position.y + STATE_H + MARGIN * 2 + 80))
  const byId = new Map(graph.nodes.map((node) => [node.id, node]))
  const drawn = graph.edges.flatMap((edge, index) => {
    const from = byId.get(edge.source)
    const to = byId.get(edge.target)
    return from === undefined || to === undefined ? [] : [{ edge, ...edgePath(from, to, index % 4) }]
  })
  const failing = (id: string) => issues.some((issue) => issue.edge === id)
  return h.div
    .attr("role", "application")
    .attr("aria-label", "Lifecycle canvas")
    .attr("tabindex", "0")
    .on("keydown", ({ key, ctrl, meta, shift, editable }) => (editable ? undefined : LifecycleEditorMessage.PressedKey({ key, ctrl: ctrl || meta, shift })))
    .class("relative overflow-auto rounded-(--radius-well) bg-canvas-surface outline-none focus-visible:outline-2 focus-visible:outline-ring")
    .style({ maxHeight: "70svh" })
    .children(
      h.div
        .class("relative")
        .style({ width: `${width}px`, height: `${height}px`, touchAction: "none" })
        .on("click", LifecycleEditorMessage.ClickedBackground())
        .children(
          h.svg.attr("aria-hidden", "true").attr("width", String(width)).attr("height", String(height)).class("pointer-events-none absolute inset-0").children(
            h.defs.children(
              h.marker.attr("id", "canvas-arrow").attr("viewBox", "0 0 10 10").attr("refX", "9").attr("refY", "5").attr("markerWidth", "7").attr("markerHeight", "7").attr("orient", "auto-start-reverse").children(h.path.attr("d", "M 0 0 L 10 5 L 0 10 z").attr("fill", "var(--edge)")),
            ),
            drawn.map(({ edge, d }) =>
              h.path
                .key(edge.id)
                .attr("d", d)
                .attr("fill", "none")
                .attr("stroke", failing(edge.id) ? "var(--destructive)" : model.selection.edges.includes(edge.id) ? "var(--edge-active)" : "var(--edge)")
                .attr("stroke-width", model.selection.edges.includes(edge.id) ? "2" : "1.5")
                .attr("marker-end", "url(#canvas-arrow)"),
            ),
          ),
          drawn.map(({ edge, x, y }) =>
            h.button
              .key(`label:${edge.id}`)
              .attr("type", "button")
              .attr("data-edge-label", edge.id)
              .attr("title", edge.config["transition"] || edge.id)
              .attr("aria-pressed", model.selection.edges.includes(edge.id) ? "true" : "false")
              .on("click", ({ shift }) => LifecycleEditorMessage.ChoseStep({ id: edge.id, shift }))
              .class(
                "absolute max-w-40 -translate-x-1/2 -translate-y-1/2 truncate rounded-full border border-node-border bg-card px-2 py-0.5 text-meta outline-none focus-visible:outline-2 focus-visible:outline-ring",
                failing(edge.id) ? "text-destructive-text" : "text-muted-foreground",
                model.selection.edges.includes(edge.id) ? "ring-2 ring-ring" : "",
              )
              .style({ left: `${x}px`, top: `${y}px` })
              .children(words(edge.config["transition"] || edge.id)),
          ),
          graph.nodes.map((node) => {
            const flags = FLAGS.filter((flag) => node.config[flag] === "yes")
            const problems = issues.filter((issue) => issue.node === node.id)
            const selected = model.selection.nodes.includes(node.id)
            return h.button
              .key(node.id)
              .attr("type", "button")
              .attr("data-testid", `node-${node.id}`)
              .attr("aria-pressed", selected ? "true" : "false")
              .attr("title", problems.map(({ message }) => message).join("\n"))
              .on("pointerdown", ({ x, y, shift, button }) => (button === 0 ? LifecycleEditorMessage.PressedState({ id: node.id, x, y, shift }) : undefined), { capturePointer: true })
              .on("pointermove", ({ x, y }) => (model.drag === null ? undefined : LifecycleEditorMessage.MovedPointer({ x, y })))
              .on("pointerup", LifecycleEditorMessage.ReleasedPointer())
              .on("pointercancel", LifecycleEditorMessage.ReleasedPointer())
              .on("click", ({ pointerType, shift }) => (pointerType === "" ? LifecycleEditorMessage.ChoseState({ id: node.id, shift }) : undefined))
              .class(
                "absolute flex cursor-grab flex-col justify-center gap-0.5 rounded-node border bg-card px-3 text-start shadow-[var(--node-highlight),var(--elevation-node)] outline-none focus-visible:outline-2 focus-visible:outline-ring",
                problems.length > 0 ? "border-destructive" : "border-node-border",
                selected ? "ring-2 ring-ring" : "",
              )
              .style({ left: `${node.position.x + MARGIN}px`, top: `${node.position.y + MARGIN}px`, width: `${STATE_W}px`, height: `${STATE_H}px` })
              .children(
                h.span.class("text-meta text-muted-foreground").children(flags.length === 0 ? "State" : flags.join(" · ")),
                h.span.class("flex items-center gap-1.5 truncate text-body text-foreground").children(
                  words(node.id),
                  problems.length === 0 ? null : h.span.class("rounded-full bg-destructive/10 px-1.5 text-meta text-destructive-text").children(String(problems.length)),
                ),
              )
          }),
          graph.nodes.length === 0 ? h.p.class("absolute inset-0 grid place-items-center text-body text-muted-foreground").children("This lifecycle has no states. Add one to start.") : null,
        ),
    )
}

export const LifecycleEditor = Html.component({
  name: "LifecycleEditor",
  props: LifecycleEditorProps,
  model: LifecycleEditorModel,
  message: LifecycleEditorMessage,
  queries: {
    baseline: { query: CheckDefinitions, args: ({ props }) => ({ artifacts: JSON.stringify(props.artifacts) }) },
    current: {
      query: CheckDefinitions,
      debounce: "150 millis",
      args: ({ props, model }) => {
        const artifacts = checkedSet(props, model.history.present)
        return artifacts === undefined ? undefined : { artifacts }
      },
    },
  },
}).make({
  init: ($) => initialModel($.props),
  update: ($, message) => editorUpdate($.model, message),
  view: (h, model) => {
    const checker = checkerState(h.props, model.history.present, h.queries.baseline, h.queries.current)
    const { history } = model
    return h.section.class("min-w-0 overflow-hidden rounded-(--radius-panel) border border-(--panel-border) bg-card shadow-(--panel-shadow)").children(
      h.header.class("flex flex-wrap items-center gap-2 px-3.5 py-2").children(
        h.h2.class("min-w-0 flex-1 text-body text-foreground").children(
          h.props.typeName ?? h.code.class("font-mono").children(h.props.lifecycle.objectType),
          ": ",
          h.props.fieldName ?? h.code.class("font-mono").children(h.props.lifecycle.property),
        ),
        checker.kind === "loading"
          ? h.span.attr("role", "status").class("text-meta text-muted-foreground").children("Loading the checker…")
          : checker.kind === "absent"
            ? StatusChip(h, "danger").attr("role", "alert").children(checker.reason)
            : checker.issues.length === 0
              ? StatusChip(h, "success").children("Checker: no new findings")
              : StatusChip(h, "danger").children(`Checker: ${checker.issues.length} new ${checker.issues.length === 1 ? "finding" : "findings"}`),
      ),
      h.div.class("flex flex-wrap items-center gap-1.5 border-t border-(--well-border) bg-(--well) px-3 py-2").children(
        Button(h, { onPress: LifecycleEditorMessage.ClickedAddState(), variant: "ghost", size: "sm" }).children(Icon(h, Plus, { class: "size-3.5" }), "State"),
        Button(h, { onPress: LifecycleEditorMessage.ClickedUndo(), variant: "ghost", size: "sm", disabled: history.past.length === 0 }).attr("aria-label", "Undo").children(Icon(h, Undo2, { class: "size-3.5" })),
        Button(h, { onPress: LifecycleEditorMessage.ClickedRedo(), variant: "ghost", size: "sm", disabled: history.future.length === 0 }).attr("aria-label", "Redo").children(Icon(h, Redo2, { class: "size-3.5" })),
        Button(h, { onPress: LifecycleEditorMessage.ClickedTidy(), variant: "ghost", size: "sm" }).children(Icon(h, LayoutGrid, { class: "size-3.5" }), "Tidy"),
        h.span.class("flex-1"),
        Button(h, { onPress: LifecycleEditorMessage.ClickedTidy(), variant: "outline", size: "sm", disabled: true }).attr("title", SAVE_BLOCKED).children(Icon(h, Save, { class: "size-3.5" }), "Save"),
        h.span.class("basis-full text-meta text-muted-foreground").children(SAVE_BLOCKED),
      ),
      model.notice === null ? null : h.p.attr("role", "alert").class("px-3.5 py-2 text-meta text-destructive-text").children(model.notice),
      h.div.class("grid gap-0 border-t border-(--well-border) lg:grid-cols-[minmax(0,1fr)_20rem]").children(
        Drawing(h, model, checker),
        h.aside.attr("aria-label", "Inspector").class("border-s border-(--well-border) p-4").children(Inspector(h, model, checker)),
      ),
    )
  },
})
