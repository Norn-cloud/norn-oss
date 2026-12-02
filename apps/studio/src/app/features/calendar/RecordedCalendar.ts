import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"

import { ObjectRecord, recordName } from "#domain/Records"

export const RecordsCalendarEvents = UiSchema.TaggedEnum({
  OpenedRecord: { id: Schema.String },
})

const RecordsCalendarMessage = UiSchema.TaggedEnum({ ClickedRecord: { id: Schema.String } })

export const RecordsCalendar = Html.component({
  name: "RecordsCalendar",
  props: Schema.Struct({ title: Schema.String, records: Schema.Array(ObjectRecord), start: Schema.Number, end: Schema.Number, loading: Schema.Boolean }),
  model: Schema.Struct({}),
  message: RecordsCalendarMessage,
  events: RecordsCalendarEvents,
}).make({
  init: () => ({}),
  update: ($, message) => $.emit(RecordsCalendarEvents.OpenedRecord({ id: message.id })),
  view: (h) =>
    h.section.attr("aria-label", `${h.props.title} calendar`).attr("data-slot", "records-calendar").class("flex flex-col gap-1 rounded-(--radius-panel) border border-(--panel-border) bg-card p-3").children(
      h.props.loading ? h.p.attr("role", "status").class("text-body text-muted-foreground").children("Reading the records in view…") : null,
      h.props.records.map((record) =>
        h.button.key(record.id).attr("type", "button").class("text-start text-body underline-offset-4 hover:underline").on("click", RecordsCalendarMessage.ClickedRecord({ id: record.id })).children(recordName(record)),
      ),
    ),
})
