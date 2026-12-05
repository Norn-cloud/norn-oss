import { Component, Head } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Columns2, GitCompareArrows, Inbox, Link2, RefreshCw, ShieldCheck } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { NOT_SERVED, resolutionsOf, triageSummary, type AliasCandidate, type TriageBatch, type TriageStep } from "#domain/ImportTriage"
import type { Workspace } from "#domain/Workspace"
import { GetImportTriage, GetOfferedActions, GetTriageMedia, RetryImportTriage } from "#queries/ImportTriage"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, Button, EmptyState, Icon, PageHeader, Panel, ReadView, StatusChip, type IconData, type Tone } from "#ui"
import { AliasMatcher } from "../../features/imports/AliasMatcher.ts"
import { activeArtifactOf, filterRows, SplitPaneReview } from "../../features/imports/SplitPaneReview.ts"
import { SupersessionDiff } from "../../features/imports/SupersessionDiff.ts"
import { aliasDraftOf, ImportsMessage, ImportsModel, initialModel, ZOOM, type AliasDraft, type ImportsModel as Model } from "../../features/imports/TriageState.ts"
import { FactStatusChip } from "../../features/imports/TriageViews.ts"

const liveScope = (workspace: AsyncResult.AsyncResult<Workspace, unknown>): Scope | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? workspace.value.scope : undefined

const servedBatch = (triage: AsyncResult.AsyncResult<{ readonly _tag: "Served"; readonly batch: TriageBatch } | { readonly _tag: "NotServed" }, unknown>): TriageBatch | undefined =>
  AsyncResult.isSuccess(triage) && triage.value._tag === "Served" ? triage.value.batch : undefined

const clampZoom = (zoom: number): number => Math.max(ZOOM.min, Math.min(ZOOM.max, zoom))

const zoomTo = (model: Model, zoom: number) => {
  const next = clampZoom(zoom)
  return next <= 100 ? { zoom: next, panX: 0, panY: 0 } : { zoom: next, panX: model.panX, panY: model.panY }
}

const KEY_PAN: Readonly<Record<string, readonly [number, number]>> = {
  ArrowUp: [0, ZOOM.pan],
  ArrowDown: [0, -ZOOM.pan],
  ArrowLeft: [ZOOM.pan, 0],
  ArrowRight: [-ZOOM.pan, 0],
}

interface StepSpec {
  readonly step: TriageStep
  readonly number: string
  readonly label: string
  readonly icon: IconData
  readonly count: number
  readonly tone: Tone
}

const stepsOf = (batch: TriageBatch): readonly StepSpec[] => {
  const summary = triageSummary(batch)
  return [
    { step: "aliases", number: "1", label: "Match aliases", icon: Link2, count: summary.unresolvedAliases, tone: summary.unresolvedAliases > 0 ? "warning" : "success" },
    {
      step: "review",
      number: "2",
      label: "Artifact triage",
      icon: Columns2,
      count: summary.unverifiedRows + summary.quarantinedRows + summary.withheldRows,
      tone: summary.quarantinedRows > 0 ? "danger" : summary.unverifiedRows > 0 ? "warning" : "success",
    },
    { step: "supersession", number: "3", label: "Supersession diffs", icon: GitCompareArrows, count: summary.openConflicts, tone: summary.openConflicts > 0 ? "danger" : "success" },
  ]
}

