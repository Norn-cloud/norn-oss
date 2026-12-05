import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Calendar, ChartLine, Clock, Cpu, Database, Filter, GitCommitHorizontal, Rows3, Split } from "lucide"

import { Scope } from "#domain/Account"
import {
  Answer,
  Declarations,
  Question,
  Refusal,
  breakOuts,
  buckets,
  chartEmpty,
  chartFrame,
  engineWords,
  exactly,
  figure,
  headlineOf,
  knownAfter,
  questionHeadline,
  questionPeriod,
  questionScope,
  shortLabel,
  shown,
  watermarkWords,
  type Bucket,
  type TraceRead,
} from "#domain/Answer"
import { plural, stamp } from "#domain/Format"
import { RefreshAnswers, TraceQuestion, GetCellQuestionCatalog, type CellQuestionCatalog } from "#queries/Questions"
import { Badge, Button, Chart, Drawer, EmptyState, Icon, Menu, Meter, Panel, Skeleton } from "#ui"
import { conceptTitle, systemName } from "../../../lib/catalog.ts"
import { AppRoute } from "../../routes.ts"
import { ContributionList, ContributionTable, Exact, MemberTable, OriginChips, RefusedNote } from "./AnswerParts.ts"
import { DrillAnswer } from "./DrillAnswer.ts"

export const AnswerViewProps = Schema.Struct({
  scope: Schema.NullOr(Scope),
  question: Question,
  answer: Answer,
  declarations: Declarations,
  title: Schema.NullOr(Schema.String),
  unit: Schema.NullOr(Schema.String),
  heading: Schema.Literals(["h1", "h2", "h3", "none"]),
  link: Schema.Boolean,
  total: Schema.NullOr(Schema.Struct({ label: Schema.String, value: Schema.String })),
  origin: Schema.Literals(["live", "recorded"]),
  openBucket: Schema.NullOr(Schema.String),
  refusal: Schema.NullOr(Refusal),
})
export type AnswerViewProps = typeof AnswerViewProps.Type

export const WindowRange = Schema.Literals(["all", "8", "4", "1"])
export type WindowRange = typeof WindowRange.Type

export const AnswerViewMessage = UiSchema.TaggedEnum({
  ClickedBucket: { key: Schema.String },
  RequestedCloseRecords: {},
  ClickedEvery: {},
  ClickedSources: {},
  PickedWindow: { range: WindowRange },
  RequestedOpenDrillMenu: { key: Schema.String },
  RequestedCloseDrillMenu: {},
  PickedDrillChoice: { key: Schema.String, value: Schema.String },
  RequestedCloseDrill: {},
  ClickedAskAgain: {},
})

const LATEST = 8

const Drill = Schema.Struct({ label: Schema.String, question: Question })

interface Analysis {
  readonly named: string
  readonly rows: readonly Bucket[]
  readonly lead: ReturnType<typeof headlineOf>
  readonly grain: string | undefined
}

const analysisOf = (props: AnswerViewProps): Analysis => {
  const rows = buckets(props.question, props.declarations, props.answer)
  const named = props.title ?? questionHeadline(props.question)
  return { named, rows, lead: headlineOf(named, props.question, rows, props.answer.nowMs, props.unit), grain: props.question.groupBy?.[0]?.grain }
}

const traceArgs = (props: AnswerViewProps, bucket: string | null | undefined) =>
  props.origin === "live" && props.scope !== null && bucket !== null && bucket !== undefined
    ? { scope: props.scope, question: props.question, lineageRef: props.answer.lineageRef, bucket, knownAsOf: props.answer.knownAsOf, nowMs: props.answer.nowMs }
    : undefined

const drillsOf = (props: AnswerViewProps, catalog: CellQuestionCatalog, bucket: Bucket) => {
  const properties = catalog.objectTypes.find(({ name }) => name === props.question.objectSet)?.properties ?? []
  return bucket.suppressed ? [] : breakOuts(props.question, bucket, properties.map(({ id, type }) => ({ id, kind: type?.kind })))
}

