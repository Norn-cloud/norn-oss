import { Mount, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"

import { Scope } from "#domain/Account"
import {
  CalendarEvent,
  CalendarView,
  Lane,
  RescheduleAction,
  SNAP_MINUTES,
  lanesOf,
  moveInput,
  nudge,
  rangeOf,
  spanText,
  type LaneRow,
} from "#domain/Schedule"
import { Button, StatusChip } from "#ui"
import { define } from "../../../../../../packages/norn-ui/src/index.ts"
import { CalendarGrid, type GhostSpec } from "./CalendarViews.ts"
import { TrackDrag } from "./TrackDrag.ts"

export const RESCHEDULE = "reschedule"

const Move = { eventId: Schema.String, start: Schema.Number, end: Schema.Number, lane: Schema.NullOr(Schema.String) }

export const SchedulerState = UiSchema.TaggedEnum({
  Idle: {},
  Proposing: Move,
  Moving: Move,
  Moved: Move,
  AwaitingApproval: Move,
  Refused: { ...Move, reason: Schema.String },
  Unanswered: Move,
})
export type SchedulerState = typeof SchedulerState.Type

export const SchedulerMessage = UiSchema.TaggedEnum({
  Dropped: Move,
  PickedEvent: Move,
  Nudged: { start: Schema.Number, end: Schema.Number, lane: Schema.NullOr(Schema.String) },
  Confirmed: {},
  Cancelled: {},
  ClickedRetry: {},
  ClickedDismiss: {},
})
export type SchedulerMessage = typeof SchedulerMessage.Type

export const EventLane = Schema.Struct({ eventId: Schema.String, lane: Lane })
export type EventLane = typeof EventLane.Type

export const SchedulerProps = Schema.Struct({
  scope: Scope,
  objectType: Schema.String,
  action: RescheduleAction,
  laneField: Schema.NullOr(Schema.String),
  view: CalendarView,
  anchor: Schema.Number,
  now: Schema.NullOr(Schema.Number),
  events: Schema.Array(CalendarEvent),
  eventLanes: Schema.Array(EventLane),
  label: Schema.String,
  laneTitle: Schema.String,
})
export type SchedulerProps = typeof SchedulerProps.Type

const SPECIAL_LANE = "\u0000"

const sendableLane = (props: SchedulerProps, lane: string | null): string | null =>
  props.laneField === null || lane === null || lane.startsWith(SPECIAL_LANE) ? null : lane

const laneOfEvent = (props: SchedulerProps, eventId: string): string | null => props.eventLanes.find((entry) => entry.eventId === eventId)?.lane.key ?? null

const inputOf = (props: SchedulerProps, move: { readonly eventId: string; readonly start: number; readonly end: number; readonly lane: string | null }) => {
  const event = props.events.find(({ id }) => id === move.eventId)
  const lane = move.lane === laneOfEvent(props, move.eventId) ? null : sendableLane(props, move.lane)
  return moveInput({
    idField: props.action.idField,
    id: move.eventId,
    start: move.start,
    end: move.end,
    laneField: props.laneField,
    lane,
    zone: props.action.timezone ? (event?.zone ?? null) : null,
  })
}

const refusalWords = (answer: { readonly code?: string | undefined; readonly category?: string | undefined }): string => {
  switch (answer.category) {
    case "permission":
      return "You may not move this record."
    case "conflict":
      return "The record changed, or the new time clashes with another record."
    case "precondition":
      return "The record's current state does not allow this move."
    case "invalid":
      return "The cell does not accept this time."
    default:
      return answer.code === undefined ? "The cell refused the move." : `The cell refused the move (${answer.code}).`
  }
}

const moving = { target: "Moving", next: ({ message }: { readonly message: typeof SchedulerMessage.cases.Dropped.Type }) => SchedulerState.Moving(message) } as const

const startDropped = {
  call: RESCHEDULE,
  action: ({ props }: { readonly props: SchedulerProps }) => props.action.actionId,
  input: ({ props, message }: { readonly props: SchedulerProps; readonly message: typeof SchedulerMessage.cases.Dropped.Type }) => inputOf(props, message),
} as const

const dropped = { ...moving, start: startDropped } as const

const picked = { target: "Proposing", next: ({ message }: { readonly message: typeof SchedulerMessage.cases.PickedEvent.Type }) => SchedulerState.Proposing(message) } as const

const dismissed = { target: "Idle", next: () => SchedulerState.Idle() } as const

export const Scheduler = define({
  name: "Scheduler",
  props: SchedulerProps,
  state: SchedulerState,
  message: SchedulerMessage,
  calls: { reschedule: { actionId: "core.TimeInterval.reschedule", version: "0.1.0", capability: "core.TimeInterval.reschedule" } },
  initial: "Idle",
  pending: { Moving: { awaits: "reschedule", deadlineMs: 15_000 } },
  terminal: ["Moved"],
  error: ["Refused", "Unanswered"],
})({
  initial: () => SchedulerState.Idle(),
  on: {
    Idle: { Dropped: dropped, PickedEvent: picked },
    Proposing: {
      Nudged: { target: "Proposing", next: ({ state, message }) => SchedulerState.Proposing({ ...state, start: message.start, end: message.end, lane: message.lane }) },
      Confirmed: {
        target: "Moving",
        next: ({ state }) => SchedulerState.Moving({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane }),
        start: { call: RESCHEDULE, action: ({ props }) => props.action.actionId, input: ({ props, state }) => inputOf(props, state) },
      },
      Cancelled: dismissed,
      Dropped: dropped,
    },
    Moved: { Dropped: dropped, PickedEvent: picked, ClickedDismiss: dismissed },
    AwaitingApproval: { Dropped: dropped, PickedEvent: picked, ClickedDismiss: dismissed },
    Refused: { Dropped: dropped, PickedEvent: picked, ClickedDismiss: dismissed },
    Unanswered: {
      Dropped: dropped,
      PickedEvent: picked,
      ClickedDismiss: dismissed,
      ClickedRetry: {
        target: "Moving",
        next: ({ state }) => SchedulerState.Moving({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane }),
        start: { call: RESCHEDULE, action: ({ props }) => props.action.actionId, input: ({ props, state }) => inputOf(props, state) },
      },
    },
  },
  outcomes: {
    Moving: {
      accepted: { target: "Moved", next: ({ state }) => SchedulerState.Moved({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane }) },
      refused: { target: "Refused", next: ({ state, message }) => SchedulerState.Refused({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane, reason: refusalWords(message) }) },
      pending_approval: { target: "AwaitingApproval", next: ({ state }) => SchedulerState.AwaitingApproval({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane }) },
      network_failure: { target: "Unanswered", next: ({ state }) => SchedulerState.Unanswered({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane }) },
      not_served: { target: "Unanswered", next: ({ state }) => SchedulerState.Unanswered({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane }) },
      timeout: { target: "Unanswered", next: ({ state }) => SchedulerState.Unanswered({ eventId: state.eventId, start: state.start, end: state.end, lane: state.lane }) },
    },
  },
})

const ghostOf = (props: SchedulerProps, state: SchedulerState): GhostSpec | null => {
  switch (state._tag) {
    case "Proposing":
      return { ...state, phase: "proposed" }
    case "Moving":
      return { ...state, phase: "moving" }
    case "AwaitingApproval":
      return { ...state, phase: "waiting" }
    case "Moved": {
      const event = props.events.find(({ id }) => id === state.eventId)
      const landed = event !== undefined && event.start === state.start && event.end === state.end && (state.lane === null || laneOfEvent(props, state.eventId) === state.lane)
      return landed ? null : { ...state, phase: "moved" }
    }
    default:
      return null
  }
}

const titleOf = (props: SchedulerProps, eventId: string): string => props.events.find(({ id }) => id === eventId)?.title ?? eventId

const laneRows = (props: SchedulerProps): readonly LaneRow[] => {
  const byEvent = new Map(props.eventLanes.map(({ eventId, lane }) => [eventId, lane]))
  return lanesOf(props.events, (event) => byEvent.get(event.id) ?? { key: "all", label: "Everyone", kind: "all" }, rangeOf("resource", props.anchor))
}

const HINT = "scheduler-hint"

const keyMessage = (props: SchedulerProps, state: SchedulerState, lanes: readonly string[]) => (event: CalendarEvent, lane: string | null) => (key: Html.KeyPayload): SchedulerMessage | undefined => {
  if (key.composing || key.editable) return undefined
  const proposing = state._tag === "Proposing" && state.eventId === event.id
  if (!proposing) {
    return key.key === " " && state._tag !== "Moving" ? SchedulerMessage.PickedEvent({ eventId: event.id, start: event.start, end: event.end, lane }) : undefined
  }
  if (key.key === "Enter") return SchedulerMessage.Confirmed()
  if (key.key === "Escape") return SchedulerMessage.Cancelled()
  const next = nudge(props.view, state, { key: key.key, shift: key.shift }, props.laneField === null ? [] : lanes)
  return next === null ? undefined : SchedulerMessage.Nudged(next)
}

const Status = <M>(h: Html.H<M>, props: SchedulerProps, state: SchedulerState, messages: { readonly retry: M; readonly dismiss: M; readonly confirm: M; readonly cancel: M }) => {
  const words = (move: { readonly eventId: string; readonly start: number; readonly end: number }) => `${titleOf(props, move.eventId)} to ${spanText(move.start, move.end, null)}`
  const row = "flex min-h-11 flex-wrap items-center gap-2 border-t border-line px-3.5 py-2 text-body"
  switch (state._tag) {
    case "Idle":
      return h.p.attr("id", HINT).attr("role", "status").class(`${row} text-meta text-muted-foreground`).children(
        `Drag an item to move it${props.view === "month" ? "" : ", or drag its end to change its length"}. With the keyboard, focus an item, press Space, use the arrow keys${props.view === "month" ? "" : " (Shift changes the length)"}, then Enter.`,
      )
    case "Proposing":
      return h.div.attr("id", HINT).attr("role", "status").class(row).children(
        h.span.class("min-w-0 flex-1").children(`Proposed: ${words(state)}. Enter moves it, Escape cancels.`),
        Button(h, { onPress: messages.confirm, variant: "primary", size: "sm" }).children("Move"),
        Button(h, { onPress: messages.cancel, variant: "ghost", size: "sm" }).children("Cancel"),
      )
    case "Moving":
      return h.div.attr("id", HINT).attr("role", "status").attr("aria-busy", "true").class(row).children(StatusChip(h, "info").children("Moving"), h.span.class("min-w-0 flex-1").children(`${words(state)}…`))
    case "Moved":
      return h.div.attr("id", HINT).attr("role", "status").class(row).children(
        StatusChip(h, "success").children("Moved"),
        h.span.class("min-w-0 flex-1").children(words(state)),
        Button(h, { onPress: messages.dismiss, variant: "ghost", size: "sm" }).children("Dismiss"),
      )
    case "AwaitingApproval":
      return h.div.attr("id", HINT).attr("role", "status").class(row).children(
        StatusChip(h, "warning").children("Waiting for approval"),
        h.span.class("min-w-0 flex-1").children(`${words(state)} waits for a second approval before it applies.`),
        Button(h, { onPress: messages.dismiss, variant: "ghost", size: "sm" }).children("Dismiss"),
      )
    case "Refused":
      return h.div.attr("id", HINT).attr("role", "alert").class(row).children(
        StatusChip(h, "danger").children("Not moved"),
        h.span.class("min-w-0 flex-1 text-destructive-text").children(`${titleOf(props, state.eventId)}: ${state.reason}`),
        Button(h, { onPress: messages.dismiss, variant: "ghost", size: "sm" }).children("Dismiss"),
      )
    case "Unanswered":
      return h.div.attr("id", HINT).attr("role", "alert").class(row).children(
        StatusChip(h, "warning").children("No answer"),
        h.span.class("min-w-0 flex-1").children(`The cell did not answer; moving ${titleOf(props, state.eventId)} may not have been applied.`),
        Button(h, { onPress: messages.retry, variant: "outline", size: "sm" }).children("Try again"),
        Button(h, { onPress: messages.dismiss, variant: "ghost", size: "sm" }).children("Dismiss"),
      )
  }
}

export const SchedulerView = Html.component(Scheduler.logic).make({
  view: (h, state) => {
    const props = h.props
    const lanes = props.view === "resource" ? laneRows(props) : []
    const laneKeys = lanes.filter(({ lane }) => lane.kind === "target").map(({ lane }) => lane.key)
    const busy = state._tag === "Moving" ? state.eventId : null
    return h.div.attr("data-screen", "Scheduler").class("flex min-w-0 flex-col").children(
      CalendarGrid(h, {
        view: props.view,
        anchor: props.anchor,
        now: props.now,
        events: props.events,
        lanes,
        label: props.label,
        laneTitle: props.laneTitle,
        editing: { ghost: ghostOf(props, state), busy, hintId: HINT, resizable: props.view !== "month", onKey: keyMessage(props, state, laneKeys) },
      }).onMount(
        TrackDrag({ snapMinutes: SNAP_MINUTES[props.view], laneEditable: props.laneField !== null }).pipe(
          Mount.map((fact) => SchedulerMessage.Dropped({ eventId: fact.eventId, start: fact.start, end: fact.end, lane: fact.lane })),
        ),
      ),
      Status(h, props, state, { retry: SchedulerMessage.ClickedRetry(), dismiss: SchedulerMessage.ClickedDismiss(), confirm: SchedulerMessage.Confirmed(), cancel: SchedulerMessage.Cancelled() }),
    )
  },
})