export const ImportsPageNoDeps = Html.component({
  name: "ImportsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: ImportsModel,
  message: ImportsMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    triage: { query: GetImportTriage, args: ({ queries }) => liveScope(queries.workspace) },
    offered: { query: GetOfferedActions, args: ({ queries }) => liveScope(queries.workspace) },
    media: {
      query: GetTriageMedia,
      args: ({ model, queries }) => {
        const scope = liveScope(queries.workspace)
        const batch = servedBatch(queries.triage)
        const artifact = batch === undefined ? undefined : activeArtifactOf(model, batch)
        return scope === undefined || artifact === undefined || model.step !== "review" ? undefined : { scope, uri: artifact.documentUri }
      },
    },
  },
  restore: (model) => ({ ...model, drag: null, artifactSelectOpen: false, aliases: Object.fromEntries(Object.entries(model.aliases).map(([id, draft]) => [id, { ...draft, pickerOpen: false }])) }),
}).make({
  init: () => initialModel,
  update: ($, message) => {
    const batch = servedBatch($.queries.triage)
    const aliasOf = (aliasId: string): AliasCandidate | undefined => batch?.aliases.find((alias) => alias.id === aliasId)
    const patchAlias = (aliasId: string, patch: Partial<AliasDraft>) => {
      const alias = aliasOf(aliasId)
      if (alias === undefined) return $.model
      return $.evolve({ aliases: (drafts) => ({ ...drafts, [aliasId]: { ...aliasDraftOf($.model, alias), ...patch } }) })
    }
    const patchConflict = (conflictId: string, patch: Partial<{ readonly choice: "accept_newer" | "keep_earlier" | "keep_disputed"; readonly note: string; readonly allCells: boolean }>) => {
      const conflict = batch?.supersessions.find((found) => found.id === conflictId)
      if (conflict === undefined) return $.model
      return $.evolve({ conflicts: (drafts) => ({ ...drafts, [conflictId]: { ...(drafts[conflictId] ?? { choice: conflict.defaultChoice, note: "", allCells: false }), ...patch } }) })
    }
    return ImportsMessage.match(message, {
      SelectedStep: ({ step }) => $.evolve({ step }),
      ClickedRefresh: () => $.run(RetryImportTriage.make()),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      UpdatedAliasFilter: ({ text }) => $.evolve({ aliasFilter: text }),
      PickedAliasStatus: ({ status }) => $.evolve({ aliasStatus: status }),
      PickedAliasMode: ({ aliasId, mode }) => patchAlias(aliasId, { mode }),
      RequestedOpenTargetPicker: ({ aliasId }) => patchAlias(aliasId, { pickerOpen: true }),
      RequestedCloseTargetPicker: ({ aliasId }) => patchAlias(aliasId, { pickerOpen: false, pickerText: "" }),
      UpdatedTargetPickerText: ({ aliasId, text }) => patchAlias(aliasId, { pickerText: text }),
      PickedTarget: ({ aliasId, target }) => patchAlias(aliasId, { target: target ?? "", pickerOpen: false, pickerText: "" }),
      ClickedSelectSuggestion: ({ aliasId, target }) => patchAlias(aliasId, { target }),
      UpdatedCreateLabel: ({ aliasId, text }) => patchAlias(aliasId, { label: text }),
      UpdatedCreateKey: ({ aliasId, text }) => patchAlias(aliasId, { externalKey: text }),
      UpdatedIgnoreNote: ({ aliasId, text }) => patchAlias(aliasId, { note: text }),
      RequestedOpenArtifactSelect: () => $.evolve({ artifactSelectOpen: true }),
      RequestedCloseArtifactSelect: () => $.evolve({ artifactSelectOpen: false }),
      PickedArtifact: ({ artifactId }) => $.evolve({ artifactId, artifactSelectOpen: false, zoom: 100, panX: 0, panY: 0 }),
      ClickedZoomIn: () => $.evolve(zoomTo($.model, $.model.zoom + ZOOM.step)),
      ClickedZoomOut: () => $.evolve(zoomTo($.model, $.model.zoom - ZOOM.step)),
      ClickedFit: () => $.evolve({ zoom: 100, panX: 0, panY: 0 }),
      ClickedPan: ({ dx, dy }) => $.evolve({ panX: (x) => x + dx, panY: (y) => y + dy }),
      ToggledBoxes: () => $.evolve({ showBoxes: (shown) => !shown }),
      PressedViewerKey: ({ key }) => {
        if (key === "+" || key === "=") return $.evolve(zoomTo($.model, $.model.zoom + ZOOM.step))
        if (key === "-") return $.evolve(zoomTo($.model, $.model.zoom - ZOOM.step))
        if (key === "0") return $.evolve({ zoom: 100, panX: 0, panY: 0 })
        const pan = KEY_PAN[key]
        return pan === undefined || $.model.zoom <= 100 ? $.model : $.evolve({ panX: (x) => x + pan[0], panY: (y) => y + pan[1] })
      },
      PressedViewer: ({ x, y }) => ($.model.zoom <= 100 ? $.model : $.evolve({ drag: { x, y, panX: $.model.panX, panY: $.model.panY } })),
      MovedViewerPointer: ({ x, y }) => {
        const drag = $.model.drag
        return drag === null ? $.model : $.evolve({ panX: drag.panX + (x - drag.x), panY: drag.panY + (y - drag.y) })
      },
      ReleasedViewer: () => $.evolve({ drag: null }),
      FailedArtifactImage: ({ uri }) => $.evolve({ brokenMedia: (broken) => (broken.includes(uri) ? broken : [...broken, uri]) }),
      ClickedBox: ({ rowId, fieldId }) => {
        const row = batch?.rows.find((found) => found.id === rowId)
        const visible = batch === undefined || row === undefined || filterRows([row], $.model.rowFilter, batch.lowConfidenceThresholdBps, resolutionsOf(batch)).length > 0
        return $.evolve({ focusedRow: rowId, focusedField: fieldId, rowFilter: visible ? $.model.rowFilter : "all" })
      },
      PickedRowFilter: ({ filter }) => $.evolve({ rowFilter: filter }),
      ClickedRow: ({ rowId }) => ($.model.focusedRow === rowId ? $.model : $.evolve({ focusedRow: rowId, focusedField: null })),
      FocusedField: ({ rowId, fieldId }) => $.evolve({ focusedRow: rowId, focusedField: fieldId }),
      UpdatedField: ({ key, value, baseline }) =>
        $.evolve({ edits: (edits) => (value === baseline ? Object.fromEntries(Object.entries(edits).filter(([found]) => found !== key)) : { ...edits, [key]: value }) }),
      ClickedResetField: ({ key }) => $.evolve({ edits: (edits) => Object.fromEntries(Object.entries(edits).filter(([found]) => found !== key)) }),
      ClickedJumpToAliases: () => $.evolve({ step: "aliases" }),
      PickedSupersessionChoice: ({ conflictId, choice }) => patchConflict(conflictId, { choice }),
      UpdatedSupersessionNote: ({ conflictId, text }) => patchConflict(conflictId, { note: text }),
      ToggledAllCells: ({ conflictId, all }) => patchConflict(conflictId, { allCells: all }),
    })
  },
  head: () => [Head.title("Import triage")],
  view: (h, model) => {
    const scope = liveScope(h.queries.workspace)
    const batch = servedBatch(h.queries.triage)
    const offered = AsyncResult.isSuccess(h.queries.offered) ? h.queries.offered.value : undefined
    return h.section.attr("data-imports", "").class("flex flex-col gap-4").children(
      PageHeader(h, {
        title: "Import triage",
        description: "Inspect staged captures beside source evidence, resolve external aliases, and promote clean rows through governed cell laws.",
        meta: batch === undefined ? [] : [Badge(h).class("font-mono").children(batch.targetObjectType), h.span.class("text-meta text-muted-foreground").children(h.bdi.children(batch.title))],
      }),
      ReadView(h, h.queries.workspace, {
        label: "Connecting to workspace",
        onRetry: ImportsMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (workspace) =>
          workspace._tag === "Recorded" || scope === undefined
            ? [
                Panel(h, {
                  title: "Import triage",
                  icon: Inbox,
                  children: [EmptyState(h, { icon: Inbox, title: "No data cell", description: "Import triage reads a connected cell's staged batches. This workspace has no live cell to read from." })],
                }),
              ]
            : [
                ReadView(h, h.queries.triage, {
                  label: "Reading import triage batch",
                  onRetry: ImportsMessage.ClickedRefresh(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: (triage, waiting) =>
                    triage._tag === "NotServed"
                      ? [Panel(h, { title: "Import triage", icon: Inbox, children: [EmptyState(h, { icon: Inbox, title: "Not served yet", description: NOT_SERVED })] })]
                      : [Batch(h, { scope, batch: triage.batch, offered, model, waiting, media: h.queries.media })],
                }),
              ],
      }),
    )
  },
})

const Batch = (h: Html.H<ImportsMessage>, options: { readonly scope: Scope; readonly batch: TriageBatch; readonly offered: readonly string[] | undefined; readonly model: Model; readonly waiting: boolean; readonly media: AsyncResult.AsyncResult<string, unknown> }) => {
  const { batch, model } = options
  const summary = triageSummary(batch)
  const resolved = resolutionsOf(batch)
  const context = { scope: options.scope, batch, offered: options.offered }
  return h.div.attr("data-triage-batch", batch.batchId).class("flex flex-col gap-3").children(
    h.div.attr("aria-label", "Progressive verification status").class("flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-0.5").children(
      h.div.class("flex flex-wrap items-center gap-x-4 gap-y-1.5 text-meta tabular-nums").children(
        h.span.class("inline-flex items-center gap-1.5").children(FactStatusChip(h, "verified_fact"), h.span.class("text-foreground").children(String(summary.verifiedRows))),
        h.span.class("inline-flex items-center gap-1.5").children(FactStatusChip(h, "imported_unverified"), h.span.class("text-foreground").children(String(summary.unverifiedRows))),
        h.span.class("inline-flex items-center gap-1.5").children(FactStatusChip(h, "quarantined"), h.span.class("text-foreground").children(String(summary.quarantinedRows))),
        summary.withheldRows === 0 ? null : h.span.class("inline-flex items-center gap-1.5").children(FactStatusChip(h, "withheld"), h.span.class("text-foreground").children(String(summary.withheldRows))),
      ),
      h.div.class("flex flex-wrap items-center gap-3").children(
        h.span.class("inline-flex items-center gap-1.5 text-meta text-muted-foreground").children(Icon(h, ShieldCheck, { class: "size-3.5" }), "Advisory extraction only: every write runs through governed cell actions."),
        Button(h, { onPress: ImportsMessage.ClickedRefresh(), size: "sm", busy: options.waiting }).children(Icon(h, RefreshCw, { class: "size-3.5" }), "Refresh"),
      ),
    ),
    h.nav.attr("aria-label", "Import triage steps").class("flex flex-wrap items-center gap-1 rounded-(--radius-panel) bg-(--well) p-1 ring-1 ring-line sm:inline-flex sm:w-fit sm:rounded-full").children(
      stepsOf(batch).map((spec) =>
        h.button
          .key(spec.step)
          .attr("type", "button")
          .attr("data-triage-step", spec.step)
          .attr("aria-current", model.step === spec.step ? "step" : undefined)
          .on("click", ImportsMessage.SelectedStep({ step: spec.step }))
          .class(
            "inline-flex h-9 items-center gap-2 rounded-full px-3.5 text-body text-muted-foreground outline-none transition-colors hover:bg-(--well-hover) hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px] aria-[current=step]:bg-card aria-[current=step]:text-foreground aria-[current=step]:shadow-control aria-[current=step]:ring-1 aria-[current=step]:ring-(--panel-border)",
          )
          .children(
            h.span.class("text-meta tabular-nums").children(spec.number),
            Icon(h, spec.icon, { class: "size-3.5" }),
            h.span.children(spec.label),
            StatusChip(h, spec.tone).children(String(spec.count)),
          ),
      ),
    ),
    model.step === "aliases"
      ? AliasMatcher(h, context, model)
      : model.step === "review"
        ? SplitPaneReview(h, { ...context, resolved, media: options.media }, model)
        : SupersessionDiff(h, context, model),
  )
}

export const ImportsPage = ImportsPageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetImportTriage.layer, GetOfferedActions.layer, GetTriageMedia.layer, RetryWorkspace.layer, RetryImportTriage.layer]),
)
