import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { Clock3 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { byCommit, resolveAsOf, utcWhen, valueText, type ObjectHistory } from "#domain/Evidence"
import { GetHistory, RetryEvidence } from "#queries/Evidence"
import { Button, Panel, ReadView } from "#ui"

export const TimeTravelMessage = UiSchema.TaggedEnum({
  MovedScrubber: { commit: Schema.Number },
  ClickedLatest: {},
  ClickedRetry: {},
})

const Scrubber = <M>(h: Html.H<M>, history: ObjectHistory, asOf: number | null, move: (commit: number) => M, latest: M) => {
  const versions = byCommit(history)
  const resolved = resolveAsOf(versions, asOf)
  if (resolved === null || versions.length < 2) return [h.p.class("text-meta text-muted-foreground").children("This record has one version, so there is nothing to travel through.")]
  const { chosen } = resolved
  const at = versions.indexOf(chosen)
  const values = chosen.values ?? null
  return [
    h.div.class("flex flex-col gap-2").children(
      h.label.class("flex flex-col gap-1.5").children(
        h.span.class("text-meta text-muted-foreground").children("As known after"),
        h.input
          .attr("type", "range")
          .attr("min", "0")
          .attr("max", String(versions.length - 1))
          .attr("step", "1")
          .attr("aria-valuetext", `commit ${chosen.commit} · version ${chosen.version}`)
          .prop("value", String(at))
          .class("w-full accent-foreground")
          .on("input", ({ value }) => move(versions[Number(value)]?.commit ?? chosen.commit)),
      ),
      h.p.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
        `Version ${chosen.version}, written by commit ${chosen.commit} at ${utcWhen(chosen.logicalTime)}, as the cell stores it.`,
        resolved.latest ? null : Button(h, { onPress: latest, size: "xs", variant: "ghost" }).children("Latest"),
      ),
      resolved.dropped === null ? null : h.p.attr("role", "status").class("text-meta text-muted-foreground").children(`Commit ${resolved.dropped} is no longer among the versions the cell lists, so this shows the latest.`),
    ),
    h.div.attr("data-version", String(chosen.version)).class("border-t border-line pt-2").children(
      values === null
        ? h.p.class("text-body text-muted-foreground").children("This version is a tombstone: the cell stores no values for it.")
        : h.dl.class("grid grid-cols-[minmax(7rem,auto)_minmax(0,1fr)] gap-x-4 gap-y-1 text-body").children(
            Object.entries(values).flatMap(([property, value]) => [
              h.dt.key(`${property}:name`).class("text-muted-foreground").children(property.replaceAll("_", " ")),
              h.dd.key(`${property}:value`).class("font-mono break-words").children(valueText(value)),
            ]),
          ),
    ),
  ]
}

export const TimeTravelNoDeps = Html.component({
  name: "TimeTravel",
  props: Schema.Struct({ scope: Scope, objectType: Schema.String, objectId: Schema.String }),
  model: Schema.Struct({ asOf: Schema.NullOr(Schema.Number) }),
  message: TimeTravelMessage,
  queries: {
    history: { query: GetHistory, args: ({ props }) => ({ scope: props.scope, objectType: props.objectType, objectId: props.objectId }) },
  },
}).make({
  init: () => ({ asOf: null }),
  update: ($, message) =>
    TimeTravelMessage.match(message, {
      MovedScrubber: ({ commit }) => $.evolve({ asOf: commit }),
      ClickedLatest: () => $.evolve({ asOf: null }),
      ClickedRetry: () => $.run(RetryEvidence.make()),
    }),
  view: (h, model) =>
    Panel(h, {
      title: "Time travel",
      icon: Clock3,
      children: [
        h.div.class("flex flex-col gap-3 p-3").children(
          ReadView(h, h.queries.history, {
            label: "Reading the versions",
            onRetry: TimeTravelMessage.ClickedRetry(),
            describe: (error) => (error._tag === "NotServed" ? "This cell does not serve record history yet." : cellErrorWords(error)),
            success: (history) => Scrubber(h, history, model.asOf, (commit) => TimeTravelMessage.MovedScrubber({ commit }), TimeTravelMessage.ClickedLatest()),
          }),
        ),
      ],
    }),
})

export const TimeTravel = TimeTravelNoDeps.pipe(Component.provide([GetHistory.layer, RetryEvidence.layer]))
