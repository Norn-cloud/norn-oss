import { Agg, E, Norn, T, type ObjectView } from "../src/v2/index.ts"
import { actionCaller, objectDecoder, viewQuery, type ViewKey } from "../src/client/index.ts"
import type { Refusal } from "../src/client/index.ts"

const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.read" })
const Ticket = Norn.object(desk, {
  name: "Ticket",
  properties: { subject_n: T.text({ maxBytes: 48 }), amount_n: T.decimal({ scale: 2, lo: "0", hi: "10.00" }), due_n: T.date(), tone_n: T.enum(["calm_n", "loud_n"]) },
  lifecycle: { states: ["open_n", "done_n"], initial: "open_n", endings: { done_n: "completed" } },
  titleProperty: "subject_n", summaryColumns: ["amount_n"], fields: { tone_n: { label: "Tone" } },
})
const Urgent = Norn.object(desk, { name: "Urgent", extends: Ticket, properties: { extra_n: T.text({ maxBytes: 8 }) }, titleProperty: "extra_n" })
const Note = Norn.object(desk, { name: "Note", properties: { body_n: T.text({ maxBytes: 8 }) }, links: { about_n: T.link(Ticket, "one") } })
declare const urgent: ObjectView<typeof Urgent>
void [urgent.extra_n, urgent.subject_n, urgent.status === "done_n", urgent.tone_n === "loud_n"]

void Norn.view(desk, { id: "score", from: Ticket, select: { total_n: Agg.sum("amount_n") }, titleProperty: "total_n", summaryColumns: ["total_n"], fields: { total_n: { label: "Total" } } })

const locked = Norn.refusal(desk, { code: "locked", payload: { days_n: T.int({ lo: 0, hi: 3 }) } })
const later = Norn.action(desk, { id: "later", pins: { held_n: Ticket }, decide: ({ held_n }) => ({ write: { held_n: { subject_n: held_n.subject_n } } }) })
void Norn.action(desk, {
  id: "open", pins: { base_n: Ticket }, produces: { made_n: Ticket, note_n: Note }, input: { label: T.text({ maxBytes: 8 }) }, refusal: [locked],
  timers: [{ id: "later", at: { kind: "nextLocalDayStart", binding: "made_n", property: "due_n" }, action: later }],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.base_n.amount_n > E.dec("1.00"), locked, { days_n: 1 })],
    write: { made_n: { subject_n: ctx.base_n.subject_n, tone_n: "calm_n", due_n: ctx.base_n.due_n, status: "open_n" }, note_n: { body_n: ctx.input.label, about_n: ctx.made_n } },
  }),
})

type Row = { readonly region_n: string; readonly count: number }
void viewQuery<Row>("desk.regions", { region: { kind: "text", maxBytes: 8 } }, 1, 1)
void ({ region_n: "west" } satisfies ViewKey<Row>)
void objectDecoder<Row>("desk.Region", {}).decode
type Refused = { readonly code: "desk.locked_n"; readonly payload: { readonly level_n: "low_n" | "high_n" } } | { readonly code: "desk.closed_n" }
const call = actionCaller<{ readonly input: { readonly value: string } }, unknown, "desk.open", Refused>("desk.open", {}, {})
declare const raw: Refusal
const refused = call.refused(raw)
const projected = call.projectRefusal(raw)
void [refused?.code === "desk.closed_n", projected?.code === "desk.closed_n"]
void (refused?.code === "desk.locked_n" && refused.payload.level_n === "low_n")
void (projected?.code === "desk.locked_n" && projected.payload?.level_n === "high_n")
