import { Component, UiSchema, type View } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { Plus, X } from "lucide"

import { Scope } from "#domain/Account"
import {
  ActionSummary,
  countAt,
  decimalExample,
  encodeObject,
  fieldsOf,
  FormDraft,
  groupsOf,
  itemNoun,
  itemSpec,
  problemsAt,
  risky,
  sectionsOf,
  seedDraft,
  unplaced,
  unsupported,
  valueAt,
  withItem,
  withoutItem,
  withValue,
  type FormField,
  type Problem,
  type Spec,
} from "#domain/ActionForm"
import { scopeJson } from "#services/NornHost"
import { Button, Icon, LinkButton, StatusChip } from "#ui"
import { AnswerDiagnostic, define, type Answer, type Answered } from "../../../../../../packages/norn-ui/src/index.ts"
import { AppRoute } from "../../routes.ts"
import { routeCallsFor } from "../calls/RouteCalls.ts"

export const ActionFormState = UiSchema.TaggedEnum({
  Editing: { draft: FormDraft },
  Confirming: { draft: FormDraft },
  Sending: { draft: FormDraft },
  Refused: { draft: FormDraft, reason: Schema.String, diagnostics: Schema.Array(AnswerDiagnostic) },
  Unanswered: { draft: FormDraft },
  AwaitingApproval: { decisionId: Schema.String },
  Committed: {},
})
export type ActionFormState = typeof ActionFormState.Type

export const ActionFormMessage = UiSchema.TaggedEnum({
  UpdatedField: { pointer: Schema.String, value: Schema.NullOr(Schema.String) },
  AddedItem: { pointer: Schema.String },
  RemovedItem: { pointer: Schema.String, index: Schema.Number },
  ClickedSubmit: {},
  ClickedReview: {},
  ClickedConfirm: {},
  ClickedBack: {},
  ClickedRetry: {},
  ClickedAnother: {},
})

export const ActionFormProps = Schema.Struct({ scope: Scope, action: ActionSummary, seed: Schema.Record(Schema.String, Schema.String) })
export type ActionFormProps = typeof ActionFormProps.Type

export const CALL_OUTCOME_UNKNOWN = "Couldn't confirm this was saved: the cell's answer was lost, so it may or may not have happened. Retry sends the same values again."

const refusalReason = (answer: Answer): string =>
  answer.message !== undefined && answer.message !== "" ? answer.message : answer.code === undefined ? "The cell refused this change." : `The cell refused this change (${answer.code}).`

type Ctx = { readonly props: ActionFormProps; readonly state: { readonly draft: FormDraft } }

const encoded = ({ props, state }: Ctx): string => encodeObject(fieldsOf(props.action.inputSchema), state.draft)
const edited = (draft: FormDraft, message: { readonly _tag: string }): FormDraft => {
  if (message._tag === "UpdatedField" && "pointer" in message && "value" in message && typeof message.pointer === "string" && (typeof message.value === "string" || message.value === null)) return withValue(draft, message.pointer, message.value)
  if (message._tag === "AddedItem" && "pointer" in message && typeof message.pointer === "string") return withItem(draft, message.pointer)
  if (message._tag === "RemovedItem" && "pointer" in message && "index" in message && typeof message.pointer === "string" && typeof message.index === "number") return withoutItem(draft, message.pointer, message.index)
  return draft
}

const editing = ({ state, message }: { readonly state: { readonly draft: FormDraft }; readonly message: { readonly _tag: string } }) => ActionFormState.Editing({ draft: edited(state.draft, message) })