const TraceBody = <M>(h: Html.H<M>, options: { readonly read: AsyncResult.AsyncResult<TraceRead, unknown>; readonly bucket: Bucket; readonly compact: boolean; readonly askAgain: M }) =>
  AsyncResult.match(options.read, {
    onInitial: () => h.div.attr("role", "status").class("flex flex-col gap-2 p-2").children(Skeleton(h, "h-4 w-2/3"), Skeleton(h, "h-4 w-full"), Skeleton(h, "h-4 w-5/6"), h.span.class("sr-only").children("Reading records…")),
    onFailure: () => h.p.class("text-body text-muted-foreground").children("The live records could not be read."),
    onSuccess: ({ value }) => {
      switch (value._tag) {
        case "Traced":
          return options.compact ? ContributionList(h, { contributions: value.trace.contributions, bucket: options.bucket }) : ContributionTable(h, value.trace.contributions)
        case "Moved":
          return h.div.attr("role", "status").class("flex flex-col gap-2 rounded-(--radius-well) border border-line p-3 text-body").children(
            h.p.children("The data changed since this answer. The cell committed new records, so this number may no longer be the current one and its records can't be traced as they were."),
            Button(h, { onPress: options.askAgain, size: "sm" }).children("Ask again for the current number"),
          )
        case "Refused":
          return RefusedNote(h, value.refusal)
        case "Unanswered":
          return h.p.class("text-body text-muted-foreground").children("The live records could not be read.")
      }
    },
  })

