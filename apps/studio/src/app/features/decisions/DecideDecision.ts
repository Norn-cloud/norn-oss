import { Command, Component, Subscription, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema, Stream } from "effect"
import { Clock } from "lucide"

import { Scope } from "#domain/Account"
import { Decision, flowTitle, needsConfirm, remaining, RISK_LABEL, stepTitle, urgent, type Risk } from "#domain/Decisions"
import { scopeJson } from "#services/NornHost"
import { Button, Drawer, Icon, StatusChip, type Tone } from "#ui"
import { AnswerDiagnostic, define, type Answer } from "../../../../../../packages/norn-ui/src/index.ts"
import { AppNavigation } from "../../navigation.ts"
import { DECIDE, routeCallsFor } from "../calls/RouteCalls.ts"

const Choice = Schema.NullOr(Schema.String)
const Draft = { choice: Choice, note: Schema.String }
const Chosen = { choice: Schema.String, note: Schema.String }

export const RefusalKind = Schema.Literals(["refused", "gone", "resolved", "expired"])
export type RefusalKind = typeof RefusalKind.Type

export const DecideState = UiSchema.TaggedEnum({
  Choosing: Draft,
  Confirming: Chosen,
  Sending: Chosen,
  Refused: { ...Chosen, kind: RefusalKind, reason: Schema.String, diagnostics: Schema.Array(AnswerDiagnostic) },
  Failed: Chosen,
  AwaitingApproval: {},
  Leaving: Draft,
  Decided: { choice: Schema.String },
  Closed: {},
})
export type DecideState = typeof DecideState.Type

export const DecideMessage = UiSchema.TaggedEnum({
  PickedChoice: { choice: Schema.String },
  UpdatedNote: { note: Schema.String },
  ClickedDecide: {},
  ClickedReview: {},
  ClickedConfirm: {},
  ClickedBack: {},
  ClickedRetry: {},
  RequestedClose: {},
  RequestedCloseUntouched: {},
  ClickedStay: {},
  ClickedLeave: {},
})

export const DecideProps = Schema.Struct({ scope: Scope, decision: Decision, nowMs: Schema.NullOr(Schema.Number) })

const refusalKind = (answer: Answer): RefusalKind =>
  answer.code === "decision.not_found" ? "gone" : answer.code === "decision.resolved" ? "resolved" : answer.code === "decision.expired" ? "expired" : "refused"

const REFUSAL_FALLBACK: Readonly<Record<RefusalKind, string>> = {
  gone: "This decision isn't waiting on you any more: it was withdrawn, or you're not one of its deciders.",
  resolved: "Someone else decided this first.",
  expired: "This decision expired before your answer arrived.",
  refused: "The cell refused this decision.",
}

const refused = (answer: Answer, chosen: { readonly choice: string; readonly note: string }) => {
  const kind = refusalKind(answer)
  const reason = answer.message !== undefined && answer.message !== "" ? answer.message : REFUSAL_FALLBACK[kind]
  return DecideState.Refused({ ...chosen, kind, reason, diagnostics: answer.diagnostics ?? [] })
}

const chosen = (state: { readonly choice: string | null; readonly note: string }) => ({ choice: state.choice ?? "", note: state.note })
const decideInput = ({ props, state }: { readonly props: { readonly decision: Decision }; readonly state: { readonly choice: string | null; readonly note: string } }) =>
  ({ id: props.decision.id, choice: state.choice ?? "", note: state.note })

const picked = ({ state, message }: { readonly state: { readonly note: string }; readonly message: { readonly choice: string } }) => DecideState.Choosing({ choice: message.choice, note: state.note })
const noted = ({ state, message }: { readonly state: { readonly choice: string | null }; readonly message: { readonly note: string } }) => DecideState.Choosing({ choice: state.choice, note: message.note })
const leaving = ({ state }: { readonly state: { readonly choice: string | null; readonly note: string } }) => DecideState.Leaving({ choice: state.choice, note: state.note })

