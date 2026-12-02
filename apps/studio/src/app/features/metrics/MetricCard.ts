import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Cause, Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { CalendarRange, Database, Plus, Sigma, X } from "lucide"

import { Scope } from "#domain/Account"
import { ObjectTypeDeclaration } from "#domain/Answer"
import { cellErrorWords } from "#domain/Cell"
import { DAY_MS, day, shortTime, spaced } from "#domain/Format"
import { Condition, MetricSummary, editConditions, hiddenWords, isTyped, metricHeading, metricQuestion, recentWindow, timeLabel, windowOf, type MetricWindow, type ProfileRead } from "#domain/Metrics"
import { GetProfile, RefreshAnswers } from "#queries/Questions"
import { Button, CheckToggle, EmptyState, Icon, IconButton, LinkButton, NativeSelect, ReadFailed, ReadWaiting, TextInput } from "#ui"
import { conceptTitle } from "../../../lib/catalog.ts"
import { AppRoute } from "../../routes.ts"
import { AskedAnswer, UnitGroups } from "../answers/AskedAnswer.ts"

export const MetricCardMessage = UiSchema.TaggedEnum({
  ClickedAddCondition: {},
  ChangedConditionField: { index: Schema.Number, value: Schema.String },
  ChangedConditionValue: { index: Schema.Number, value: Schema.String },
  ToggledConditionEmpty: { index: Schema.Number, empty: Schema.Boolean },
  ClickedRemoveCondition: { index: Schema.Number },
  ClickedRetryProfile: {},
})

const profiled = (read: AsyncResult.AsyncResult<ProfileRead, unknown>) => (AsyncResult.isSuccess(read) && read.value._tag === "Profiled" ? read.value : undefined)
const late = (read: AsyncResult.AsyncResult<ProfileRead, unknown>) => (AsyncResult.isSuccess(read) && read.value._tag === "Late" ? read.value : undefined)

interface Plan {
  readonly window: MetricWindow | undefined
  readonly assumed: boolean
  readonly lateRead: boolean
}