export const AnswerView = Html.component({
  name: "AnswerView",
  props: AnswerViewProps,
  model: Schema.Struct({ open: Schema.NullOr(Schema.String), every: Schema.Boolean, sources: Schema.Boolean, window: WindowRange, drillMenu: Schema.NullOr(Schema.String), drill: Schema.NullOr(Drill) }),
  message: AnswerViewMessage,
  queries: {
    trace: { query: TraceQuestion, args: ({ props, model }) => traceArgs(props, model.open) },
    leadTrace: { query: TraceQuestion, args: ({ props, model }) => (model.sources ? traceArgs(props, analysisOf(props).lead.bucket?.key) : undefined) },
    catalog: { query: GetCellQuestionCatalog, args: ({ props, model }) => (model.drillMenu !== null && props.origin === "live" && props.scope !== null ? props.scope : undefined) },
  },
}).make({
  init: ($) => ({ open: $.props.openBucket, every: false, sources: false, window: "all", drillMenu: null, drill: null }),
  update: ($, message) =>
    AnswerViewMessage.match(message, {
      ClickedBucket: ({ key }) => $.evolve({ open: key }),
      RequestedCloseRecords: () => $.evolve({ open: null }),
      ClickedEvery: () => $.evolve({ every: (every) => !every }),
      ClickedSources: () => $.evolve({ sources: true }),
      PickedWindow: ({ range }) => $.evolve({ window: range }),
      RequestedOpenDrillMenu: ({ key }) => $.evolve({ drillMenu: key }),
      RequestedCloseDrillMenu: () => $.evolve({ drillMenu: null }),
      PickedDrillChoice: ({ key, value }) => {
        if (value === "records") return $.evolve({ drillMenu: null, open: key })
        const bucket = analysisOf($.props).rows.find((row) => row.key === key)
        const catalog = $.queries.catalog
        if (bucket === undefined || !AsyncResult.isSuccess(catalog)) return $.evolve({ drillMenu: null })
        const drill = drillsOf($.props, catalog.value, bucket).find(({ property }) => property === value)
        return $.evolve({ drillMenu: null, drill: drill === undefined ? null : { label: drill.label, question: drill.question } })
      },
      RequestedCloseDrill: () => $.evolve({ drill: null }),
      ClickedAskAgain: () => $.evolve({ open: null, sources: false }).run(RefreshAnswers.make()),
    }),
  view: (h, model) => {
    const props = h.props
    const { named, rows: allRows, lead, grain } = analysisOf(props)
    const rows =
      grain === undefined || model.window === "all"
        ? allRows
        : allRows.slice(-Number(model.window))
    const answer = props.answer
    const live = props.origin === "live"
    const frame = chartFrame(rows)
    const listed = grain !== undefined && !model.every && rows.length > LATEST ? rows.slice(-LATEST) : rows
    const series = rows.length >= 2 && (grain !== undefined || (props.question.groupBy ?? []).length === 0)
    const before = grain !== undefined && lead.bucket !== undefined ? rows.at(-2) : undefined
    const counted = rows.filter(({ suppressed }) => !suppressed)
    const peak = grain !== undefined && counted.length > 1 ? counted.reduce((top, bucket) => (Number(bucket.value) > Number(top.value) ? bucket : top)) : undefined
    const scale = peak === undefined ? Math.max(0, ...counted.map(({ value }) => Number(value)).filter(Number.isFinite)) : Number(peak.value)
    const newestFirst = grain === undefined ? listed : listed.toReversed()
    const ratio = rows.some(({ totals }) => totals.length > 1)
    const engine = engineWords(answer)
    const sources = watermarkWords(answer, systemName)
    const opened = allRows.find(({ key }) => key === model.open)
    const catalog = h.queries.catalog
    const drillItems = (bucket: Bucket) => [
      { value: "records", label: `See the ${plural(bucket.members.length, "record")}` },
      ...(!live
        ? []
        : AsyncResult.isSuccess(catalog)
          ? drillsOf(props, catalog.value, bucket).map(({ property, label }) => ({ value: property, label }))
          : [{ value: "reading", label: AsyncResult.isFailure(catalog) ? "The cell names nothing to break this out by" : "Reading what the cell can break this out by…", disabled: true }]),
    ]
    const leadBucket = lead.bucket
    const period = questionPeriod(props.question)
    const filterClauses = props.question.filter ?? []
    const objectSet = props.question.objectSet
    return h.section.attr("data-answer", props.question.name).class("flex min-w-0 flex-col gap-5").children(
      h.div.class("flex flex-wrap items-center gap-2 px-1").children(
        props.heading === "none"
          ? null
          : props.heading === "h1"
            ? h.h1.class("text-title font-medium tracking-[-0.025em]").children(named)
            : props.heading === "h3"
              ? h.h3.class("text-heading font-medium").children(named)
              : h.h2.class("text-heading font-medium").children(props.link ? h.a.attr("href", AppRoute.Metric.href({ params: { name: props.question.name } })).class("underline-offset-4 hover:underline").children(named) : named),
        h.div.class("flex flex-wrap items-center gap-1.5").children(
          objectSet === null
            ? null
            : h.a
                .attr("href", AppRoute.Records.href({ params: { type: objectSet } }))
                .attr("title", questionScope(props.question))
                .class("inline-flex h-7 items-center gap-1.5 rounded-full bg-tone-blue/12 px-2.5 text-meta text-tone-blue ring-1 ring-tone-blue/25 ring-inset transition-colors hover:bg-tone-blue/18")
                .children(Icon(h, Rows3, { class: "size-3" }), conceptTitle(objectSet)),
          ...filterClauses.map((clause, index) =>
            Badge(h, "accent")
              .key(`filter:${index}`)
              .children(Icon(h, Filter, { class: "size-3" }), `${clause.path.property.replaceAll("_", " ")} ${clause.operator === "eq" ? "=" : clause.operator} ${String(clause.value ?? "")}`),
          ),
          grain !== undefined && allRows.length > 1
            ? h.label.class("inline-flex h-7 items-center gap-1.5 rounded-full border border-input bg-card px-2.5 text-meta text-foreground shadow-control").children(
                Icon(h, Calendar, { class: "size-3 text-muted-foreground" }),
                h.span.class("sr-only").children("Date range"),
                h.select
                  .attr("aria-label", "Date range")
                  .class("bg-transparent text-meta text-foreground outline-none")
                  .value(model.window)
                  .on("change", ({ value }) => {
                    const decoded = Schema.decodeUnknownOption(WindowRange)(value)
                    return AnswerViewMessage.PickedWindow({ range: decoded._tag === "Some" ? decoded.value : "all" })
                  })
                  .children(
                    h.option.attr("value", "all").children(`${period === "" ? `All ${allRows.length}` : period} (${allRows.length})`),
                    allRows.length > 8 ? h.option.attr("value", "8").children(`Last 8 ${grain}s`) : null,
                    allRows.length > 4 ? h.option.attr("value", "4").children(`Last 4 ${grain}s`) : null,
                    h.option.attr("value", "1").children(`Latest ${grain}`),
                  ),
              )
            : period === ""
              ? null
              : Badge(h, "neutral").children(Icon(h, Calendar, { class: "size-3" }), period),
          OriginChips(h, { origin: props.origin, freshness: answer.freshness }),
        ),
        props.refusal === null ? null : RefusedNote(h, props.refusal),
      ),
      h.div.attr("data-answer-lead", "").class("relative overflow-hidden rounded-(--radius-panel) border border-(--panel-border) bg-card p-5 shadow-(--panel-shadow) sm:p-7").children(
        h.span.attr("aria-hidden", "true").class("pointer-events-none absolute -end-24 -top-24 size-64 rounded-full bg-(--chart-1)/8 blur-3xl"),
        leadBucket === undefined
          ? h.p.class("max-w-[72ch] text-pretty text-muted-foreground").children(lead.sentence)
          : h.div.class("relative flex flex-wrap items-start justify-between gap-x-10 gap-y-5").children(
              h.div.class("flex min-w-0 flex-col gap-2").children(
                h.div.class("text-meta text-muted-foreground").children(lead.label, leadBucket.totals.length > 1 ? ` · ${exactly(leadBucket)} exactly` : ""),
                leadBucket.suppressed
                  ? h.span.class("block text-figure leading-none tracking-[-0.045em] text-muted-foreground").children("—")
                  : h.button
                      .attr("type", "button")
                      .attr("title", "Open the records behind this number")
                      .on("click", AnswerViewMessage.ClickedBucket({ key: leadBucket.key }))
                      .class("block rounded-md text-start text-figure leading-none tracking-[-0.045em] tabular-nums outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring")
                      .children(figure(leadBucket, props.unit)),
                h.div.class("flex flex-wrap items-center gap-2 pt-1 text-meta text-muted-foreground tabular-nums").children(
                  h.span.class("rounded-full border border-line px-2 py-0.5 text-foreground").children(plural(leadBucket.members.length, "record")),
                  before === undefined ? null : h.span.children(`${before.suppressed ? shown(before) : figure(before, props.unit)} the ${grain ?? "period"} before`),
                ),
              ),
              peak === undefined && props.total === null
                ? null
                : h.div.class("flex flex-wrap gap-x-10 gap-y-3 sm:text-end").children(
                    props.total === null ? null : h.div.children(h.div.class("text-meta text-muted-foreground").children(props.total.label), h.div.class("pt-1.5 text-heading tracking-[-0.02em] tabular-nums").children(props.total.value)),
                    peak === undefined
                      ? null
                      : h.div.children(
                          h.div.class("text-meta text-muted-foreground").children(`Peak ${grain ?? "period"}`),
                          h.div.class("pt-1.5 text-heading tracking-[-0.02em] tabular-nums").children(figure(peak, props.unit)),
                          h.div.class("text-meta text-muted-foreground").children(shortLabel(peak.label)),
                        ),
                  ),
            ),
        !series
          ? null
          : frame === undefined
            ? EmptyState(h, { icon: ChartLine, title: chartEmpty(rows) })
            : h.div.class("relative mt-6").children(
                Chart(h, {
                  key: "series",
                  props: { id: `answer-${props.question.name}`, kind: grain === undefined ? "bar" : "area", name: named, points: frame.points, scale: frame.scale, unit: frame.unit, tone: "trend", height: "lg", highlight: null },
                }),
              ),
        h.div.class("relative flex flex-wrap items-center gap-1 pt-4 text-meta text-muted-foreground tabular-nums").children(
          h.span.children([engine, `read ${stamp(answer.nowMs)}`].filter((part) => part !== undefined).join(" · ")),
          h.details.class("group").children(
            h.summary.class("cursor-pointer list-none rounded-full px-1.5 underline-offset-4 hover:text-foreground hover:underline").children("How this number was read"),
            h.dl.class("mt-2 grid max-w-md grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-2 rounded-(--radius-well) border border-line bg-popover p-3 text-body").children(
              h.dt.class("flex items-center gap-1.5 text-muted-foreground").children(Icon(h, GitCommitHorizontal, { class: "size-3.5" }), "Known after"),
              h.dd.children(knownAfter(answer)),
              h.dt.class("flex items-center gap-1.5 text-muted-foreground").children(Icon(h, Clock, { class: "size-3.5" }), "Read"),
              h.dd.children(stamp(answer.nowMs)),
              engine === undefined ? null : h.dt.class("flex items-center gap-1.5 text-muted-foreground").children(Icon(h, Cpu, { class: "size-3.5" }), "Engine"),
              engine === undefined ? null : h.dd.children(engine),
              sources.length === 0 ? null : h.dt.class("flex items-center gap-1.5 text-muted-foreground").children(Icon(h, Database, { class: "size-3.5" }), "Sources"),
              sources.length === 0 ? null : h.dd.children(sources.join(", ")),
              h.p.class("col-span-2 text-meta text-muted-foreground").children(lead.sentence),
            ),
          ),
        ),
      ),
      h.div.class("grid gap-5", live && leadBucket !== undefined && !leadBucket.suppressed && "lg:grid-cols-[minmax(0,7fr)_minmax(0,5fr)]").children(
        Panel(h, {
          title: grain === undefined ? "Every bucket" : listed.length < rows.length ? `The latest ${listed.length} ${grain}s` : `Every ${grain}`,
          icon: Rows3,
          action: rows.length === 0 ? [] : [`Select a ${grain ?? "bucket"} for its records`],
          children: [
            rows.length === 0
              ? EmptyState(h, { icon: Rows3, title: chartEmpty(rows) })
              : h.div.class("overflow-x-auto").children(
                  h.table.class("w-full text-body").children(
                    h.thead.class("border-b border-(--table-border) text-meta text-muted-foreground").children(
                      h.tr.children(
                        h.th.class("px-3 py-2 text-start font-normal").children(grain === undefined ? "Bucket" : "Period"),
                        h.th.class("px-3 py-2 text-end font-normal").children("Answer"),
                        ratio ? h.th.class("px-3 py-2 text-end font-normal max-sm:hidden").children("Exactly") : null,
                        h.th.class("px-3 py-2 text-end font-normal max-sm:hidden").children("Records"),
                        h.th.class("w-10 px-1 py-2").children(h.span.class("sr-only").children("Drill")),
                      ),
                    ),
                    h.tbody.class("divide-y divide-(--table-border)").children(
                      newestFirst.map((bucket) =>
                        h.tr.key(bucket.key).attr("data-bucket", bucket.key).class("hover:bg-well-hover").children(
                          h.td.class("px-3 py-2").children(
                            h.button.attr("type", "button").on("click", AnswerViewMessage.ClickedBucket({ key: bucket.key })).class("rounded-sm text-start underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring").children(shortLabel(bucket.label)),
                          ),
                          h.td.class("px-3 py-2 text-end tabular-nums").children(
                            h.span.class("inline-flex items-center justify-end gap-3").children(
                              bucket.suppressed || scale <= 0 ? null : Meter(h, { ratio: Number(bucket.value) / scale, lead: bucket.key === leadBucket?.key }),
                              bucket.suppressed ? h.span.class("text-muted-foreground").children(shown(bucket)) : figure(bucket, props.unit),
                            ),
                          ),
                          ratio ? h.td.class("px-3 py-2 text-end text-muted-foreground tabular-nums max-sm:hidden").children(exactly(bucket)) : null,
                          h.td.class("px-3 py-2 text-end text-muted-foreground tabular-nums max-sm:hidden").children(String(bucket.members.length)),
                          h.td.class("w-10 px-1 py-1 text-end").children(
                            Menu(h, {
                              key: `drill:${bucket.key}`,
                              label: "Drill",
                              open: model.drillMenu === bucket.key,
                              items: drillItems(bucket),
                              onRequestOpen: AnswerViewMessage.RequestedOpenDrillMenu({ key: bucket.key }),
                              onRequestClose: AnswerViewMessage.RequestedCloseDrillMenu(),
                              onPick: (value) => AnswerViewMessage.PickedDrillChoice({ key: bucket.key, value }),
                            }),
                          ),
                        ),
                      ),
                    ),
                  ),
                  grain === undefined || rows.length <= LATEST
                    ? null
                    : h.div.class("border-t border-line px-3 py-1.5").children(Button(h, { onPress: AnswerViewMessage.ClickedEvery(), variant: "ghost", size: "sm" }).children(model.every ? `Show the latest ${LATEST}` : `Show all ${rows.length} ${grain}s`)),
                ),
          ],
        }),
        !live || leadBucket === undefined || leadBucket.suppressed
          ? null
          : Panel(h, {
              title: `Where ${figure(leadBucket, props.unit)} comes from`,
              icon: Split,
              children: [
                h.div.class("px-1.5").children(
                  model.sources
                    ? TraceBody(h, { read: h.queries.leadTrace, bucket: leadBucket, compact: true, askAgain: AnswerViewMessage.ClickedAskAgain() })
                    : h.div.class("flex flex-wrap items-center justify-between gap-3 px-2 py-3 text-meta text-muted-foreground").children(
                        h.span.children(`${plural(leadBucket.members.length, "record")}, added up exactly.`),
                        Button(h, { onPress: AnswerViewMessage.ClickedSources(), size: "sm" }).children(leadBucket.members.length === 1 ? "See the record" : `See the ${leadBucket.members.length.toLocaleString("en")} records`),
                      ),
                ),
              ],
            }),
      ),
      Drawer(h, {
        key: "records",
        open: opened !== undefined,
        title: opened?.label ?? "Records",
        onRequestOpen: AnswerViewMessage.RequestedCloseRecords(),
        onRequestClose: AnswerViewMessage.RequestedCloseRecords(),
        children: [
          opened === undefined
            ? null
            : h.div.class("flex flex-col gap-3").children(
                h.p.class("text-body").children(Exact(h, opened)),
                h.p.class("text-body text-muted-foreground").children(`The ${plural(opened.members.length, "record")} the server added up, exactly as it counted them.`),
                live
                  ? TraceBody(h, { read: h.queries.trace, bucket: opened, compact: false, askAgain: AnswerViewMessage.ClickedAskAgain() })
                  : h.div.class("flex flex-col gap-3").children(MemberTable(h, opened), h.p.class("text-meta text-muted-foreground").children("The cell traces a number only when it answers it live; open a record for where it came from.")),
              ),
        ],
      }),
      Drawer(h, {
        key: "drill",
        open: model.drill !== null,
        title: model.drill === null ? named : `${named}, ${model.drill.label.charAt(0).toLowerCase()}${model.drill.label.slice(1)}`,
        description: "A question derived from this answer, answered by the cell.",
        onRequestOpen: AnswerViewMessage.RequestedCloseDrill(),
        onRequestClose: AnswerViewMessage.RequestedCloseDrill(),
        children: [
          model.drill === null || props.scope === null
            ? null
            : DrillAnswer(h, { key: model.drill.question.name + JSON.stringify(model.drill.question.window), props: { scope: props.scope, question: model.drill.question, title: named, unit: props.unit, declarations: props.declarations } }),
        ],
      }),
    )
  },
})

export const answerProps = (options: {
  readonly scope: Scope | null
  readonly question: Question
  readonly answer: Answer
  readonly declarations: Declarations
  readonly origin: "live" | "recorded"
  readonly title?: string
  readonly unit?: string | null
  readonly heading?: AnswerViewProps["heading"]
  readonly link?: boolean
  readonly total?: { readonly label: string; readonly value: string } | null
  readonly openBucket?: string | null
  readonly refusal?: Refusal | null
}): AnswerViewProps => ({
  scope: options.scope,
  question: options.question,
  answer: options.answer,
  declarations: options.declarations,
  title: options.title ?? null,
  unit: options.unit ?? null,
  heading: options.heading ?? "h2",
  link: options.link ?? false,
  total: options.total ?? null,
  origin: options.origin,
  openBucket: options.openBucket ?? null,
  refusal: options.refusal ?? null,
})