export const DecideDecision = define({
  name: "DecideDecision",
  props: DecideProps,
  state: DecideState,
  message: DecideMessage,
  calls: { decide: { actionId: DECIDE, version: "1", capability: DECIDE } },
  initial: "Choosing",
  pending: { Sending: { awaits: "decide", deadlineMs: 15_000 } },
  terminal: ["Decided", "AwaitingApproval", "Closed"],
  error: ["Refused", "Failed"],
})({
  initial: () => DecideState.Choosing({ choice: null, note: "" }),
  on: {
    Choosing: {
      PickedChoice: { target: "Choosing", next: picked },
      UpdatedNote: { target: "Choosing", next: noted },
      ClickedDecide: { target: "Sending", next: ({ state }) => DecideState.Sending(chosen(state)), start: { call: "decide", input: decideInput } },
      ClickedReview: { target: "Confirming", next: ({ state }) => DecideState.Confirming(chosen(state)) },
      RequestedClose: { target: "Leaving", next: leaving },
      RequestedCloseUntouched: { target: "Closed", next: () => DecideState.Closed() },
    },
    Confirming: {
      PickedChoice: { target: "Choosing", next: picked },
      UpdatedNote: { target: "Choosing", next: noted },
      ClickedConfirm: { target: "Sending", next: ({ state }) => DecideState.Sending(chosen(state)), start: { call: "decide", input: decideInput } },
      ClickedBack: { target: "Choosing", next: ({ state }) => DecideState.Choosing(chosen(state)) },
      RequestedClose: { target: "Leaving", next: leaving },
    },
    Refused: {
      PickedChoice: { target: "Choosing", next: picked },
      UpdatedNote: { target: "Choosing", next: noted },
      ClickedDecide: { target: "Sending", next: ({ state }) => DecideState.Sending(chosen(state)), start: { call: "decide", input: decideInput } },
      ClickedReview: { target: "Confirming", next: ({ state }) => DecideState.Confirming(chosen(state)) },
      RequestedClose: { target: "Leaving", next: leaving },
      RequestedCloseUntouched: { target: "Closed", next: () => DecideState.Closed() },
    },
    Failed: {
      PickedChoice: { target: "Choosing", next: picked },
      UpdatedNote: { target: "Choosing", next: noted },
      ClickedRetry: { target: "Sending", next: ({ state }) => DecideState.Sending(chosen(state)), start: { call: "decide", input: decideInput } },
      RequestedClose: { target: "Leaving", next: leaving },
    },
    AwaitingApproval: {
      RequestedCloseUntouched: { target: "Closed", next: () => DecideState.Closed() },
    },
    Decided: {
      RequestedCloseUntouched: { target: "Closed", next: () => DecideState.Closed() },
    },
    Leaving: {
      ClickedStay: { target: "Choosing", next: ({ state }) => DecideState.Choosing({ choice: state.choice, note: state.note }) },
      ClickedLeave: { target: "Closed", next: () => DecideState.Closed() },
    },
  },
  outcomes: {
    Sending: {
      accepted: { target: "Decided", next: ({ state }) => DecideState.Decided({ choice: state.choice }) },
      refused: { target: "Refused", next: ({ state, message }) => refused(message, state) },
      pending_approval: { target: "AwaitingApproval", next: () => DecideState.AwaitingApproval() },
      network_failure: { target: "Failed", next: ({ state }) => DecideState.Failed(chosen(state)) },
      not_served: { target: "Failed", next: ({ state }) => DecideState.Failed(chosen(state)) },
      timeout: { target: "Failed", next: ({ state }) => DecideState.Failed(chosen(state)) },
    },
  },
})

export const DecideHostMessage = UiSchema.TaggedEnum({
  ReachedClosed: {},
})

const RISK_TONE: Readonly<Record<Risk, Tone>> = { low: "success", medium: "warning", high: "danger" }

export const RiskChip = <M>(h: Html.H<M>, risk: Risk) => StatusChip(h, RISK_TONE[risk]).attr("data-risk", risk).children(RISK_LABEL[risk])

