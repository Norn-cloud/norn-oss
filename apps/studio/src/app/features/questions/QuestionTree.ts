import { Command, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { BadgeCheck, ChartLine, CircleAlert, ShieldCheck } from "lucide"

import { Scope } from "#domain/Account"
import { Question } from "#domain/Answer"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { edit, historyOf, redo, undo } from "#domain/Editing"
import {
  Draft,
  OPERATOR_WORDS,
  QuestionCatalog,
  Recommendations,
  Words,
  buildQuestion,
  choiceWindow,
  conditionsOf,
  declarationsOf,
  draftOf,
  fieldOf,
  issuesOf,
  recommendedDraft,
  recommendedGrain,
  selection,
  sameQuestion,
  verdictFindings,
  type Choice,
} from "#domain/Question"
import { savedAt, spaced } from "#domain/Format"
import { AdmitDefinition, GetDefinition, ListDefinitions, installedOf, verifiedWords } from "#queries/Definitions"
import { CheckQuestion } from "#queries/Questions"
import { cellPostText, plainJson, withHttp } from "#services/CellJson"
import { Button, ChoiceColumn, Icon, IconButton, NativeSelect, Panel, TextInput, type ChoiceCardOption } from "#ui"
import { IssueList } from "../answers/AnswerParts.ts"
import { AskedAnswer } from "../answers/AskedAnswer.ts"
import { Redo2, Undo2 } from "lucide"

export const QuestionTreeMessage = UiSchema.TaggedEnum({
  PickedMeasure: { id: Schema.String },
  PickedGroup: { id: Schema.String },
  PickedGrain: { id: Schema.String },
  PickedCondition: { id: Schema.String },
  ChangedCustomCondition: { part: Schema.Literals(["property", "operator", "value"]), value: Schema.String },
  PickedWindow: { id: Schema.String },
  UpdatedStart: { value: Schema.String },
  UpdatedEnd: { value: Schema.String },
  UpdatedTitle: { value: Schema.String },
  ClickedUndo: {},
  ClickedRedo: {},
  ClickedSignOff: {},
  ClickedSave: {},
  SucceededSaveQuestion: { id: Schema.String, version: Schema.Number },
  FailedSaveQuestion: { reason: Schema.String, words: Schema.NullOr(Words) },
  ClickedRemove: {},
  ClickedCancelRemove: {},
  ClickedConfirmRemove: {},
  SucceededRemoveQuestion: { version: Schema.Number },
  FailedRemoveQuestion: { reason: Schema.String },
  ClickedUndoRemove: {},
  SucceededRestoreQuestion: { id: Schema.String, version: Schema.Number },
  ClickedOpen: { id: Schema.String },
  ReadSavedQuestion: { id: Schema.String, version: Schema.Number, question: Question, words: Schema.NullOr(Words), signer: Schema.NullOr(Schema.Struct({ displayName: Schema.String, atMs: Schema.Number })) },
  FailedOpen: { reason: Schema.String },
  ClickedFirstPage: {},
  ClickedNextPage: { cursor: Schema.String },
})
type Message = typeof QuestionTreeMessage.Type

const Removed = Schema.Struct({ id: Schema.String, version: Schema.Number, draft: Draft, question: Question, sha256: Schema.String })

const Model = Schema.Struct({
  history: Schema.Struct({ past: Schema.Array(Draft), present: Draft, future: Schema.Array(Draft) }),
  savedDraft: Schema.NullOr(Draft),
  customCondition: Schema.Boolean,
  signed: Schema.NullOr(Schema.String),
  signer: Schema.NullOr(Schema.Struct({ displayName: Schema.String, atMs: Schema.Number })),
  words: Schema.NullOr(Schema.Struct({ question: Question, words: Words })),
  saved: Schema.NullOr(Schema.Struct({ id: Schema.String, version: Schema.Number })),
  verified: Schema.Boolean,
  removed: Schema.NullOr(Removed),
  confirmingRemove: Schema.Boolean,
  saving: Schema.Boolean,
  notice: Schema.NullOr(Schema.String),
  opening: Schema.NullOr(Schema.String),
  cursor: Schema.NullOr(Schema.String),
})

const RefusalBody = Schema.Struct({ code: Schema.String, message: Schema.optionalKey(Schema.String), detail: Schema.optionalKey(Schema.String), restatement: Schema.optionalKey(Schema.String), restatementSha256: Schema.optionalKey(Schema.String) })

interface SaveQuestionArgs {
  readonly scope: Scope
  readonly id: string
  readonly question: Question
  readonly sha256: string
  readonly expectedVersion: number | null
}

const saveFailure = (error: CellError): Message => QuestionTreeMessage.FailedSaveQuestion({ reason: cellErrorWords(error), words: null })

export class SaveQuestion extends Command.Service<SaveQuestion>()("questions/SaveQuestion", {
  args: { scope: Scope, id: Schema.String, question: Question, sha256: Schema.String, expectedVersion: Schema.NullOr(Schema.Number) },
  success: QuestionTreeMessage,
  mode: "queue",
}) {
  static readonly layer = this.toLayer(withHttp(({ scope, id, question, sha256, expectedVersion }: SaveQuestionArgs) =>
    cellPostText(scope, "/v1/definitions:install", { kind: "question", id, payload: question, signoff: { restatementSha256: sha256 }, ...(expectedVersion === null ? {} : { expectedVersion }) }).pipe(
      Effect.flatMap((answer) => {
        const refusal = Schema.decodeUnknownOption(RefusalBody)(plainJson(answer.text))
        if (answer.status >= 200 && answer.status < 300) return Effect.map(installedOf(answer), (installed) => (installed._tag === "Saved" ? QuestionTreeMessage.SucceededSaveQuestion({ id: installed.id, version: installed.version }) : QuestionTreeMessage.FailedSaveQuestion({ reason: "The cell did not confirm that the question was saved.", words: null })))
        if (Option.isSome(refusal) && refusal.value.code === "definition.signoff_mismatch") {
          return Effect.map(verifiedWords(refusal.value.restatement, refusal.value.restatementSha256), (words) =>
            QuestionTreeMessage.FailedSaveQuestion({ reason: words === null ? "The cell rejected these words, but its updated restatement is not available yet. Your question was not saved." : "The server reads this question differently. Review its words and sign off again.", words }),
          )
        }
        if (Option.isSome(refusal) && refusal.value.code === "definition.signoff_unavailable") return Effect.succeed(QuestionTreeMessage.FailedSaveQuestion({ reason: "The cell cannot verify sign-off yet. Your question has not been saved.", words: null }))
        if (answer.status === 403) return Effect.succeed(QuestionTreeMessage.FailedSaveQuestion({ reason: `You do not have permission to save this question. ${Option.match(refusal, { onNone: () => "", onSome: (body) => body.detail ?? body.message ?? "" })}`, words: null }))
        return Effect.succeed(QuestionTreeMessage.FailedSaveQuestion({ reason: Option.match(refusal, { onNone: () => `The cell did not answer (${answer.status}); nothing was saved.`, onSome: (body) => body.detail ?? body.message ?? body.code }), words: null }))
      }),
      Effect.catch((error) => Effect.succeed(saveFailure(error))),
    ),
  ))
}

export class RemoveQuestion extends Command.Service<RemoveQuestion>()("questions/RemoveQuestion", {
  args: { scope: Scope, id: Schema.String, expectedVersion: Schema.Number },
  success: QuestionTreeMessage,
}) {
  static readonly layer = this.toLayer(withHttp(({ scope, id, expectedVersion }: { readonly scope: Scope; readonly id: string; readonly expectedVersion: number }) =>
    cellPostText(scope, `/v1/definitions/${encodeURIComponent(id)}:retire`, { expectedVersion }).pipe(
      Effect.flatMap(installedOf),
      Effect.map((installed) => (installed._tag === "Saved" ? QuestionTreeMessage.SucceededRemoveQuestion({ version: installed.version }) : QuestionTreeMessage.FailedRemoveQuestion({ reason: "The cell did not confirm that the question was removed." }))),
      Effect.catch((error) => Effect.succeed(QuestionTreeMessage.FailedRemoveQuestion({ reason: cellErrorWords(error) }))),
    ),
  ))
}

export class RestoreQuestion extends Command.Service<RestoreQuestion>()("questions/RestoreQuestion", {
  args: { scope: Scope, id: Schema.String, question: Question, sha256: Schema.String, expectedVersion: Schema.Number },
  success: QuestionTreeMessage,
}) {
  static readonly layer = this.toLayer(withHttp(({ scope, id, question, sha256, expectedVersion }: SaveQuestionArgs & { readonly expectedVersion: number }) =>
    cellPostText(scope, "/v1/definitions:install", { kind: "question", id, payload: question, signoff: { restatementSha256: sha256 }, expectedVersion }).pipe(
      Effect.flatMap(installedOf),
      Effect.map((installed) => (installed._tag === "Saved" ? QuestionTreeMessage.SucceededRestoreQuestion({ id: installed.id, version: installed.version }) : QuestionTreeMessage.FailedRemoveQuestion({ reason: "The cell did not confirm that the question was restored." }))),
      Effect.catch((error) => Effect.succeed(QuestionTreeMessage.FailedRemoveQuestion({ reason: cellErrorWords(error) }))),
    ),
  ))
}

const optionsOf = (choices: readonly Choice[], extra: readonly ChoiceCardOption[] = []): readonly ChoiceCardOption[] => [...choices.map(({ id, label, detail, recommended }) => ({ id, label, detail, recommended })), ...extra]

const StoredQuestion = Schema.Struct({
  name: Schema.String,
  irVersion: Schema.String,
  objectSet: Schema.NullOr(Schema.String),
  aggregate: Schema.Array(Schema.Struct({ metric: Schema.String })),
  groupBy: Schema.Array(Schema.Struct({ path: Schema.Struct({ property: Schema.String }), grain: Schema.optionalKey(Schema.String) })),
  filter: Schema.Array(Schema.Struct({ path: Schema.Struct({ property: Schema.String }), operator: Schema.String, value: Schema.Union([Schema.String, Schema.Number]) })),
  window: Schema.Struct({ start: Schema.String, end: Schema.String }),
  calendar: Schema.String,
  freshness: Schema.Unknown,
})

const sameDraft = (left: Draft | null, right: Draft): boolean => left !== null && JSON.stringify(left) === JSON.stringify(right)

export const QuestionTree = Html.component({
  name: "QuestionTree",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), tree: Recommendations, catalog: QuestionCatalog }),
  model: Model,
  message: QuestionTreeMessage,
  queries: {
    check: { query: CheckQuestion, debounce: "300 millis", args: ({ props, model }) => ({ scope: props.scope, question: buildQuestion(model.history.present, props.catalog) }) },
    admit: {
      query: AdmitDefinition,
      debounce: "300 millis",
      args: ({ props, model }) => {
        if (props.scope === null) return undefined
        const question = buildQuestion(model.history.present, props.catalog)
        return { scope: props.scope, kind: "question" as const, id: question.name, payload: question }
      },
    },
    list: { query: ListDefinitions, args: ({ props, model }) => (props.scope === null ? undefined : { scope: props.scope, kind: "question" as const, cursor: model.cursor }) },
    opened: {
      query: GetDefinition,
      args: ({ props, model }) => (props.scope === null || model.opening === null ? undefined : { scope: props.scope, id: model.opening }),
      onChange: (result) => {
        if (AsyncResult.isFailure(result)) return QuestionTreeMessage.FailedOpen({ reason: "This question could not be opened." })
        if (!AsyncResult.isSuccess(result) || result.waiting) return undefined
        const stored = result.value
        if (stored === null) return QuestionTreeMessage.FailedOpen({ reason: "This question is no longer saved." })
        const question = Schema.decodeUnknownOption(StoredQuestion)(stored.payload)
        if (Option.isNone(question)) return QuestionTreeMessage.FailedOpen({ reason: "This question uses fields this builder cannot edit." })
        const typed = Schema.decodeUnknownOption(Question)(stored.payload)
        if (Option.isNone(typed)) return QuestionTreeMessage.FailedOpen({ reason: "This question uses fields this builder cannot edit." })
        const words = stored.restatement === undefined || stored.restatementSha256 === undefined ? null : { text: stored.restatement, sha256: stored.restatementSha256 }
        const signoff = stored.signoff ?? null
        return QuestionTreeMessage.ReadSavedQuestion({
          id: stored.id,
          version: stored.version,
          question: typed.value,
          words,
          signer: signoff !== null && words !== null && signoff.restatementSha256 === words.sha256 ? { displayName: signoff.displayName ?? "a removed user", atMs: signoff.signedAtMs } : null,
        })
      },
    },
  },
}).make({
  init: ($) => {
    const draft = recommendedDraft($.props.tree)
    return {
      history: historyOf(draft),
      savedDraft: null,
      customCondition: false,
      signed: null,
      signer: null,
      words: null,
      saved: null,
      verified: false,
      removed: null,
      confirmingRemove: false,
      saving: false,
      notice: null,
      opening: null,
      cursor: null,
    }
  },
  update: ($, message) => {
    const draft = $.model.history.present
    const catalog = $.props.catalog
    const tree = $.props.tree
    const change = (next: Draft) => $.evolve({ history: (history) => edit(history, next), signed: null, signer: null, notice: null })
    const question = buildQuestion(draft, catalog)
    const words = (() => {
      const override = $.model.words
      if (override !== null && sameQuestion({ ...override.question, name: "" }, { ...question, name: "" })) return override.words
      const admitted = $.queries.admit
      return AsyncResult.isSuccess(admitted) && !admitted.waiting && admitted.value._tag === "Admitted" && admitted.value.restatement !== null && admitted.value.restatementSha256 !== null
        ? { text: admitted.value.restatement, sha256: admitted.value.restatementSha256 }
        : null
    })()
    const admitted = AsyncResult.isSuccess($.queries.check) && !$.queries.check.waiting && $.queries.check.value.admitted
    const signed = $.model.signed !== null && words !== null && $.model.signed === words.sha256 && admitted
    const custom = draft.filters[0] ?? { property: tree.filterable[0]?.name ?? "", operator: "eq", value: "" }
    const scope = $.props.scope
    return QuestionTreeMessage.match(message, {
      PickedMeasure: ({ id }) => change({ ...draft, measures: [id] }),
      PickedGroup: ({ id }) => change({ ...draft, by: id, grain: recommendedGrain(tree, id) }),
      PickedGrain: ({ id }) => change({ ...draft, grain: id }),
      PickedCondition: ({ id }) => {
        if (id === "custom") return change({ ...draft, filters: [custom] }).evolve({ customCondition: true })
        const choice = tree.conditions.find((entry) => entry.id === id)
        return choice === undefined ? $.model : change({ ...draft, filters: conditionsOf(choice) }).evolve({ customCondition: false })
      },
      ChangedCustomCondition: ({ part, value }) => change({ ...draft, filters: [{ ...custom, [part]: value, ...(part === "property" ? { value: "" } : {}) }] }),
      PickedWindow: ({ id }) => {
        const window = choiceWindow(tree.windows.find((entry) => entry.id === id))
        return change({ ...draft, start: window?.start ?? "", end: window?.end ?? "" })
      },
      UpdatedStart: ({ value }) => change({ ...draft, start: value }),
      UpdatedEnd: ({ value }) => change({ ...draft, end: value }),
      UpdatedTitle: ({ value }) => $.evolve({ history: (history) => edit(history, { ...draft, title: value }) }),
      ClickedUndo: () => $.evolve({ history: undo, signed: null, signer: null }),
      ClickedRedo: () => $.evolve({ history: redo, signed: null, signer: null }),
      ClickedSignOff: () => (admitted && words !== null ? $.evolve({ signed: words.sha256, signer: null }) : $.model),
      ClickedSave: () => {
        if (scope === null || !signed || words === null || draft.title.trim() === "" || $.model.saving) return $.model
        const saved = $.model.saved
        return $.evolve({ saving: true, notice: null }).run(SaveQuestion.make({ scope, id: saved?.id ?? question.name, question, sha256: words.sha256, expectedVersion: saved?.version ?? null }))
      },
      SucceededSaveQuestion: ({ id, version }) => $.evolve({ saving: false, saved: { id, version }, verified: true, removed: null, savedDraft: draft, notice: null }),
      FailedSaveQuestion: ({ reason, words: corrected }) => $.evolve({ saving: false, signed: null, notice: reason, words: corrected === null ? null : { question, words: corrected } }),
      ClickedRemove: () => $.evolve({ confirmingRemove: true }),
      ClickedCancelRemove: () => $.evolve({ confirmingRemove: false }),
      ClickedConfirmRemove: () => {
        const saved = $.model.saved
        if (scope === null || saved === null || $.model.saving || !signed || words === null || !$.model.verified) return $.evolve({ confirmingRemove: false })
        return $.evolve({ confirmingRemove: false, saving: true, removed: { id: saved.id, version: saved.version, draft, question, sha256: words.sha256 } }).run(RemoveQuestion.make({ scope, id: saved.id, expectedVersion: saved.version }))
      },
      SucceededRemoveQuestion: ({ version }) => $.evolve({ saving: false, saved: null, verified: false, removed: (removed) => (removed === null ? null : { ...removed, version }) }),
      FailedRemoveQuestion: ({ reason }) => $.evolve({ saving: false, notice: reason, removed: null }),
      ClickedUndoRemove: () => {
        const removed = $.model.removed
        if (scope === null || removed === null || $.model.saving) return $.model
        return $.evolve({ saving: true }).run(RestoreQuestion.make({ scope, id: removed.id, question: removed.question, sha256: removed.sha256, expectedVersion: removed.version }))
      },
      SucceededRestoreQuestion: ({ id, version }) => $.evolve({ saving: false, saved: { id, version }, verified: true, removed: null, savedDraft: draft, notice: null }),
      ClickedOpen: ({ id }) => $.evolve({ opening: id, notice: null }),
      ReadSavedQuestion: ({ id, version, question: stored, words: storedWords, signer }) => {
        const next = draftOf(stored, stored.name)
        if (!sameQuestion(buildQuestion(next, catalog), stored)) return $.evolve({ opening: null, notice: "This question cannot be reopened without changing it." })
        return $.evolve({
          opening: null,
          history: historyOf(next),
          savedDraft: next,
          customCondition: false,
          saved: { id, version },
          verified: signer !== null,
          removed: null,
          words: storedWords === null ? null : { question: stored, words: storedWords },
          signed: signer === null || storedWords === null ? null : storedWords.sha256,
          signer,
          notice: null,
        })
      },
      FailedOpen: ({ reason }) => $.evolve({ opening: null, notice: reason }),
      ClickedFirstPage: () => $.evolve({ cursor: null }),
      ClickedNextPage: ({ cursor }) => $.evolve({ cursor }),
    })
  },
  view: (h, model) => {
    const props = h.props
    const { tree, catalog } = props
    const draft = model.history.present
    const send = QuestionTreeMessage
    const question = buildQuestion(draft, catalog)
    const check = h.queries.check
    const verdict = AsyncResult.isSuccess(check) && !check.waiting ? check.value : undefined
    const admitted = verdict?.admitted === true
    const override = model.words !== null && sameQuestion({ ...model.words.question, name: "" }, { ...question, name: "" }) ? model.words.words : null
    const admission = h.queries.admit
    const words = override ?? (AsyncResult.isSuccess(admission) && !admission.waiting && admission.value._tag === "Admitted" && admission.value.restatement !== null && admission.value.restatementSha256 !== null ? { text: admission.value.restatement, sha256: admission.value.restatementSha256 } : null)
    const signed = model.signed !== null && words !== null && model.signed === words.sha256 && admitted
    const issues = verdict === undefined || verdict.admitted ? [] : issuesOf(verdictFindings(verdict), fieldOf)
    const invalid = (field: string) => issues.some((issue) => issue.field === field || issue.field?.startsWith(`${field}.`) === true)
    const chosen = selection(tree, draft, model.customCondition)
    const grains = tree.grains[draft.by] ?? []
    const measureOptions = optionsOf(tree.measures)
    const groupOptions = optionsOf(tree.groupBy)
    const conditionOptions = optionsOf(tree.conditions, [{ id: "custom", label: "Another condition", detail: "on a property you choose", recommended: false }])
    const windowOptions = optionsOf(tree.windows, [{ id: "custom", label: "Other dates", detail: "a window you choose", recommended: false }])
    const columns = [
      { options: measureOptions, selected: chosen.measure },
      { options: groupOptions, selected: chosen.by },
      ...(grains.length > 0 ? [{ options: optionsOf(grains), selected: chosen.grain }] : []),
      { options: conditionOptions, selected: chosen.condition },
      { options: windowOptions, selected: chosen.window },
    ]
    const numbers = columns.map(({ options, selected }) => options.findIndex(({ id }) => id === selected) + 1).filter((number) => number > 0)
    const custom = draft.filters[0] ?? { property: tree.filterable[0]?.name ?? "", operator: "eq", value: "" }
    const property = tree.filterable.find(({ name }) => name === custom.property)
    const dirty = !sameDraft(model.savedDraft, draft)
    const list = h.queries.list
    const failure = AsyncResult.isFailure(check) ? "The checker could not be reached." : undefined
    return h.div.attr("data-question-tree", "").class("flex flex-col gap-5").children(
      h.div.class("flex items-center gap-2").children(
        IconButton(h, { icon: Undo2, label: "Undo", onPress: send.ClickedUndo(), size: "sm", disabled: model.history.past.length === 0 }),
        IconButton(h, { icon: Redo2, label: "Redo", onPress: send.ClickedRedo(), size: "sm", disabled: model.history.future.length === 0 }),
        model.saved === null ? null : h.span.class("text-meta text-muted-foreground").children(`Version ${model.saved.version}${dirty ? " · unsaved changes" : " · saved"}`),
      ),
      h.div.attr("data-testid", "question-tree").class("flex items-start gap-6 overflow-x-auto px-1.5 pb-2").children(
        ChoiceColumn(h, { title: "Measure", field: "measures", invalid: invalid("measure") || invalid("measures"), options: measureOptions, selected: chosen.measure, onSelect: (id) => send.PickedMeasure({ id }) }),
        h.div.class("flex flex-col gap-4").children(
          ChoiceColumn(h, { title: "Group by", field: "by", invalid: invalid("by"), options: groupOptions, selected: chosen.by, onSelect: (id) => send.PickedGroup({ id }) }),
          grains.length === 0 ? null : ChoiceColumn(h, { title: `Every (grain of ${spaced(draft.by)})`, field: "grain", invalid: false, options: optionsOf(grains), selected: chosen.grain, onSelect: (id) => send.PickedGrain({ id }) }),
        ),
        h.div.class("flex flex-col gap-3").children(
          ChoiceColumn(h, { title: "Only where", field: "filters", invalid: invalid("filter") || invalid("filters"), options: conditionOptions, selected: chosen.condition, onSelect: (id) => send.PickedCondition({ id }) }),
          chosen.condition !== "custom"
            ? null
            : h.div.class("grid w-64 gap-2 ps-4").children(
                NativeSelect(h, { label: "Condition property", hideLabel: true, value: custom.property, options: tree.filterable.map(({ name }) => ({ value: name, label: spaced(name) })), onChange: (value) => send.ChangedCustomCondition({ part: "property", value }) }),
                NativeSelect(h, { label: "Condition operator", hideLabel: true, value: custom.operator, options: catalog.operators.map((operator) => ({ value: operator, label: OPERATOR_WORDS[operator] ?? operator })), onChange: (value) => send.ChangedCustomCondition({ part: "operator", value }) }),
                property !== undefined && property.values.length > 0
                  ? NativeSelect(h, { label: "Condition value", hideLabel: true, value: custom.value, options: [{ value: "", label: "Choose a value" }, ...property.values.map((value) => ({ value, label: value }))], onChange: (value) => send.ChangedCustomCondition({ part: "value", value }) })
                  : TextInput(h, { label: "Condition value", hideLabel: true, value: custom.value, placeholder: property?.unit === null || property?.unit === undefined ? "value" : `in ${property.unit}`, onInput: (value) => send.ChangedCustomCondition({ part: "value", value }) }),
              ),
        ),
        h.div.class("flex flex-col gap-3").children(
          ChoiceColumn(h, { title: "Window", field: "window", invalid: invalid("window"), options: windowOptions, selected: chosen.window, onSelect: (id) => send.PickedWindow({ id }) }),
          chosen.window !== "custom"
            ? null
            : h.div.class("grid w-64 grid-cols-2 gap-2 ps-4").children(
                TextInput(h, { label: "From", type: "date", value: draft.start, onInput: (value) => send.UpdatedStart({ value }) }),
                TextInput(h, { label: "Until", type: "date", value: draft.end, onInput: (value) => send.UpdatedEnd({ value }) }),
              ),
        ),
      ),
      h.div.class("flex flex-wrap items-center gap-3 rounded-(--radius-well) border border-line bg-card px-3 py-2 text-body shadow-control").children(
        h.span.class("text-muted-foreground").children("Path"),
        numbers.map((number, index) =>
          h.span.key(String(index)).class("flex items-center gap-1.5").children(
            index === 0 ? null : h.span.class("text-muted-foreground").children("–"),
            h.span.class("inline-flex size-6 items-center justify-center rounded-full bg-(--chart-1) font-mono text-meta text-white").children(String(number)),
          ),
        ),
        h.span.class("text-meta text-muted-foreground").children(tree.basis),
      ),
      failure === undefined ? null : Alert(h, failure),
      model.notice === null ? null : Alert(h, model.notice),
      IssueList(h, { title: "The checker refused this question", issues }),
      verdict !== undefined && verdict.admitted && verdict.restatement === null
        ? h.p.attr("role", "status").class("text-body text-muted-foreground").children(`This question cannot be stated in plain words, so it cannot be signed off: ${verdict.restatementError ?? "the checker gave no reason"}.`)
        : null,
      words === null
        ? null
        : Panel(h, {
            title: "In plain words",
            icon: ShieldCheck,
            action: [h.span.attr("title", words.sha256).class("font-mono text-meta").children(words.sha256.slice(0, 12))],
            children: [
              h.div.class("flex flex-col gap-3 p-5").children(
                h.p.class("text-body text-muted-foreground").children("The server reads your question as:"),
                h.p.attr("data-testid", "restatement").class("text-body").children(words.text),
                h.p.class("text-meta text-muted-foreground").children("Written from the question itself by the server, not by the assistant. Check that it says what you mean."),
                h.div.class("flex flex-wrap items-center gap-3").children(
                  signed
                    ? h.span.class("flex items-center gap-2 text-body").children(
                        Icon(h, BadgeCheck, { class: "size-4 text-success" }),
                        model.signer === null ? "Signed off: this is what you asked for" : `Signed off by ${model.signer.displayName} on ${savedAt(model.signer.atMs)}`,
                      )
                    : Button(h, { onPress: send.ClickedSignOff(), size: "sm", variant: "primary", disabled: !admitted }).children("This is what I asked for"),
                  admitted ? null : h.span.class("text-meta text-muted-foreground").children("Sign-off opens once the checker admits the question."),
                ),
              ),
            ],
          }),
      h.div.attr("data-testid", "question-save-controls").class("flex flex-col gap-2").children(
        h.div.class("flex flex-wrap items-end gap-3").children(
          h.div.class("w-72").children(TextInput(h, { label: "Question name", value: draft.title, onInput: (value) => send.UpdatedTitle({ value }) })),
          Button(h, { onPress: send.ClickedSave(), variant: "primary", busy: model.saving, disabled: props.scope === null || !signed || draft.title.trim() === "" }).children(model.saving ? "Saving…" : "Save question"),
          model.saved === null
            ? null
            : model.confirmingRemove
              ? h.span.class("flex items-center gap-2 text-body").children(
                  "Remove this saved question?",
                  Button(h, { onPress: send.ClickedConfirmRemove(), variant: "destructive", size: "sm" }).children("Remove"),
                  Button(h, { onPress: send.ClickedCancelRemove(), variant: "ghost", size: "sm" }).children("Keep"),
                )
              : Button(h, { onPress: send.ClickedRemove(), disabled: props.scope === null || model.saving || !signed || !model.verified || dirty }).children("Remove question"),
          model.removed === null || model.saved !== null ? null : Button(h, { onPress: send.ClickedUndoRemove(), disabled: props.scope === null || model.saving }).children("Undo removal"),
        ),
        props.scope === null ? h.p.attr("role", "status").class("text-body text-muted-foreground").children("This workspace has no data cell yet.") : null,
        signed ? null : h.p.class("text-meta text-muted-foreground").children("Sign off on the plain words first."),
      ),
      signed && props.scope !== null
        ? AskedAnswer(h, { key: words?.sha256 ?? "answer", props: { scope: props.scope, question, title: draft.title.trim() === "" ? "Answer" : draft.title, unit: null, declarations: declarationsOf(catalog), heading: "h3", total: null, placeholder: null } })
        : h.p.class("text-meta text-muted-foreground").children("Run opens once you have signed off on the question in plain words."),
      Panel(h, {
        title: "Saved questions",
        icon: ChartLine,
        action: [
          h.span.class("flex items-center gap-1").children(
            model.cursor === null ? null : Button(h, { onPress: send.ClickedFirstPage(), variant: "ghost", size: "sm" }).children("First page"),
            AsyncResult.isSuccess(list) && list.value.cursor !== null ? Button(h, { onPress: send.ClickedNextPage({ cursor: list.value.cursor }), variant: "ghost", size: "sm" }).children("Next page") : null,
          ),
        ],
        children: [
          props.scope === null
            ? h.p.class("px-3.5 py-3 text-body text-muted-foreground").children("No saved questions without a data cell.")
            : AsyncResult.match(list, {
                onInitial: () => h.p.attr("role", "status").class("px-3.5 py-3 text-body text-muted-foreground").children("Loading saved questions…"),
                onFailure: () => h.div.class("px-3.5 py-3").children(Alert(h, "The saved questions could not be read.")),
                onSuccess: ({ value: page }) =>
                  page.items.length === 0
                    ? h.p.class("px-3.5 py-3 text-body text-muted-foreground").children("No saved questions yet.")
                    : h.ul.class("divide-y divide-line p-1.5").children(
                        page.items.map((item) =>
                          h.li.key(item.id).class("flex items-center gap-3 px-2.5 py-2").children(
                            h.div.class("min-w-0 flex-1").children(h.div.class("truncate text-body").children(`${item.title === "" ? item.id : item.title} · version ${item.version}`), h.div.class("truncate font-mono text-meta text-muted-foreground").children(item.id)),
                            Button(h, { onPress: send.ClickedOpen({ id: item.id }), size: "sm", busy: model.opening === item.id, disabled: model.saving }).children("Open"),
                          ),
                        ),
                      ),
              }),
        ],
      }),
    )
  },
})

const Alert = <M>(h: Html.H<M>, text: string) => h.p.attr("role", "alert").class("flex items-start gap-2 text-body").children(Icon(h, CircleAlert, { class: "mt-0.5 size-4 shrink-0 text-destructive-text" }), text)
