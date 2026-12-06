import { Command, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Cause, Clock, Effect, Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowDown, ArrowUp, ChartLine, Copy, Play, Plus, Redo2, Trash2, Undo2 } from "lucide"

import { Scope } from "#domain/Account"
import { Question } from "#domain/Answer"
import { cellErrorWords } from "#domain/Cell"
import { duplicate, edit, historyOf, move, redo, remove, replace, undo, type History } from "#domain/Editing"
import { recentWindow } from "#domain/Metrics"
import {
  Draft,
  OPERATOR_WORDS,
  QuestionCatalog,
  buildQuestion,
  declarationsOf,
  fieldOf,
  fieldText,
  initialDraft,
  issuesOf,
  measureText,
  titleOf,
  verdictFindings,
  type DraftCondition,
} from "#domain/Question"
import { GetMetrics } from "#queries/Metrics"
import { CheckQuestion, CheckerServed, RefreshAnswers } from "#queries/Questions"
import { Button, EmptyState, Icon, IconButton, NativeSelect, Panel, ReadFailed, ReadWaiting, TextInput } from "#ui"
import { Admitted, IssueList } from "../answers/AnswerParts.ts"
import { AskedAnswer, UnitGroups } from "../answers/AskedAnswer.ts"

export const QuestionBuilderMessage = UiSchema.TaggedEnum({
  CompletedReadClock: { nowMs: Schema.Number },
  UpdatedTitle: { value: Schema.String },
  ChangedMeasure: { index: Schema.Number, value: Schema.String },
  ClickedAddMeasure: {},
  ClickedMoveMeasure: { index: Schema.Number, to: Schema.Number },
  ClickedDuplicateMeasure: { index: Schema.Number },
  ClickedRemoveMeasure: { index: Schema.Number },
  ChangedBy: { value: Schema.String },
  ChangedGrain: { value: Schema.String },
  ChangedFilter: { index: Schema.Number, part: Schema.Literals(["property", "operator", "value"]), value: Schema.String },
  ClickedAddFilter: {},
  ClickedMoveFilter: { index: Schema.Number, to: Schema.Number },
  ClickedDuplicateFilter: { index: Schema.Number },
  ClickedRemoveFilter: { index: Schema.Number },
  UpdatedStart: { value: Schema.String },
  UpdatedEnd: { value: Schema.String },
  SubmittedRun: {},
  ClickedUndo: {},
  ClickedRedo: {},
  ClickedUse: {},
  ClickedRetryCheck: {},
})
type Message = typeof QuestionBuilderMessage.Type

export const QuestionBuilderEvents = UiSchema.TaggedEnum({ Used: { question: Question, title: Schema.String } })

const ReadClock = Command.make("ReadClock", {}, () => Clock.currentTimeMillis.pipe(Effect.map((nowMs) => QuestionBuilderMessage.CompletedReadClock({ nowMs }))))

const DraftHistory = Schema.Struct({ past: Schema.Array(Draft), present: Draft, future: Schema.Array(Draft) })

const EMPTY: Draft = { title: "", measures: [], by: "", grain: "week", filters: [], start: "", end: "" }

const same = (left: Draft | null, right: Draft): boolean => left !== null && JSON.stringify(left) === JSON.stringify(right)

const partitionOf = (metrics: AsyncResult.AsyncResult<{ readonly metrics: readonly { readonly name: string; readonly unitPartition?: readonly string[] }[] }, unknown>, question: Question): readonly string[] => {
  if (!AsyncResult.isSuccess(metrics)) return []
  const partitions = question.aggregate.map(({ metric }) => metrics.value.metrics.find(({ name }) => name === metric)?.unitPartition ?? [])
  const [first = []] = partitions
  return partitions.every((partition) => partition.length === first.length && partition.every((property, index) => property === first[index])) ? first : []
}

const RowActions = (h: Html.H<Message>, options: { readonly index: number; readonly count: number; readonly label: string; readonly move: (to: number) => Message; readonly copy: Message; readonly drop: Message }) =>
  h.div.class("flex items-center").children(
    IconButton(h, { icon: ArrowUp, label: `Move ${options.label} up`, onPress: options.move(options.index - 1), size: "sm", disabled: options.index === 0 }),
    IconButton(h, { icon: ArrowDown, label: `Move ${options.label} down`, onPress: options.move(options.index + 1), size: "sm", disabled: options.index === options.count - 1 }),
    IconButton(h, { icon: Copy, label: `Duplicate ${options.label}`, onPress: options.copy, size: "sm" }),
    IconButton(h, { icon: Trash2, label: `Remove ${options.label}`, onPress: options.drop, size: "sm" }),
  )

