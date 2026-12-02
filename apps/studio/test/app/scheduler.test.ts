import { expect, test } from "bun:test"
import { Story } from "@effect/ui/testing"
import { Effect } from "effect"

import { addDays, nudge, placeInDay, rangeOf, rescheduleActionOf, type CalendarEvent } from "../../src/app/domain/Schedule.ts"
import { Workspace } from "../../src/app/domain/Workspace.ts"
import { RecordsCalendarMessage, RecordsCalendarNoDeps } from "../../src/app/features/calendar/RecordsCalendar.ts"
import { Scheduler, SchedulerMessage, SchedulerState, type SchedulerProps } from "../../src/app/features/calendar/Scheduler.ts"
import { NornCall } from "../../../../packages/norn-ui/src/index.ts"

const scope = { orgId: "org_a", environmentId: "env_a" }
const HOUR = 3_600_000
const nine = new Date(2026, 11, 2, 9).getTime()

const meeting: CalendarEvent = {
  id: "reservation/1",
  title: "Board meeting",
  start: nine,
  end: nine + HOUR,
  zone: "Africa/Cairo",
  state: "booked",
  stateWords: "Booked",
  tone: "planned",
  href: "/sources/venues.RoomReservation/reservation/1",
}

const props: SchedulerProps = {
  scope,
  objectType: "venues.RoomReservation",
  action: { actionId: "venues.reservation.reschedule", title: "Reschedule", idField: "id", laneFields: [{ field: "room", objectKind: "venues.Room" }], timezone: true },
  laneField: "room",
  view: "resource",
  anchor: nine,
  now: null,
  events: [meeting],
  eventLanes: [{ eventId: meeting.id, lane: { key: "room/1", label: "room/1", kind: "target" } }],
  label: "Reservations",
  laneTitle: "room",
}

const callOf = (start: number, end: number, room?: string) => ({
  actionId: "venues.reservation.reschedule",
  input: JSON.stringify({ id: meeting.id, starts_at: new Date(start).toISOString(), ends_at: new Date(end).toISOString(), ...(room === undefined ? {} : { room }), timezone: "Africa/Cairo" }),
  deadlineMs: 15_000,
})

test("a drop starts one reschedule call, ignores drops while it runs, and shows every answer without moving the record itself", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(Scheduler.logic, props)
    const moved = { eventId: meeting.id, start: nine + 2 * HOUR, end: nine + 3 * HOUR, lane: "room/2" }
    s.send(SchedulerMessage.Dropped(moved)).keepPending(NornCall)
    expect(s.model).toEqual(SchedulerState.Moving(moved))
    expect(s.pending.map((run) => run.command.args)).toEqual([callOf(moved.start, moved.end, "room/2")])
    s.send(SchedulerMessage.Dropped({ ...moved, start: nine }))
    expect(s.model).toEqual(SchedulerState.Moving(moved))
    s.resolve(NornCall, { outcome: "refused", category: "conflict", code: "booking.overlap" })
    expect(s.model).toEqual(SchedulerState.Refused({ ...moved, reason: "The record changed, or the new time clashes with another record." }))
    s.send(SchedulerMessage.ClickedDismiss())
    expect(s.model).toEqual(SchedulerState.Idle())
    s.send(SchedulerMessage.Dropped(moved)).resolve(NornCall, { outcome: "timeout" })
    expect(s.model).toEqual(SchedulerState.Unanswered(moved))
    s.send(SchedulerMessage.ClickedRetry()).resolve(NornCall, { outcome: "pending_approval", decisionId: "dec_1" })
    expect(s.model).toEqual(SchedulerState.AwaitingApproval(moved))
    s.send(SchedulerMessage.Dropped(moved)).resolve(NornCall, { outcome: "accepted" })
    expect(s.model).toEqual(SchedulerState.Moved(moved))
  }).pipe(Effect.scoped, Effect.runSync))

