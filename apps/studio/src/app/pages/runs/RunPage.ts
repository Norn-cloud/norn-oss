import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { CircleCheck, Circle, Hourglass, LoaderCircle, CircleMinus, Radio, Workflow, CircleX } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { flowIdOf, isLive, phaseOf, runTitle, RUNS_UNAVAILABLE, stepTitle, tookWords, type Phase, type Run, type RunStep, type StepKind, type StepReceipt, type StepStatus } from "#domain/Runs"
import { dateTime, timeOfDay } from "#domain/Words"
import { GetRun, RetryRun } from "#queries/Runs"
import { EmptyState, Icon, ReadView, StatusChip, type IconData, type Tone } from "#ui"
import { StartRun } from "../../features/runs/StartRun.ts"
import { AppRoute } from "../../routes.ts"

export const RunMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
})

const STATUS: Readonly<Record<StepStatus, { readonly icon: IconData; readonly label: string; readonly tone: string }>> = {
  pending: { icon: Circle, label: "Not started", tone: "text-muted-foreground" },
  running: { icon: LoaderCircle, label: "Running", tone: "text-(--tint-tool)" },
  waiting: { icon: Hourglass, label: "Waiting", tone: "text-(--tint-ask)" },
  done: { icon: CircleCheck, label: "Done", tone: "text-(--tint-outcome)" },
  failed: { icon: CircleX, label: "Failed", tone: "text-destructive-text" },
  skipped: { icon: CircleMinus, label: "Skipped", tone: "text-muted-foreground" },
}

const WAITING_ON = { decision: "Waiting on a person", executor: "Waiting on an executor", timer: "Waiting for a timer" } as const

const PHASE: Readonly<Record<Phase, string>> = { running: "Running", waiting: "Waiting on a decision", succeeded: "Succeeded", failed: "Failed", ended: "Ended", active: "In progress" }
const PHASE_TONE: Readonly<Record<Phase, Tone>> = { running: "success", waiting: "warning", succeeded: "success", failed: "danger", ended: "neutral", active: "success" }
const KIND: Readonly<Record<StepKind, string>> = { perform: "Step", decide: "Ask a person", route: "Route", wait: "Wait", succeed: "Outcome", fail: "Outcome" }
const RECEIPT: Readonly<Record<StepReceipt["kind"], string>> = { decision: "A person's decision", function: "A function's result", commit: "A commit" }

const CARD = "grid gap-2 rounded-(--radius-panel) border border-(--panel-border) bg-card p-4 shadow-(--panel-shadow)"

const notServed = (error: CellError): boolean => error._tag === "NotServed"

const ReceiptRow = <M>(h: Html.H<M>, receipt: StepReceipt) =>
  h.li.key(receipt.receiptHash).class("grid grid-cols-[minmax(7rem,auto)_1fr] gap-x-4 gap-y-1 rounded-(--radius-row) border border-line p-3").children(
    h.span.class("text-muted-foreground").children("Receipt"),
    h.code.class("min-w-0 truncate text-meta").attr("title", receipt.receiptHash).children(receipt.receiptHash.slice(0, 16)),
    h.span.class("text-muted-foreground").children("Kind"),
    h.span.children(RECEIPT[receipt.kind]),
    (receipt.executor ?? null) === null ? null : h.span.class("text-muted-foreground").children("By"),
    (receipt.executor ?? null) === null ? null : h.span.children(receipt.executor ?? ""),
    h.span.class("text-muted-foreground").children("Commit"),
    h.span.class("tabular-nums").children(String(receipt.commitSeq)),
    h.span.class("text-muted-foreground").children("Recorded"),
    h.time.attr("datetime", new Date(receipt.recordedAtMs).toISOString()).class("whitespace-nowrap").children(dateTime(receipt.recordedAtMs)),
    receipt.episodeId === undefined || receipt.episodeId === null || receipt.episodeId === "" ? null : h.span.class("text-muted-foreground").children("Episode"),
    receipt.episodeId === undefined || receipt.episodeId === null || receipt.episodeId === ""
      ? null
      : h.a.attr("href", AppRoute.Episode.href({ params: { id: receipt.episodeId } })).class("underline-offset-4 hover:underline").children("See episode"),
  )

const StepRow = <M>(h: Html.H<M>, step: RunStep, index: number) => {
  const status = STATUS[step.status]
  const waitingOn = step.waitingOn ?? (step.kind === "decide" ? "decision" : undefined)
  const label = step.status === "waiting" && waitingOn !== undefined ? WAITING_ON[waitingOn] : status.label
  const took = tookWords(step)
  const executor = step.receipts.find((receipt) => (receipt.executor ?? null) !== null)?.executor ?? undefined
  const started = step.startedAtMs ?? null
  return h.li
    .key(step.id)
    .attr("data-step", step.id)
    .attr("aria-current", step.status === "running" || step.status === "waiting" ? "step" : "false")
    .class(CARD, step.status === "pending" || step.status === "skipped" ? "opacity-70" : "")
    .children(
      h.div.class("flex flex-wrap items-center gap-2").children(
        Icon(h, status.icon, { class: `size-4 shrink-0 ${status.tone}${step.status === "running" ? " animate-spin motion-reduce:animate-none" : ""}` }),
        h.span.class("text-meta text-muted-foreground tabular-nums").children(String(index + 1)),
        h.span.children(stepTitle(step)),
        h.span.class("rounded-md bg-muted px-1.5 py-0.5 text-meta text-muted-foreground").children(KIND[step.kind]),
        h.span.class("flex-1"),
        h.span.class("text-meta", status.tone).children(label),
        took === undefined ? null : h.span.class("text-meta text-muted-foreground tabular-nums").children(`· ${took}`),
      ),
      (step.error ?? null) === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(step.error?.message ?? ""),
      step.receipts.length === 0
        ? null
        : h.details.class("text-body").children(
            h.summary.class("cursor-pointer text-meta text-muted-foreground select-none hover:text-foreground").children(
              `${executor === undefined ? "Details" : `Done by ${executor}`}${started === null ? "" : ` · ${timeOfDay(started)}`}`,
            ),
            h.ul.class("mt-2 grid gap-2").children(step.receipts.map((receipt) => ReceiptRow(h, receipt))),
          ),
    )
}

