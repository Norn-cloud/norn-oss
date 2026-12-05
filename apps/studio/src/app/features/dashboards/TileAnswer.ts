import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ChartArea, ChartColumn, ChartLine, ChartPie, Hash, Maximize2, Table2 } from "lucide"

import { Scope } from "#domain/Account"
import { Declarations, FRESHNESS, buckets, chartEmpty, chartFrame, exactly, figure, pieSlices, shortLabel, shown, type Bucket } from "#domain/Answer"
import { Tile, TileView, questionOf, viewKey } from "#domain/Dashboard"
import { plural } from "#domain/Format"
import { EvaluateQuestion } from "#queries/Questions"
import { Button, Chart, Donut, Drawer, EmptyState, Icon, Meter, ReadWaiting, StatusChip, type IconData } from "#ui"
import { NoAnswer } from "../answers/AnswerParts.ts"
import { AnswerView, answerProps } from "../answers/AnswerView.ts"

const ICONS: Readonly<Record<string, IconData>> = { number: Hash, table: Table2, "chart:line": ChartLine, "chart:area": ChartArea, "chart:bar": ChartColumn, "chart:pie": ChartPie }

export const viewIcon = (view: TileView): IconData => ICONS[viewKey(view)] ?? ChartLine

export const TileAnswerMessage = UiSchema.TaggedEnum({
  ClickedDetails: {},
  ClickedFigure: { key: Schema.String },
  RequestedCloseDetails: {},
})
type Message = typeof TileAnswerMessage.Type

const Rows = (h: Html.H<Message>, rows: readonly Bucket[]) => {
  const top = Math.max(0, ...rows.filter(({ suppressed }) => !suppressed).map(({ value }) => Number(value)).filter(Number.isFinite))
  return h.div.class("overflow-x-auto").children(
    h.table.class("w-full text-body").children(
      h.thead.class("border-b border-(--table-border) text-meta text-muted-foreground").children(
        h.tr.children(h.th.class("px-3 py-2 text-start font-normal").children("Bucket"), h.th.class("px-3 py-2 text-end font-normal").children("Answer"), h.th.class("px-3 py-2 text-end font-normal max-sm:hidden").children("Records")),
      ),
      h.tbody.class("divide-y divide-(--table-border)").children(
        rows.map((bucket) =>
          h.tr.key(bucket.key).children(
            h.td.class("px-3 py-2").children(shortLabel(bucket.label)),
            h.td.class("px-3 py-2 text-end tabular-nums").children(
              h.span.class("inline-flex items-center gap-3").children(
                bucket.suppressed || top <= 0 ? null : Meter(h, { ratio: Number(bucket.value) / top }),
                bucket.suppressed ? h.span.class("text-muted-foreground").children(shown(bucket)) : h.button.attr("type", "button").on("click", TileAnswerMessage.ClickedFigure({ key: bucket.key })).class("underline-offset-4 hover:underline").children(shown(bucket)),
              ),
            ),
            h.td.class("px-3 py-2 text-end tabular-nums max-sm:hidden").children(String(bucket.members.length)),
          ),
        ),
      ),
    ),
  )
}

const Drawn = (h: Html.H<Message>, options: { readonly id: string; readonly view: TileView; readonly rows: readonly Bucket[]; readonly name: string }) => {
  const { view, rows, name } = options
  if (rows.length === 0) return EmptyState(h, { icon: viewIcon(view), title: chartEmpty(rows) })
  if (view.kind === "table") return Rows(h, rows)
  if (view.kind === "number") {
    const [only] = rows
    if (only === undefined || rows.length > 1) return Rows(h, rows)
    return h.div.attr("data-view", "number").class("px-4 py-5").children(
      only.suppressed
        ? h.div.class("text-figure leading-none text-muted-foreground").children(shown(only))
        : h.button.attr("type", "button").on("click", TileAnswerMessage.ClickedFigure({ key: only.key })).class("block text-start text-figure leading-none tracking-[-0.03em] tabular-nums outline-none focus-visible:outline-2 focus-visible:outline-ring").children(figure(only)),
      h.div.class("pt-2 text-meta text-muted-foreground tabular-nums").children(only.suppressed ? "" : only.totals.length > 1 ? `${exactly(only)} exactly · ` : "", plural(only.members.length, "record")),
    )
  }
  if (view.chart === "pie") {
    const slices = pieSlices(rows)
    return typeof slices === "string" ? h.div.class("flex flex-col gap-2").children(h.p.attr("role", "status").class("px-2 text-meta text-muted-foreground").children(slices), Rows(h, rows)) : Donut(h, { label: name, slices })
  }
  const frame = chartFrame(rows)
  return frame === undefined
    ? EmptyState(h, { icon: viewIcon(view), title: chartEmpty(rows) })
    : h.div.attr("data-view", view.chart ?? "line").children(
        Chart(h, { key: "chart", props: { id: options.id, kind: view.chart === "bar" ? "bar" : view.chart === "area" ? "area" : "line", name, points: frame.points, scale: frame.scale, unit: frame.unit, tone: "trend", height: "md", highlight: null } }),
      )
}