const makeActionForm = (actionId: string) =>
  define({
    name: "ActionForm",
    props: ActionFormProps,
    state: ActionFormState,
    message: ActionFormMessage,
    calls: { submit: { actionId, version: "current", capability: actionId } },
    initial: "Editing",
    pending: { Sending: { awaits: "submit", deadlineMs: 15_000 } },
    terminal: ["Committed", "AwaitingApproval"],
    error: ["Refused", "Unanswered"],
  })({
    initial: ({ props }) => ActionFormState.Editing({ draft: seedDraft(props.seed) }),
    on: {
      Editing: {
        UpdatedField: { target: "Editing", next: editing },
        AddedItem: { target: "Editing", next: editing },
        RemovedItem: { target: "Editing", next: editing },
        ClickedSubmit: { target: "Sending", next: ({ state }) => ActionFormState.Sending({ draft: state.draft }), start: { call: "submit", input: encoded } },
        ClickedReview: { target: "Confirming", next: ({ state }) => ActionFormState.Confirming({ draft: state.draft }) },
      },
      Confirming: {
        ClickedConfirm: { target: "Sending", next: ({ state }) => ActionFormState.Sending({ draft: state.draft }), start: { call: "submit", input: encoded } },
        ClickedBack: { target: "Editing", next: ({ state }) => ActionFormState.Editing({ draft: state.draft }) },
      },
      Refused: {
        UpdatedField: { target: "Editing", next: editing },
        AddedItem: { target: "Editing", next: editing },
        RemovedItem: { target: "Editing", next: editing },
        ClickedSubmit: { target: "Sending", next: ({ state }) => ActionFormState.Sending({ draft: state.draft }), start: { call: "submit", input: encoded } },
        ClickedReview: { target: "Confirming", next: ({ state }) => ActionFormState.Confirming({ draft: state.draft }) },
      },
      Unanswered: {
        ClickedRetry: { target: "Sending", next: ({ state }) => ActionFormState.Sending({ draft: state.draft }), start: { call: "submit", input: encoded } },
        ClickedBack: { target: "Editing", next: ({ state }) => ActionFormState.Editing({ draft: state.draft }) },
      },
      Committed: {
        ClickedAnother: { target: "Editing", next: ({ props }) => ActionFormState.Editing({ draft: seedDraft(props.seed) }) },
      },
    },
    outcomes: {
      Sending: {
        accepted: { target: "Committed", next: () => ActionFormState.Committed() },
        refused: { target: "Refused", next: ({ state, message }) => ActionFormState.Refused({ draft: state.draft, reason: refusalReason(message), diagnostics: message.diagnostics ?? [] }) },
        pending_approval: { target: "AwaitingApproval", next: ({ message }) => ActionFormState.AwaitingApproval({ decisionId: message.decisionId ?? "" }) },
        network_failure: { target: "Unanswered", next: ({ state }) => ActionFormState.Unanswered({ draft: state.draft }) },
        not_served: { target: "Unanswered", next: ({ state }) => ActionFormState.Unanswered({ draft: state.draft }) },
        timeout: { target: "Unanswered", next: ({ state }) => ActionFormState.Unanswered({ draft: state.draft }) },
      },
    },
  })

export type ActionFormScreen = ReturnType<typeof makeActionForm>

const CONTROL = "h-9 w-full min-w-0 rounded-(--radius-search) border border-input bg-background px-3 text-body text-foreground shadow-control outline-none placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-ring aria-invalid:border-destructive read-only:bg-muted read-only:text-muted-foreground"

type Msg = typeof ActionFormMessage.Type
type H = Html.H<Msg | Answered>

const update = (pointer: string, value: string | null): Msg => ActionFormMessage.UpdatedField({ pointer, value })

const inputType = (spec: Spec): string => {
  switch (spec.kind) {
    case "date":
      return "date"
    case "time":
      return "time"
    case "date-time":
      return "datetime-local"
    default:
      return "text"
  }
}

const Leaf = (h: H, field: FormField, value: string, editable: boolean, locked: boolean, invalid: boolean) => {
  const spec = field.spec
  const id = `field${field.pointer.replaceAll("/", "-")}`
  if (spec.kind === "choice" || spec.kind === "boolean") {
    const values = spec.kind === "choice" ? spec.values : ["true", "false"]
    return h.select
      .attr("id", id)
      .attr("name", field.pointer)
      .attr("aria-invalid", invalid ? "true" : "false")
      .prop("value", value)
      .prop("disabled", !editable || locked)
      .class(CONTROL)
      .on("change", ({ value: next }) => update(field.pointer, next))
      .children(h.option.attr("value", "").children("Choose…"), values.map((option) => h.option.key(option).attr("value", option).children(spec.kind === "boolean" ? (option === "true" ? "Yes" : "No") : option)))
  }
  if (spec.kind === "json") {
    return h.textarea
      .attr("id", id)
      .attr("name", field.pointer)
      .attr("rows", "3")
      .attr("aria-invalid", invalid ? "true" : "false")
      .prop("value", value)
      .prop("readOnly", !editable || locked)
      .class(CONTROL, "h-auto py-2 font-mono")
      .on("input", ({ value: next }) => update(field.pointer, next))
  }
  return h.input
    .attr("id", id)
    .attr("name", field.pointer)
    .attr("type", inputType(spec))
    .attr("inputmode", spec.kind === "integer" ? "numeric" : spec.kind === "number" || spec.kind === "decimal" ? "decimal" : "text")
    .attr("placeholder", spec.kind === "decimal" ? decimalExample(spec.scale) : "")
    .attr("aria-invalid", invalid ? "true" : "false")
    .prop("value", value)
    .prop("readOnly", !editable || locked || spec.kind === "fixed")
    .class(CONTROL)
    .on("input", ({ value: next }) => update(field.pointer, next))
}

