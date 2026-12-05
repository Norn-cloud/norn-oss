import { Component, Subscription, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Clock, Schedule, Schema, Stream } from "effect"
import { AsyncResult } from "effect/reactivity"
import { CalendarDays, ChevronLeft, ChevronRight, Lock, RefreshCw } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import {
  CalendarView,
  Clause,
  MAX_USER_CLAUSES,
  TONE_WORDS,
  VIEW_WORDS,
  eventsOf,
  laneOf,
  lanesOf,
  rangeOf,
  stepAnchor,
  titleOf,
  tooManyClauses,
  type CalendarEvent,
  type EventTone,
  type Lane,
  type RescheduleAction,
} from "#domain/Schedule"
import type { Workspace } from "#domain/Workspace"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { nornCallFor, scopeJson } from "#services/NornHost"
import { Button, EmptyState, Icon, IconButton, ReadView } from "#ui"
import { catalogOf, type Concept, type Relationship } from "../../../lib/catalog.ts"
import { GetLaneTarget, GetRecordsInRange, GetRescheduleAction, RetryCalendar, type RangePage } from "./CalendarQueries.ts"
import { TONE, stateWordsOf } from "./CalendarViews.ts"
import { CalendarGrid } from "./CalendarViews.ts"
import { SchedulerView, type EventLane } from "./Scheduler.ts"

export const RecordsCalendarProps = Schema.Struct({
  scope: Scope,
  objectType: Schema.String,
  filter: Schema.optionalKey(Schema.Array(Clause)),
  initialView: Schema.optionalKey(CalendarView),
})
export type RecordsCalendarProps = typeof RecordsCalendarProps.Type

export const RecordsCalendarModel = Schema.Struct({
  view: CalendarView,
  anchor: Schema.NullOr(Schema.Number),
  now: Schema.NullOr(Schema.Number),
  laneLink: Schema.NullOr(Schema.String),
})
export type RecordsCalendarModel = typeof RecordsCalendarModel.Type

export const RecordsCalendarMessage = UiSchema.TaggedEnum({
  PickedView: { view: CalendarView },
  ClickedPrevious: {},
  ClickedNext: {},
  ClickedToday: {},
  PickedLaneLink: { link: Schema.String },
  Ticked: { now: Schema.Number },
  ClickedRetry: {},
  ClickedRetryWorkspace: {},
})
export type RecordsCalendarMessage = typeof RecordsCalendarMessage.Type

const VIEWS: readonly CalendarView[] = ["month", "week", "day", "resource"]

const conceptOf = (workspace: AsyncResult.AsyncResult<Workspace, unknown>, objectType: string): Concept | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? catalogOf(workspace.value.artifacts).byName.get(objectType) : undefined

const toOne = (concept: Concept | undefined): readonly Relationship[] => (concept?.relationships ?? []).filter(({ count }) => count !== "many")

const laneLinkOf = (concept: Concept | undefined, picked: string | null): Relationship | undefined => {
  const links = toOne(concept)
  return links.find(({ id }) => id === picked) ?? links[0]
}

const words = (id: string): string => id.replaceAll("_", " ")

const eventsFrom = (concept: Concept | undefined, objectType: string, page: RangePage): readonly CalendarEvent[] => {
  const lifecycle = concept?.lifecycles[0]
  const field = lifecycle === undefined ? undefined : concept?.fields.find(({ id }) => id === lifecycle.property)
  return eventsOf(objectType, page.records, {
    lifecycle,
    stateWords: (state) => field?.valueLabels?.get(state) ?? words(state),
  })
}

const laneFieldOf = (action: RescheduleAction, link: Relationship | undefined): string | null => {
  if (link === undefined) return null
  const exact = action.laneFields.find(({ field }) => field === link.id)
  if (exact !== undefined) return exact.field
  const byKind = action.laneFields.filter(({ objectKind }) => objectKind === link.target)
  return byKind.length === 1 ? (byKind[0]?.field ?? null) : null
}

const clock = Stream.fromEffectSchedule(Clock.currentTimeMillis, Schedule.spaced("1 minute"))

const Segmented = <M>(h: Html.H<M>, options: { readonly label: string; readonly value: CalendarView; readonly pick: (view: CalendarView) => M }) =>
  h.div.attr("role", "group").attr("aria-label", options.label).class("inline-flex items-center gap-0.5 rounded-full bg-(--well) p-0.5 ring-1 ring-line ring-inset").children(
    VIEWS.map((view) =>
      h.button
        .key(view)
        .attr("type", "button")
        .attr("aria-pressed", view === options.value ? "true" : "false")
        .on("click", () => options.pick(view))
        .class(
          "h-7 rounded-full px-3 text-meta text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-card aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-control max-sm:min-h-[44px]",
        )
        .children(VIEW_WORDS[view]),
    ),
  )