export const TileAnswer = Html.component({
  name: "TileAnswer",
  props: Schema.Struct({ scope: Scope, tile: Tile, declarations: Declarations }),
  model: Schema.Struct({ details: Schema.Boolean, tracing: Schema.NullOr(Schema.String) }),
  message: TileAnswerMessage,
  queries: {
    evaluation: {
      query: EvaluateQuestion,
      args: ({ props }) => Option.match(questionOf(props.tile), { onNone: () => undefined, onSome: (question) => ({ scope: props.scope, question }) }),
    },
  },
}).make({
  init: () => ({ details: false, tracing: null }),
  update: ($, message) =>
    TileAnswerMessage.match(message, {
      ClickedDetails: () => $.evolve({ details: true, tracing: null }),
      ClickedFigure: ({ key }) => $.evolve({ details: true, tracing: key }),
      RequestedCloseDetails: () => $.evolve({ details: false, tracing: null }),
    }),
  view: (h, model) => {
    const tile = h.props.tile
    const question = questionOf(tile)
    if (Option.isNone(question)) return h.p.attr("role", "status").class("px-2 py-6 text-center text-meta text-muted-foreground").children("This tile's question is not one Studio can read.")
    return h.div.attr("data-tile", tile.id).class("flex flex-col gap-1.5").children(
      AsyncResult.match(h.queries.evaluation, {
        onInitial: () => ReadWaiting(h, `Reading ${tile.title}`, "lines"),
        onFailure: () => h.p.attr("role", "alert").class("text-body text-destructive-text").children("The cell did not answer."),
        onSuccess: ({ value: evaluation }) => {
          if (evaluation._tag !== "Answered") return h.div.class("px-2 pt-3").children(NoAnswer(h, evaluation))
          const rows = buckets(question.value, h.props.declarations, evaluation.answer)
          const freshness = FRESHNESS[evaluation.answer.freshness]
          return h.div.class("flex flex-col gap-1.5").children(
            h.div.class("px-2 pt-3 pb-1").children(Drawn(h, { id: tile.id, view: tile.view, rows, name: tile.title })),
            h.div.class("flex items-center gap-2 px-3 pb-2").children(
              StatusChip(h, freshness.current ? "success" : "warning").attr("title", freshness.meaning).children(freshness.label),
              h.span.class("ms-auto").children(Button(h, { onPress: TileAnswerMessage.ClickedDetails(), variant: "ghost", size: "sm" }).children(Icon(h, Maximize2), "Details")),
            ),
            Drawer(h, {
              key: "details",
              open: model.details,
              title: tile.title,
              description: "Every bucket the cell answered, and the records behind each one.",
              onRequestOpen: TileAnswerMessage.ClickedDetails(),
              onRequestClose: TileAnswerMessage.RequestedCloseDetails(),
              children: [
                model.details
                  ? AnswerView(h, {
                      key: model.tracing ?? "all",
                      props: answerProps({ scope: h.props.scope, question: question.value, answer: evaluation.answer, declarations: h.props.declarations, origin: "live", title: tile.title, heading: "h3", openBucket: model.tracing }),
                    })
                  : null,
              ],
            }),
          )
        },
      }),
    )
  },
})