interface RowOptions {
  readonly draft: FormDraft
  readonly problems: readonly Problem[]
  readonly editable: boolean
  readonly seed: Readonly<Record<string, string>>
}

const FieldRow = (h: H, field: FormField, options: RowOptions): View.Content<Msg | Answered> => {
  const spec = field.spec
  const problems = problemsAt(options.problems, field.pointer)
  const locked = options.seed[field.name] !== undefined && field.pointer === `/${field.name}`
  const raw = options.draft.values[field.pointer]
  const isNull = raw === null
  const label = h.span.class("text-meta text-muted-foreground").children(field.label, field.required ? h.span.attr("aria-hidden", "true").class("text-destructive-text").children(" *") : null)
  const errors = problems.length === 0 ? null : h.ul.class("text-meta text-destructive-text").children(problems.map((problem, index) => h.li.key(String(index)).children(problem.message)))
  const description = field.description === null ? null : h.p.class("text-meta text-muted-foreground").children(field.description)
  const noValue = field.nullable && !locked
    ? h.label.class("inline-flex items-center gap-1.5 text-meta text-muted-foreground").children(
        h.input.attr("type", "checkbox").prop("checked", isNull).prop("disabled", !options.editable).on("change", ({ checked }) => update(field.pointer, checked ? null : "")),
        "No value",
      )
    : null
  if (spec.kind === "object") {
    return h.fieldset.key(field.pointer).attr("data-field", field.pointer).class("flex flex-col gap-3 rounded-(--radius-well) border border-line p-3").children(
      h.legend.class("px-1 text-meta text-muted-foreground").children(field.label),
      description,
      noValue,
      isNull ? null : fieldsOf(spec.node, field.pointer).map((child) => FieldRow(h, child, options)),
      errors,
    )
  }
  if (spec.kind === "array") {
    const item = itemSpec(spec)
    const noun = itemNoun(spec.itemTitle, field.label)
    const count = countAt(options.draft, field.pointer)
    return h.fieldset.key(field.pointer).attr("data-field", field.pointer).class("flex flex-col gap-2 rounded-(--radius-well) border border-line p-3").children(
      h.legend.class("px-1 text-meta text-muted-foreground").children(field.label),
      description,
      h.ol.class("flex flex-col gap-2").children(
        Array.from({ length: count }, (_, index) => {
          const at = `${field.pointer}/${index}`
          const inner: FormField = { name: String(index), label: `${noun.charAt(0).toUpperCase()}${noun.slice(1)} ${index + 1}`, description: null, pointer: at, required: true, nullable: false, spec: item }
          return h.li.key(at).class("flex items-start gap-2").children(
            h.div.class("min-w-0 flex-1").children(FieldRow(h, inner, options)),
            options.editable ? Button(h, { onPress: ActionFormMessage.RemovedItem({ pointer: field.pointer, index }), variant: "ghost", size: "sm" }).attr("aria-label", `Remove ${noun} ${index + 1}`).children(Icon(h, X, { class: "size-3.5" })) : null,
          )
        }),
      ),
      options.editable ? Button(h, { onPress: ActionFormMessage.AddedItem({ pointer: field.pointer }), size: "sm" }).class("w-fit").children(Icon(h, Plus, { class: "size-3.5" }), `Add ${noun}`) : null,
      errors,
    )
  }
  return h.div.key(field.pointer).attr("data-field", field.pointer).class("flex min-w-0 flex-col gap-1.5").children(
    h.label.attr("for", `field${field.pointer.replaceAll("/", "-")}`).class("flex items-baseline gap-2").children(label, spec.kind === "decimal" && spec.unit !== null ? h.span.class("text-meta text-muted-foreground").children(spec.unit) : null),
    isNull ? h.p.class("text-body text-muted-foreground").children("No value") : Leaf(h, field, valueAt(options.draft, field) ?? "", options.editable, locked, problems.length > 0),
    noValue,
    description,
    errors,
  )
}

const draftOf = (state: ActionFormState): FormDraft | undefined =>
  state._tag === "Editing" || state._tag === "Confirming" || state._tag === "Sending" || state._tag === "Refused" || state._tag === "Unanswered" ? state.draft : undefined