const RunView = <M>(h: Html.H<M>, scope: Scope, run: Run) => {
  const phase = phaseOf(run)
  const decision = run.decision ?? null
  return h.div.class("grid max-w-4xl gap-4").children(
    h.header.class("grid gap-2").children(
      h.div.class("flex flex-wrap items-center gap-3").children(
        h.h1.class("text-title tracking-[-0.02em] text-foreground").children(runTitle(run)),
        StatusChip(h, PHASE_TONE[phase]).attr("data-phase", phase).children(PHASE[phase]),
        isLive(phase)
          ? h.span.attr("aria-live", "polite").class("inline-flex items-center gap-1 text-meta text-muted-foreground").children(Icon(h, Radio, { class: "size-3 animate-pulse motion-reduce:animate-none" }), "Live")
          : null,
        h.span.class("flex-1"),
        StartRun(h, { key: flowIdOf(run), props: { scope, flow: flowIdOf(run), label: "Run again", variant: "outline" } }),
      ),
      h.p.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
        h.span.children("Run"),
        h.code.class("text-meta").children(run.id),
        h.span.children(`· started ${dateTime(run.createdAtMs)}`),
        h.span.children(`· ${run.flow.ruleId} v${run.flow.version} · version ${run.version}`),
      ),
    ),
    run.steps === undefined
      ? h.section.attr("aria-label", "Run").class(CARD).children(
          h.dl.class("grid grid-cols-[minmax(7rem,auto)_1fr] gap-x-4 gap-y-1 text-body").children(
            h.dt.class("text-muted-foreground").children("State"),
            h.dd.children((run.state ?? null) === null ? "Ended (the run object is gone)" : run.state ?? ""),
            h.dt.class("text-muted-foreground").children("Flow"),
            h.dd.children(`${runTitle(run)} v${run.flow.version}`),
            h.dt.class("text-muted-foreground").children("Generation"),
            h.dd.class("tabular-nums").children(String(run.generation)),
            h.dt.class("text-muted-foreground").children("Updated"),
            h.dd.children(dateTime(run.updatedAtMs)),
          ),
          h.p.class("rounded-(--radius-row) border border-dashed border-line px-3 py-2 text-meta text-muted-foreground").children("Step details are coming soon: this cell doesn't send a run's steps yet."),
        )
      : null,
    decision === null
      ? null
      : h.div.attr("data-waits-on", decision.id).class("flex flex-wrap items-center gap-3 rounded-(--radius-panel) border border-(--tint-ask)/35 bg-(--tint-ask)/8 px-4 py-3 text-body").children(
          Icon(h, Hourglass, { class: "size-4 text-(--tint-ask)" }),
          h.span.children("This run waits on a person's decision."),
          h.span.class("flex-1"),
          h.a.attr("href", AppRoute.Decisions.href({ search: { open: decision.id } })).class("underline-offset-4 hover:underline").children("Open decision"),
        ),
    run.steps === undefined ? null : h.ol.attr("aria-label", "Steps").class("grid gap-2").children(run.steps.map((step, index) => StepRow(h, step, index))),
  )
}

export const RunPageNoDeps = Html.component({
  name: "RunPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), id: Schema.String }),
  model: Schema.Struct({}),
  message: RunMessage,
  queries: {
    run: { query: GetRun, args: ({ props }) => (props.scope === null ? undefined : { scope: props.scope, id: props.id }) },
  },
}).make({
  init: () => ({}),
  update: ($, message) => RunMessage.match(message, { ClickedRetry: () => $.run(RetryRun.make()) }),
  head: ({ queries }) => [Head.title(AsyncResult.isSuccess(queries.run) ? runTitle(queries.run.value) : "Run")],
  view: (h) => {
    const scope = h.props.scope
    if (scope === null) return h.div.class("max-w-4xl").children(EmptyState(h, { icon: Workflow, title: "No data cell", description: "Connect a data cell to this workspace to run flows." }))
    const read = h.queries.run
    if (AsyncResult.isFailure(read)) {
      const error = AsyncResult.error(read)
      if (error._tag === "Some" && notServed(error.value)) return h.div.class("max-w-4xl").children(EmptyState(h, { icon: Workflow, title: "Not served yet", description: RUNS_UNAVAILABLE }))
      if (error._tag === "Some" && error.value._tag === "CellRefused" && error.value.code === "run.not_found") return h.div.class("max-w-4xl").children(EmptyState(h, { icon: Workflow, title: "No such run", description: error.value.message }))
    }
    return h.div.class("contents").children(
      ReadView(h, read, { label: "Reading the run", onRetry: RunMessage.ClickedRetry(), describe: cellErrorWords, skeleton: "cards", success: (run) => [RunView(h, scope, run)] }),
    )
  },
})

export const RunPage = RunPageNoDeps.pipe(Component.provide([GetRun.layer, RetryRun.layer]))