export const Countdown = <M>(h: Html.H<M>, expiresAtMs: number, nowMs: number | null) => {
  if (nowMs === null) return null
  const left = remaining(expiresAtMs, nowMs)
  return h.span
    .attr("title", `Decide by ${new Date(expiresAtMs).toLocaleString("en-US", { dateStyle: "medium", timeStyle: "short" })}`)
    .class("inline-flex items-center gap-1 text-meta tabular-nums", left === null || urgent(expiresAtMs, nowMs) ? "text-destructive-text" : "text-muted-foreground")
    .children(Icon(h, Clock, { class: "size-3" }), left === null ? "Expired" : `${left} left`)
}

const isDirty = (state: DecideState): boolean => {
  switch (state._tag) {
    case "Choosing":
      return state.choice !== null || state.note !== ""
    case "Confirming":
    case "Failed":
      return true
    case "Refused":
      return state.kind === "refused"
    default:
      return false
  }
}

const closedStream = Stream.make(DecideHostMessage.ReachedClosed())

const labelOf = (decision: Decision, choice: string): string => decision.options.find((option) => option.id === choice)?.label ?? choice

export const DecideDecisionView = Html.component(DecideDecision.logic, { message: DecideHostMessage }).make({
  update: {
    ReachedClosed: ($) => $.run(AppNavigation.Decisions.replace({ search: {} }).pipe(Command.asNoop)),
  },
  subscriptions: ({ model }) => [model._tag === "Closed" && Subscription.make("closed", closedStream)],
  view: (h, state) => {
    const decision = h.props.decision
    const close = isDirty(state) ? DecideMessage.RequestedClose() : DecideMessage.RequestedCloseUntouched()
    const choice = state._tag === "Choosing" || state._tag === "Confirming" || state._tag === "Refused" || state._tag === "Failed" || state._tag === "Leaving" || state._tag === "Sending" ? state.choice : null
    const note = state._tag === "Choosing" || state._tag === "Confirming" || state._tag === "Refused" || state._tag === "Failed" || state._tag === "Leaving" || state._tag === "Sending" ? state.note : ""
    const option = decision.options.find((candidate) => candidate.id === choice)
    const editable = state._tag === "Choosing" || state._tag === "Confirming" || state._tag === "Failed" || (state._tag === "Refused" && state.kind === "refused")
    const decideMessage = option !== undefined && needsConfirm(decision, option) ? DecideMessage.ClickedReview() : DecideMessage.ClickedDecide()
    const agentPick = decision.agentPick ?? null
    return Drawer(h, {
      open: true,
      title: decision.question,
      description: `${flowTitle(decision)} · ${stepTitle(decision)}`,
      onRequestOpen: close,
      onRequestClose: close,
      children: [
        h.div.attr("data-screen", "DecideDecision").attr("data-state", state._tag).class("flex flex-col gap-4").children(
          h.div.class("flex flex-wrap items-center gap-3").children(RiskChip(h, decision.risk), Countdown(h, decision.expiresAtMs, h.props.nowMs)),
          h.fieldset.class("flex flex-col gap-1.5").attr("aria-label", "Options").children(
            h.legend.class("pb-1 text-meta text-muted-foreground").children("Choose"),
            decision.options.map((candidate) =>
              h.label
                .key(candidate.id)
                .attr("data-option", candidate.id)
                .class("flex min-h-11 cursor-pointer items-center gap-3 rounded-(--radius-row) border border-line px-3 py-2 text-body has-checked:border-ring has-checked:bg-accent")
                .children(
                  h.input
                    .attr("type", "radio")
                    .attr("name", `choice-${decision.id}`)
                    .attr("value", candidate.id)
                    .prop("checked", choice === candidate.id)
                    .prop("disabled", !editable)
                    .on("change", DecideMessage.PickedChoice({ choice: candidate.id })),
                  h.span.class("min-w-0 flex-1").children(candidate.label),
                  agentPick === candidate.id ? h.span.class("text-meta text-muted-foreground").children("Suggested") : null,
                ),
            ),
          ),
          h.label.class("flex flex-col gap-1.5").children(
            h.span.class("text-meta text-muted-foreground").children("Note"),
            h.textarea
              .attr("name", "note")
              .attr("rows", "3")
              .prop("value", note)
              .prop("disabled", !editable)
              .class("min-h-20 w-full rounded-(--radius-search) border border-input bg-background px-3 py-2 text-body outline-none focus-visible:outline-2 focus-visible:outline-ring")
              .on("input", ({ value }) => DecideMessage.UpdatedNote({ note: value })),
          ),
          DecideState.match(state, {
            Choosing: () => Button(h, { onPress: decideMessage, variant: "primary", disabled: option === undefined }).children("Decide"),
            Confirming: ({ choice: picked }) =>
              h.div.attr("role", "alertdialog").attr("aria-label", "Confirm the decision").class("flex flex-col gap-3 rounded-(--radius-well) border border-tone-amber/40 bg-tone-amber/8 p-3 text-body").children(
                h.p.children(`Choose "${labelOf(decision, picked)}"? ${decision.risk === "high" ? "This is a high-risk decision." : "This option makes a change."}`),
                h.div.class("flex flex-wrap gap-2").children(
                  Button(h, { onPress: DecideMessage.ClickedConfirm(), variant: "primary", size: "sm" }).children("Confirm"),
                  Button(h, { onPress: DecideMessage.ClickedBack(), size: "sm" }).children("Back"),
                ),
              ),
            Sending: () => Button(h, { onPress: DecideMessage.ClickedDecide(), variant: "primary", busy: true }).children("Deciding…"),
            Refused: ({ kind, reason, diagnostics }) =>
              h.div.attr("role", "alert").class("flex flex-col gap-2 rounded-(--radius-well) border border-destructive/30 bg-destructive/5 p-3 text-body text-destructive-text").children(
                h.p.children(reason),
                diagnostics.length === 0 ? null : h.ul.class("list-disc ps-5 text-meta").children(diagnostics.map((diagnostic, index) => h.li.key(String(index)).children(diagnostic.message))),
                kind === "refused" ? Button(h, { onPress: decideMessage, size: "sm", disabled: option === undefined }).children("Decide again") : Button(h, { onPress: close, size: "sm" }).children("Close"),
              ),
            Failed: () =>
              h.div.attr("role", "alert").class("flex flex-wrap items-center gap-2 text-body text-muted-foreground").children(
                "The cell did not answer; your decision may not have been recorded.",
                Button(h, { onPress: DecideMessage.ClickedRetry(), size: "sm" }).children("Try again"),
              ),
            AwaitingApproval: () =>
              h.div.class("flex flex-wrap items-center gap-2").children(StatusChip(h, "warning").children("Waiting for a second approval"), Button(h, { onPress: close, size: "sm" }).children("Close")),
            Leaving: () =>
              h.div.attr("role", "alertdialog").attr("aria-label", "Leave without deciding").class("flex flex-col gap-3 rounded-(--radius-well) border border-line p-3 text-body").children(
                h.p.children("Close without deciding? Your choice and note are not sent."),
                h.div.class("flex flex-wrap gap-2").children(
                  Button(h, { onPress: DecideMessage.ClickedStay(), variant: "primary", size: "sm" }).children("Keep deciding"),
                  Button(h, { onPress: DecideMessage.ClickedLeave(), size: "sm" }).children("Leave"),
                ),
              ),
            Decided: ({ choice: decided }) =>
              h.div.class("flex flex-wrap items-center gap-2").children(StatusChip(h, "success").children(`Decided: ${labelOf(decision, decided)}`), Button(h, { onPress: close, size: "sm" }).children("Close")),
            Closed: () => null,
          }),
        ),
      ],
    })
  },
})

export const DecideDecisionSheet = Component.provide(DecideDecisionView, { key: (props) => scopeJson(props.scope), layer: routeCallsFor })