export const MetricCard = Html.component({
  name: "MetricCard",
  props: Schema.Struct({ scope: Scope, metric: MetricSummary, objectType: Schema.NullOr(ObjectTypeDeclaration), timeType: Schema.NullOr(Schema.String), fields: Schema.Array(Schema.String) }),
  model: Schema.Struct({ conditions: Schema.Array(Condition) }),
  message: MetricCardMessage,
  queries: {
    profile: { query: GetProfile, args: ({ props }) => (props.metric.objectType === null ? undefined : { scope: props.scope, objectType: props.metric.objectType }) },
    timeProfile: {
      query: GetProfile,
      args: ({ props }) => (props.timeType === null || props.timeType === props.metric.objectType ? undefined : { scope: props.scope, objectType: props.timeType }),
    },
  },
}).make({
  init: () => ({ conditions: [] }),
  update: ($, message) =>
    MetricCardMessage.match(message, {
      ClickedAddCondition: () => $.evolve({ conditions: (conditions) => editConditions.add(conditions, $.props.fields[0] ?? "") }),
      ChangedConditionField: ({ index, value }) => $.evolve({ conditions: (conditions) => editConditions.set(conditions, index, { property: value }) }),
      ChangedConditionValue: ({ index, value }) => $.evolve({ conditions: (conditions) => editConditions.set(conditions, index, { value }) }),
      ToggledConditionEmpty: ({ index, empty }) => $.evolve({ conditions: (conditions) => editConditions.set(conditions, index, { value: empty ? null : "" }) }),
      ClickedRemoveCondition: ({ index }) => $.evolve({ conditions: (conditions) => conditions.filter((_, at) => at !== index) }),
      ClickedRetryProfile: () => $.run(RefreshAnswers.make()),
    }),
  view: (h, model) => {
    const props = h.props
    const metric = props.metric
    const own = h.queries.profile
    const time = h.queries.timeProfile
    const ownProfile = profiled(own)
    const timeDocument = props.timeType === null || props.timeType === metric.objectType ? ownProfile?.profile : profiled(time)?.profile
    const lateRead = late(own) !== undefined || late(time) !== undefined
    const plan: Plan = (() => {
      const window = timeDocument === undefined || metric.timeProperty === null ? undefined : windowOf(timeDocument, metric.timeProperty)
      if (window !== undefined || metric.timeProperty === null) return { window, assumed: false, lateRead }
      const assumed = lateRead || ((ownProfile?.profile.rows ?? 0) > 0 && (timeDocument !== undefined || AsyncResult.isFailure(time)))
      const atMs = ownProfile?.atMs ?? late(own)?.atMs ?? late(time)?.atMs
      return { window: assumed && atMs !== undefined ? recentWindow(atMs) : undefined, assumed, lateRead }
    })()
    const what = metricHeading(metric, plan.window?.grain)
    const typeWords = conceptTitle(metric.objectType ?? "").toLowerCase()
    const sources = metric.unitPartition ?? []
    return h.section.attr("data-metric", metric.name).class("flex min-w-0 flex-col gap-4").children(
      h.header.class("flex flex-wrap items-baseline gap-x-3 gap-y-1 px-1").children(
        h.h2.class("text-heading tracking-[-0.025em]").children(what, metric.timeProperty === null ? null : h.span.class("text-muted-foreground").children(` · by ${timeLabel(metric)}`)),
      ),
      AsyncResult.isInitial(own) ? ReadWaiting(h, `Reading ${typeWords} records`, "cards") : null,
      AsyncResult.isFailure(own)
        ? ReadFailed(h, { message: Option.match(Cause.findErrorOption(own.cause), { onNone: () => "Studio could not read this.", onSome: cellErrorWords }), onRetry: MetricCardMessage.ClickedRetryProfile() })
        : null,
      ownProfile !== undefined && ownProfile.profile.rows === 0
        ? h.div.class("rounded-(--radius-well) border border-line bg-card").children(
            ownProfile.profile.withheldRows + ownProfile.profile.quarantinedRows === 0
              ? EmptyState(h, {
                  icon: Sigma,
                  title: "No records yet",
                  description: `Nothing has been loaded for ${typeWords}, so there is nothing to add up. Checked with the cell at ${shortTime(ownProfile.atMs)}.`,
                  action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm" }).children(Icon(h, Database), "Load data or connect a source")],
                })
              : EmptyState(h, { icon: Sigma, title: "No records to add up", description: `${hiddenWords(ownProfile.profile)}; none you can read is left to add up. Checked with the cell at ${shortTime(ownProfile.atMs)}.` }),
          )
        : null,
      ownProfile !== undefined && ownProfile.profile.rows > 0 && plan.window === undefined && !plan.assumed
        ? h.p.class("text-body text-muted-foreground").children(`No ${spaced(metric.timeProperty ?? "date")} values to ask over yet.`)
        : null,
      plan.window === undefined || !isTyped(metric) || (ownProfile === undefined && !lateRead)
        ? null
        : (() => {
            const window = plan.window
            const question = metricQuestion(metric, window, model.conditions)
            const declarations = { metrics: [], objectType: props.objectType }
            return h.div.class("flex flex-col gap-4").children(
              h.div.class("flex flex-wrap items-start gap-2").children(
                h.span
                  .attr("title", plan.assumed ? (plan.lateRead ? "The cell's profile of this type didn't arrive in time, so Studio asks the latest 52 weeks." : "The cell sent no range for this date, so Studio asks the latest 52 weeks.") : "Every date its records carry.")
                  .class("inline-flex h-8 items-center gap-2 rounded-(--radius-chip) bg-card px-2.5 text-meta ring-1 ring-line ring-inset")
                  .children(Icon(h, CalendarRange, { class: "size-3.5 text-(--chart-1)" }), h.span.class("text-muted-foreground").children(`Per ${window.grain}`), plan.assumed ? "Latest 52 weeks" : `${day(window.start)} – ${day(Date.parse(window.end) - DAY_MS)}`),
                h.div.class("min-w-0 flex-1").children(Conditions(h, props.fields, model.conditions)),
              ),
              sources.length === 0
                ? AskedAnswer(h, { key: "answer", props: { scope: props.scope, question, title: what, unit: null, declarations, heading: "none", total: null, placeholder: null } })
                : UnitGroups(h, { key: "groups", props: { scope: props.scope, asked: question, grain: window.grain, sources, title: what, declarations } }),
            )
          })(),
    )
  },
})

const Conditions = (h: Html.H<typeof MetricCardMessage.Type>, fields: readonly string[], conditions: readonly Condition[]) => {
  const send = MetricCardMessage
  return h.div.class("flex flex-col gap-2").children(
    conditions.length === 0
      ? null
      : h.div.class("grid grid-cols-[auto_minmax(0,1fr)_auto_minmax(0,1fr)_auto_auto] items-center gap-2 text-body").children(
          conditions.flatMap((condition, index) => [
            h.span.key(`when-${index}`).class("text-muted-foreground").children(index === 0 ? "Only where" : "and"),
            h.div.key(`field-${index}`).children(
              NativeSelect(h, { label: `Field of condition ${index + 1}`, hideLabel: true, value: condition.property, options: fields.map((field) => ({ value: field, label: spaced(field) })), onChange: (value) => send.ChangedConditionField({ index, value }) }),
            ),
            h.span.key(`is-${index}`).class("text-muted-foreground").children("is"),
            h.div.key(`value-${index}`).children(
              condition.value === null
                ? h.span.class("flex h-9 items-center rounded-(--radius-search) border border-dashed border-line px-3 text-muted-foreground").children("empty")
                : TextInput(h, { label: `Value of condition ${index + 1}`, hideLabel: true, value: condition.value, onInput: (value) => send.ChangedConditionValue({ index, value }) }),
            ),
            h.div.key(`empty-${index}`).children(CheckToggle(h, { label: "empty", checked: condition.value === null, onToggle: (empty) => send.ToggledConditionEmpty({ index, empty }) })),
            h.div.key(`remove-${index}`).children(IconButton(h, { icon: X, label: `Remove condition ${index + 1}`, onPress: send.ClickedRemoveCondition({ index }), size: "sm" })),
          ]),
        ),
    fields.length === 0 ? null : h.div.children(Button(h, { onPress: send.ClickedAddCondition(), size: "sm" }).children(Icon(h, Plus), "Only where…")),
  )
}