test("the keyboard proposes a slot, nudges it and confirms it as the same call", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(Scheduler.logic, props)
    const picked = { eventId: meeting.id, start: meeting.start, end: meeting.end, lane: "room/1" }
    s.send(SchedulerMessage.PickedEvent(picked))
    expect(s.model).toEqual(SchedulerState.Proposing(picked))
    const next = nudge("resource", picked, { key: "ArrowRight", shift: false }, ["room/1", "room/2"])
    expect(next).toEqual({ start: nine + HOUR / 2, end: nine + 1.5 * HOUR, lane: "room/1" })
    if (next === null) return
    s.send(SchedulerMessage.Nudged(next))
    s.send(SchedulerMessage.Cancelled())
    expect(s.model).toEqual(SchedulerState.Idle())
    s.send(SchedulerMessage.PickedEvent(picked)).send(SchedulerMessage.Nudged(next)).send(SchedulerMessage.Confirmed()).keepPending(NornCall)
    expect(s.pending.map((run) => run.command.args)).toEqual([callOf(next.start, next.end)])
    s.resolve(NornCall, { outcome: "accepted" })
  }).pipe(Effect.scoped, Effect.runSync))

test("only an action that writes the times of this type, and needs nothing else, moves records", () => {
  const summary = (actionId: string, required: readonly string[], properties: readonly string[], extra: object = {}) => ({
    actionId,
    title: actionId,
    objectKind: "venues.RoomReservation",
    objectIdField: "id",
    effect: "upsert_input_object",
    inputSchema: { required, properties: Object.fromEntries(properties.map((name) => [name, { type: "string" }])) },
    inputLinks: [{ field: "room", objectKind: "venues.Room" }],
    ...extra,
  })
  const book = summary("venues.reservation.reserve", ["id", "label", "room", "starts_at", "ends_at"], ["id", "label", "room", "starts_at", "ends_at"])
  const cancel = summary("venues.reservation.cancel", ["id"], ["id"], { effect: "fire_transition" })
  const move = summary("venues.reservation.reschedule", ["id", "starts_at", "ends_at"], ["id", "starts_at", "ends_at", "room", "timezone"])
  expect(rescheduleActionOf([book, cancel], "venues.RoomReservation")).toBeNull()
  expect(rescheduleActionOf([book, cancel, move, { broken: true }], "venues.RoomReservation")).toEqual({
    actionId: "venues.reservation.reschedule",
    title: "venues.reservation.reschedule",
    idField: "id",
    laneFields: [{ field: "room", objectKind: "venues.Room" }],
    timezone: true,
  })
  expect(rescheduleActionOf([move], "facilities.EquipmentBooking")).toBeNull()
})

test("events that share time sit side by side in a day", () => {
  const day = new Date(2026, 11, 2).getTime()
  const at = (id: string, from: number, to: number): CalendarEvent => ({ ...meeting, id, start: day + from * HOUR, end: day + to * HOUR })
  const placed = placeInDay([at("a", 9, 11), at("b", 10, 12), at("c", 13, 14), at("d", 0, 30)], day)
  expect(placed.map(({ event, column, columns }) => `${event.id}:${column}/${columns}`)).toEqual(["a:0/2", "b:1/2", "c:0/1"])
})

test("the calendar reads only the records in view and follows the navigation", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(RecordsCalendarNoDeps, { scope, objectType: "venues.RoomReservation", filter: [{ property: "label", op: "prefix", value: "B" }] })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: [] })).loaded("action", null)
    const records = () => s.queryInfo.find(({ name }) => name === "records")?.args
    expect(records()).toBeUndefined()
    s.subscription("clock", RecordsCalendarMessage.Ticked({ now: nine }))
    const week = rangeOf("week", nine)
    expect(records()).toEqual({ scope, objectType: "venues.RoomReservation", start: week.start, end: week.end, filter: [{ property: "label", op: "prefix", value: "B" }] })
    s.loaded("records", { records: [] })
    s.send(RecordsCalendarMessage.ClickedNext())
    expect(records()).toMatchObject({ start: addDays(week.start, 7), end: addDays(week.end, 7) })
    s.loaded("records", { records: [] })
    s.send(RecordsCalendarMessage.PickedView({ view: "month" }))
    expect(records()).toMatchObject(rangeOf("month", addDays(nine, 7)))
    s.loaded("records", { records: [] })
  }).pipe(Effect.scoped, Effect.runSync))