export const QuestionBuilder = Html.component({
  name: "QuestionBuilder",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), catalog: QuestionCatalog, initial: Schema.NullOr(Draft), unsupported: Schema.NullOr(Schema.String), usable: Schema.Boolean }),
  model: Schema.Struct({ history: DraftHistory, ran: Schema.NullOr(Draft) }),
  message: QuestionBuilderMessage,
  events: QuestionBuilderEvents,
  queries: {
    served: { query: CheckerServed, args: () => ({}) },
    check: { query: CheckQuestion, args: ({ props, model }) => (model.ran === null ? undefined : { scope: props.scope, question: buildQuestion(model.ran, props.catalog) }) },
    metrics: { query: GetMetrics, args: ({ props }) => props.scope ?? undefined },
  },
}).make({
  init: ($) => ($.props.initial === null ? $.set({ history: historyOf(EMPTY), ran: null }).run(ReadClock.make({})) : $.set({ history: historyOf($.props.initial), ran: null })),
  update: ($, message) => {
    const draft = $.model.history.present
    const change = (next: Draft) => $.evolve({ history: (history: History<Draft>) => edit(history, next) })
    const filters = (next: readonly DraftCondition[]) => change({ ...draft, filters: next })
    const measures = (next: readonly string[]) => change({ ...draft, measures: next })
    const catalog = $.props.catalog
    return QuestionBuilderMessage.match(message, {
      CompletedReadClock: ({ nowMs }) => $.evolve({ history: historyOf(initialDraft(catalog, recentWindow(nowMs))) }),
      UpdatedTitle: ({ value }) => change({ ...draft, title: value }),
      ChangedMeasure: ({ index, value }) => measures(replace(draft.measures, index, value)),
      ClickedAddMeasure: () => measures([...draft.measures, catalog.metrics[0]?.name ?? ""]),
      ClickedMoveMeasure: ({ index, to }) => measures(move(draft.measures, index, to)),
      ClickedDuplicateMeasure: ({ index }) => measures(duplicate(draft.measures, index)),
      ClickedRemoveMeasure: ({ index }) => measures(remove(draft.measures, index)),
      ChangedBy: ({ value }) => change({ ...draft, by: value }),
      ChangedGrain: ({ value }) => change({ ...draft, grain: value }),
      ChangedFilter: ({ index, part, value }) => filters(draft.filters.map((filter, at) => (at === index ? { ...filter, [part]: value } : filter))),
      ClickedAddFilter: () =>
        filters([...draft.filters, { property: catalog.properties.find(({ kind }) => kind === "text")?.name ?? catalog.properties[0]?.name ?? "", operator: catalog.operators[0] ?? "eq", value: "" }]),
      ClickedMoveFilter: ({ index, to }) => filters(move(draft.filters, index, to)),
      ClickedDuplicateFilter: ({ index }) => filters(duplicate(draft.filters, index)),
      ClickedRemoveFilter: ({ index }) => filters(remove(draft.filters, index)),
      UpdatedStart: ({ value }) => change({ ...draft, start: value }),
      UpdatedEnd: ({ value }) => change({ ...draft, end: value }),
      SubmittedRun: () => (AsyncResult.isSuccess($.queries.served) && !$.queries.served.value ? $.model : $.evolve({ ran: draft })),
      ClickedUndo: () => $.evolve({ history: undo }),
      ClickedRedo: () => $.evolve({ history: redo }),
      ClickedRetryCheck: () => $.run(RefreshAnswers.make()),
      ClickedUse: () => {
        const check = $.queries.check
        const ran = $.model.ran
        if (ran === null || !same(ran, draft) || !AsyncResult.isSuccess(check) || !check.value.admitted || $.props.unsupported !== null) return $.model
        return $.emit(QuestionBuilderEvents.Used({ question: buildQuestion(ran, catalog), title: ran.title }))
      },
    })
  },
  view: (h, model) => {
    const props = h.props
    const catalog = props.catalog
    const draft = model.history.present
    const served = h.queries.served
    const unserved = AsyncResult.isSuccess(served) && !served.value
    const check = h.queries.check
    const current = same(model.ran, draft)
    const verdict = current && AsyncResult.isSuccess(check) ? check.value : undefined
    const issues = verdict === undefined || verdict.admitted ? [] : issuesOf(verdictFindings(verdict), fieldOf)
    const invalid = (field: string) => issues.some((issue) => issue.field === field)
    const property = catalog.properties.find(({ name }) => name === draft.by)
    const propertyOptions = catalog.properties.map(({ name }) => ({ value: name, label: fieldText(name) }))
    const metricOptions = catalog.metrics.map((metric) => ({ value: metric.name, label: measureText(metric) }))
    const record = (catalog.objectSet?.split(".").pop() ?? "record").replaceAll("_", " ").toLowerCase()
    const send = QuestionBuilderMessage
    if (catalog.metrics.length === 0) return h.div.class("rounded-(--radius-well) border border-line bg-card").children(EmptyState(h, { icon: ChartLine, title: "Nothing to measure yet", description: "This world declares no measures yet, so there is nothing to build a question from." }))
    const ran = model.ran
    const question = ran === null ? undefined : buildQuestion(ran, catalog)
    const sources = question === undefined ? [] : partitionOf(h.queries.metrics, question)
    return h.div.attr("data-builder", "").class("grid gap-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]").children(
      Panel(h, {
        title: "Question",
        icon: ChartLine,
        action: [
          h.div.class("flex items-center gap-1").children(
            IconButton(h, { icon: Undo2, label: "Undo", onPress: send.ClickedUndo(), size: "sm", disabled: model.history.past.length === 0 }),
            IconButton(h, { icon: Redo2, label: "Redo", onPress: send.ClickedRedo(), size: "sm", disabled: model.history.future.length === 0 }),
          ),
        ],
        children: [
          h.form.attr("novalidate", "").on("submit", send.SubmittedRun()).class("grid gap-4 p-4").children(
            unserved ? h.p.attr("role", "status").class("rounded-(--radius-well) border border-destructive/30 bg-destructive/5 p-3 text-body").children("The question checker isn't served here.") : null,
            TextInput(h, { label: "Name", field: "title", value: draft.title, placeholder: "e.g. Records by week", invalid: invalid("title"), disabled: unserved, onInput: (value) => send.UpdatedTitle({ value }) }),
            h.div.attr("data-field", "measures").class("grid gap-2").children(
              h.span.class("text-meta", invalid("measures") ? "text-destructive-text" : "text-muted-foreground").children("Measures"),
              draft.measures.length === 0 ? h.p.class("text-body text-muted-foreground").children("No measure yet.") : null,
              draft.measures.map((metric, index) =>
                h.div.key(String(index)).class("grid grid-cols-[minmax(0,1fr)_auto] items-end gap-2").children(
                  NativeSelect(h, { label: `Measure ${index + 1}`, field: `measure.${index}`, value: metric, options: metricOptions, invalid: invalid(`measure.${index}`), disabled: unserved, onChange: (value) => send.ChangedMeasure({ index, value }) }),
                  RowActions(h, { index, count: draft.measures.length, label: `measure ${index + 1}`, move: (to) => send.ClickedMoveMeasure({ index, to }), copy: send.ClickedDuplicateMeasure({ index }), drop: send.ClickedRemoveMeasure({ index }) }),
                ),
              ),
              h.div.children(Button(h, { onPress: send.ClickedAddMeasure(), size: "sm", disabled: unserved }).children(Icon(h, Plus), "Add measure")),
            ),
            h.div.class("grid grid-cols-2 gap-3").children(
              NativeSelect(h, { label: "By", field: "by", value: draft.by, options: [{ value: "", label: "Nothing (one total)" }, ...propertyOptions], invalid: invalid("by"), disabled: unserved, onChange: (value) => send.ChangedBy({ value }) }),
              property?.kind === "timestamp"
                ? NativeSelect(h, { label: "Every", field: "grain", value: draft.grain, options: catalog.grains.map((grain) => ({ value: grain, label: fieldText(grain) })), invalid: invalid("by"), disabled: unserved, onChange: (value) => send.ChangedGrain({ value }) })
                : null,
            ),
            h.div.attr("data-field", "filters").class("grid gap-2").children(
              h.span.class("text-meta", invalid("filters") ? "text-destructive-text" : "text-muted-foreground").children("Only where"),
              draft.filters.length === 0 ? h.p.class("text-body text-muted-foreground").children(`No conditions: every ${record} counts.`) : null,
              draft.filters.map((filter, index) =>
                h.div.key(String(index)).attr("data-field", `filter.${index}`).class("grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_minmax(0,1fr)_auto] items-end gap-2").children(
                  NativeSelect(h, { label: `Field ${index + 1}`, value: filter.property, options: propertyOptions, invalid: invalid(`filter.${index}`), disabled: unserved, onChange: (value) => send.ChangedFilter({ index, part: "property", value }) }),
                  NativeSelect(h, { label: "Condition", value: filter.operator, options: catalog.operators.map((operator) => ({ value: operator, label: OPERATOR_WORDS[operator] ?? operator })), invalid: invalid(`filter.${index}`), disabled: unserved, onChange: (value) => send.ChangedFilter({ index, part: "operator", value }) }),
                  TextInput(h, { label: "Value", value: filter.value, invalid: invalid(`filter.${index}`), disabled: unserved, onInput: (value) => send.ChangedFilter({ index, part: "value", value }) }),
                  RowActions(h, { index, count: draft.filters.length, label: `condition ${index + 1}`, move: (to) => send.ClickedMoveFilter({ index, to }), copy: send.ClickedDuplicateFilter({ index }), drop: send.ClickedRemoveFilter({ index }) }),
                ),
              ),
              h.div.children(Button(h, { onPress: send.ClickedAddFilter(), size: "sm", disabled: unserved }).children(Icon(h, Plus), "Add condition")),
            ),
            h.div.attr("data-field", "window").class("grid grid-cols-2 gap-3").children(
              TextInput(h, { label: "From", type: "date", value: draft.start, invalid: invalid("window"), disabled: unserved, onInput: (value) => send.UpdatedStart({ value }) }),
              TextInput(h, { label: "Until", type: "date", value: draft.end, invalid: invalid("window"), disabled: unserved, onInput: (value) => send.UpdatedEnd({ value }) }),
            ),
            h.div.children(
              Button(h, { onPress: send.SubmittedRun(), variant: "primary", submit: true, busy: current && AsyncResult.isInitial(check) && ran !== null, disabled: unserved }).children(Icon(h, Play), current && AsyncResult.isInitial(check) && ran !== null ? "Checking…" : "Run"),
            ),
          ),
        ],
      }),
      h.div.class("flex min-w-0 flex-col gap-3").children(
        props.unsupported === null ? null : h.p.attr("role", "status").class("rounded-(--radius-well) border border-destructive/30 bg-destructive/5 p-3 text-body").children(props.unsupported),
        ran === null || !current
          ? h.div.class("rounded-(--radius-well) border border-dashed border-line bg-card").children(
              EmptyState(h, {
                icon: ChartLine,
                title: ran === null ? "Pick a measure, then Run" : "Changed since it ran",
                description: ran === null ? "The server checks the question, then answers it. Every number opens to the records behind it." : "Run again to check and answer the question as it reads now.",
              }),
            )
          : AsyncResult.match(check, {
              onInitial: () => ReadWaiting(h, "Checking the question", "lines"),
              onFailure: (failure) => ReadFailed(h, { message: Option.match(Cause.findErrorOption(failure.cause), { onNone: () => "The checker could not be reached.", onSome: cellErrorWords }), onRetry: send.ClickedRetryCheck() }),
              onSuccess: ({ value: checked }) =>
                !checked.admitted || question === undefined
                  ? IssueList(h, { title: "The checker refused this question", issues })
                  : h.div.class("flex flex-col gap-4").children(
                      Admitted(h, checked.restatement?.text ?? "The checker admitted this question."),
                      props.scope === null
                        ? h.p.attr("role", "status").class("text-body text-muted-foreground").children("This workspace has no data cell yet.")
                        : sources.length === 0
                          ? AskedAnswer(h, { key: JSON.stringify(question), props: { scope: props.scope, question, title: titleOf(ran, catalog), unit: null, declarations: declarationsOf(catalog), heading: "h3", total: null, placeholder: null } })
                          : UnitGroups(h, { key: JSON.stringify(question), props: { scope: props.scope, asked: question, grain: question.groupBy?.[0]?.grain ?? "group", sources, title: titleOf(ran, catalog), declarations: declarationsOf(catalog) } }),
                      props.usable ? h.div.children(Button(h, { onPress: send.ClickedUse(), variant: "primary", disabled: props.unsupported !== null }).children("Use this question")) : null,
                    ),
            }),
      ),
    )
  },
})