const ActionFormBody = (h: H, props: ActionFormProps, state: ActionFormState) => {
  const action = props.action
  const fields = fieldsOf(action.inputSchema)
  const blocked = unsupported(fields)
  const draft = draftOf(state)
  if (state._tag === "Committed") {
    return [
      h.div.attr("role", "status").class("flex flex-col gap-3 rounded-(--radius-well) border border-tone-green/30 bg-tone-green/8 p-3 text-body").children(
        h.p.children(`${action.title}: done. The cell committed the change.`),
        Button(h, { onPress: ActionFormMessage.ClickedAnother(), size: "sm" }).class("w-fit").children("Start another"),
      ),
    ]
  }
  if (state._tag === "AwaitingApproval") {
    return [
      h.div.attr("role", "status").class("flex flex-col gap-3 rounded-(--radius-well) border border-tone-amber/40 bg-tone-amber/8 p-3 text-body").children(
        h.p.children("This change waits on an approval. Nothing is changed until a decider approves it; then you run it from your requests."),
        h.div.class("flex flex-wrap items-center gap-2").children(
          StatusChip(h, "warning").children("Waiting for approval"),
          LinkButton(h, { href: AppRoute.Decisions.href({ search: {} }), size: "sm" }).children("See your requests"),
        ),
      ),
    ]
  }
  if (draft === undefined) return []
  const problems: readonly Problem[] = state._tag === "Refused" ? state.diagnostics : []
  const editable = state._tag === "Editing" || state._tag === "Refused"
  const options: RowOptions = { draft, problems, editable, seed: props.seed }
  const loose = unplaced(problems, fields, draft)
  const submit = risky(action) ? ActionFormMessage.ClickedReview() : ActionFormMessage.ClickedSubmit()
  return [
    blocked === null
      ? null
      : h.p.attr("role", "alert").class("rounded-(--radius-well) border border-line bg-muted/50 p-3 text-body").children(`Studio can't build a form for this action yet (${blocked}). It's listed so you know it exists.`),
    h.form
      .attr("novalidate", "")
      .attr("aria-label", action.title)
      .class("flex flex-col gap-4")
      .on("submit", submit)
      .children(
        sectionsOf(fields, groupsOf(action.inputSchema)).map((section) =>
          h.section.key(section.id ?? "rest").class("flex flex-col gap-3").children(
            section.title === null ? null : h.h3.class("text-body text-foreground").children(section.title),
            section.fields.map((field) => FieldRow(h, field, options)),
          ),
        ),
        state._tag === "Refused"
          ? h.div.attr("role", "alert").class("flex flex-col gap-1.5 rounded-(--radius-well) border border-destructive/30 bg-destructive/5 p-3 text-body text-destructive-text").children(
              h.p.children(state.reason),
              loose.length === 0 ? null : h.ul.class("list-disc ps-5 text-meta").children(loose.map((problem, index) => h.li.key(String(index)).children(problem.message))),
            )
          : null,
        state._tag === "Unanswered"
          ? h.div.attr("role", "alert").class("flex flex-wrap items-center gap-2 text-body text-muted-foreground").children(
              CALL_OUTCOME_UNKNOWN,
              Button(h, { onPress: ActionFormMessage.ClickedRetry(), size: "sm" }).children("Retry"),
              Button(h, { onPress: ActionFormMessage.ClickedBack(), size: "sm", variant: "ghost" }).children("Edit"),
            )
          : null,
        state._tag === "Confirming"
          ? h.div.attr("role", "alertdialog").attr("aria-label", "Confirm").class("flex flex-col gap-3 rounded-(--radius-well) border border-destructive/30 bg-destructive/5 p-3 text-body").children(
              h.p.children(action.uiEffects.irreversible ? "This can't be undone. Send it?" : "This removes or overwrites data. Send it?"),
              h.div.class("flex flex-wrap gap-2").children(
                Button(h, { onPress: ActionFormMessage.ClickedConfirm(), variant: "destructive", size: "sm" }).children(action.title),
                Button(h, { onPress: ActionFormMessage.ClickedBack(), size: "sm" }).children("Back"),
              ),
            )
          : null,
        state._tag === "Editing" || state._tag === "Refused" || state._tag === "Sending"
          ? h.div.class("flex flex-wrap gap-2").children(
              Button(h, { onPress: submit, variant: "primary", busy: state._tag === "Sending", disabled: blocked !== null }).children(state._tag === "Sending" ? "Sending…" : action.title),
            )
          : null,
      ),
  ]
}

const forms = new Map<string, ReturnType<typeof provideForm>>()

const provideForm = (actionId: string) => {
  const screen = makeActionForm(actionId)
  const view = Html.component(screen.logic).make({
    view: (h, state) => h.div.attr("data-screen", "ActionForm").attr("data-action", actionId).attr("data-state", state._tag).class("flex flex-col gap-4").children(ActionFormBody(h, h.props, state)),
  })
  return { screen, form: Component.provide(view, { key: (props: ActionFormProps) => scopeJson(props.scope), layer: routeCallsFor }) }
}

export const actionFormFor = (actionId: string): ReturnType<typeof provideForm> => {
  const known = forms.get(actionId)
  if (known !== undefined) return known
  const made = provideForm(actionId)
  forms.set(actionId, made)
  return made
}