const Legend = <M>(h: Html.H<M>, events: readonly CalendarEvent[]) => {
  const seen = new Map<string, { readonly tone: EventTone; readonly words: string; count: number }>()
  for (const event of events) {
    const key = event.state ?? `tone:${event.tone}`
    const entry = seen.get(key) ?? { tone: event.tone, words: event.state === null ? TONE_WORDS[event.tone] : stateWordsOf(event), count: 0 }
    entry.count += 1
    seen.set(key, entry)
  }
  if (seen.size === 0) return null
  return h.ul.attr("aria-label", "States in view").class("flex flex-wrap items-center gap-x-4 gap-y-1.5 border-t border-line px-3.5 py-2.5 text-meta text-muted-foreground").children(
    [...seen.entries()].map(([key, entry]) =>
      h.li.key(key).class("inline-flex items-center gap-1.5").children(
        h.span.attr("aria-hidden", "true").class("h-3 w-[3px] rounded-full", TONE[entry.tone].bar),
        h.span.class("text-foreground").children(entry.words),
        h.span.class("tabular-nums").children(String(entry.count)),
      ),
    ),
  )
}

export const RecordsCalendarNoDeps = Html.component({
  name: "RecordsCalendar",
  props: RecordsCalendarProps,
  model: RecordsCalendarModel,
  message: RecordsCalendarMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    records: {
      query: GetRecordsInRange,
      args: ({ props, model }) => {
        if (model.anchor === null || tooManyClauses(props.filter ?? []) > 0) return undefined
        const span = rangeOf(model.view, model.anchor)
        return { scope: props.scope, objectType: props.objectType, start: span.start, end: span.end, filter: props.filter ?? [] }
      },
    },
    action: { query: GetRescheduleAction, args: ({ props }) => ({ scope: props.scope, objectType: props.objectType }) },
    lanes: {
      queryMany: GetLaneTarget,
      args: ({ props, model, queries }) => {
        if (model.view !== "resource" || !AsyncResult.isSuccess(queries.records)) return []
        const link = laneLinkOf(conceptOf(queries.workspace, props.objectType), model.laneLink)
        if (link === undefined) return []
        return queries.records.value.records.flatMap((record) => (record.withheld === true ? [] : [{ scope: props.scope, objectType: props.objectType, id: record.id, link: link.id }]))
      },
    },
  },
}).make({
  init: ($) => ({ view: $.props.initialView ?? "week", anchor: null, now: null, laneLink: null }),
  update: ($, message) =>
    RecordsCalendarMessage.match(message, {
      PickedView: ({ view }) => $.evolve({ view }),
      ClickedPrevious: () => $.evolve({ anchor: (anchor) => (anchor === null ? anchor : stepAnchor($.model.view, anchor, -1)) }),
      ClickedNext: () => $.evolve({ anchor: (anchor) => (anchor === null ? anchor : stepAnchor($.model.view, anchor, 1)) }),
      ClickedToday: () => $.evolve({ anchor: $.model.now }),
      PickedLaneLink: ({ link }) => $.evolve({ laneLink: link }),
      Ticked: ({ now }) => $.evolve({ now, anchor: (anchor) => anchor ?? now }),
      ClickedRetry: () => $.run(RetryCalendar.make()),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
    }),
  subscriptions: () => [Subscription.make("clock", clock.pipe(Stream.map((now) => RecordsCalendarMessage.Ticked({ now }))))],
  view: (h, model) => {
    const props = h.props
    const concept = conceptOf(h.queries.workspace, props.objectType)
    const title = concept?.title ?? words(props.objectType)
    const overflow = tooManyClauses(props.filter ?? [])
    const anchor = model.anchor
    const link = laneLinkOf(concept, model.laneLink)
    const links = toOne(concept)
    const action = AsyncResult.isSuccess(h.queries.action) ? h.queries.action.value : null
    const readOnly = action === null
      ? AsyncResult.isFailure(h.queries.action)
        ? "Moving records is unavailable right now: the cell did not list its actions."
        : AsyncResult.isSuccess(h.queries.action)
          ? "Read-only: this type offers you no action that moves its records."
          : null
      : null
    const toolbar = h.div.class("flex flex-wrap items-center gap-2 border-b border-line px-3 py-2.5").children(
      Button(h, { onPress: RecordsCalendarMessage.ClickedToday(), variant: "outline", size: "sm", disabled: model.now === null }).children("Today"),
      h.div.class("flex items-center").children(
        IconButton(h, { icon: ChevronLeft, label: "Previous", onPress: RecordsCalendarMessage.ClickedPrevious(), size: "sm", disabled: anchor === null }).class("rtl:rotate-180"),
        IconButton(h, { icon: ChevronRight, label: "Next", onPress: RecordsCalendarMessage.ClickedNext(), size: "sm", disabled: anchor === null }).class("rtl:rotate-180"),
      ),
      h.h3.attr("aria-live", "polite").class("min-w-0 flex-1 truncate text-heading font-medium tabular-nums").children(anchor === null ? title : titleOf(model.view, anchor)),
      model.view === "resource" && links.length > 1
        ? h.label.class("flex items-center gap-2 text-meta text-muted-foreground").children(
            "Lanes by",
            h.select
              .attr("aria-label", "Group lanes by")
              .on("change", ({ value }) => RecordsCalendarMessage.PickedLaneLink({ link: value }))
              .class("h-8 rounded-full border border-border bg-background px-3 text-meta text-foreground outline-none focus-visible:outline-2 focus-visible:outline-ring")
              .children(links.map((candidate) => h.option.key(candidate.id).attr("value", candidate.id).selected(candidate.id === link?.id).children(words(candidate.id)))),
          )
        : null,
      Segmented(h, { label: "Calendar view", value: model.view, pick: (view) => RecordsCalendarMessage.PickedView({ view }) }),
      IconButton(h, { icon: RefreshCw, label: "Read again", onPress: RecordsCalendarMessage.ClickedRetry(), size: "sm" }),
    )
    const body = (page: RangePage, waiting: boolean) => {
      if (anchor === null) return []
      const events = eventsFrom(concept, props.objectType, page)
      const linkWords = link === undefined ? "link" : words(link.id)
      const eventLanes: readonly EventLane[] =
        model.view === "resource"
          ? events.map((event) => {
              const entry = link === undefined ? undefined : h.queries.lanes.find(({ args }) => args.id === event.id)
              const lane: Lane =
                link === undefined
                  ? { key: "all", label: title, kind: "all" }
                  : laneOf(entry !== undefined && AsyncResult.isSuccess(entry.result) ? entry.result.value : undefined, linkWords)
              return { eventId: event.id, lane }
            })
          : []
      const label = `${title}: ${titleOf(model.view, anchor)}`
      const laneTitle = link === undefined ? title : words(link.id)
      const laneFor = new Map(eventLanes.map(({ eventId, lane }) => [eventId, lane]))
      return [
        h.div.class(waiting ? "opacity-70 transition-opacity" : "transition-opacity").children(
          action === null
            ? CalendarGrid(h, {
                view: model.view,
                anchor,
                now: model.now,
                events,
                lanes: model.view === "resource" ? lanesOf(events, (event) => laneFor.get(event.id) ?? { key: "all", label: title, kind: "all" }, rangeOf("resource", anchor)) : [],
                label,
                laneTitle,
                editing: null,
              })
            : SchedulerView(h, {
                key: `${props.objectType}:${action.actionId}`,
                props: {
                  scope: props.scope,
                  objectType: props.objectType,
                  action,
                  laneField: model.view === "resource" ? laneFieldOf(action, link) : null,
                  view: model.view,
                  anchor,
                  now: model.now,
                  events,
                  eventLanes,
                  label,
                  laneTitle,
                },
              }),
        ),
        events.length === 0 && !waiting
          ? h.p.attr("role", "status").class("border-t border-line px-3.5 py-2.5 text-meta text-muted-foreground").children(`No ${title} in this ${model.view === "month" ? "month" : model.view === "day" ? "day" : "week"}.`)
          : null,
        page.next === undefined || page.next === null
          ? null
          : h.p.attr("role", "status").class("border-t border-line px-3.5 py-2.5 text-meta text-muted-foreground").children(
              "The calendar shows the first 200 records in view, in start order; more fall in this span. Narrow the view or the filter to see the rest.",
            ),
        Legend(h, events),
      ]
    }
    return h.section
      .attr("aria-label", `${title} calendar`)
      .attr("data-slot", "records-calendar")
      .class("min-w-0 overflow-hidden rounded-(--radius-panel) border border-(--panel-border) bg-card shadow-(--panel-shadow)")
      .children(
        toolbar,
        readOnly === null ? null : h.p.class("flex items-center gap-2 border-b border-line px-3.5 py-2 text-meta text-muted-foreground").children(Icon(h, Lock, { class: "size-3.5" }), readOnly),
        AsyncResult.isSuccess(h.queries.workspace) && h.queries.workspace.value._tag === "Recorded"
          ? EmptyState(h, { icon: CalendarDays, title: "No live records", description: "This workspace is a recording. The calendar reads records from a connected cell." })
          : overflow > 0
            ? EmptyState(h, {
                icon: CalendarDays,
                title: "This filter is too long for the calendar",
                description: `The calendar adds two conditions for the dates in view, and the cell takes at most ${MAX_USER_CLAUSES + 2}. Remove ${overflow} ${overflow === 1 ? "condition" : "conditions"} to see these records here.`,
              })
            : AsyncResult.isFailure(h.queries.workspace)
              ? ReadView(h, h.queries.workspace, { label: "Reading the definitions", onRetry: RecordsCalendarMessage.ClickedRetryWorkspace(), describe: cellErrorWords, success: () => [] })
              : h.div.class("p-0").children(
                  ReadView(h, h.queries.records, {
                    label: "Reading the records in view",
                    onRetry: RecordsCalendarMessage.ClickedRetry(),
                    describe: cellErrorWords,
                    skeleton: "table",
                    class: "flex min-w-0 flex-col",
                    success: body,
                  }),
                ),
      )
  },
})

export const RecordsCalendar = Component.provide(RecordsCalendarNoDeps, { key: (props) => scopeJson(props.scope), layer: nornCallFor }).pipe(
  Component.provide([GetWorkspace.layer, RetryWorkspace.layer, GetRecordsInRange.layer, RetryCalendar.layer, GetRescheduleAction.layer, GetLaneTarget.layer]),
)
