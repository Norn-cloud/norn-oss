import { Command, Component, Subscription, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema, Stream } from "effect"
import { Play } from "lucide"

import { Scope } from "#domain/Account"
import { scopeJson } from "#services/NornHost"
import { Button, Icon } from "#ui"
import { define, type Answer } from "../../../../../../packages/norn-ui/src/index.ts"
import { AppNavigation } from "../../navigation.ts"
import { routeCallsFor, START_RUN } from "../calls/RouteCalls.ts"

export const StartRunState = UiSchema.TaggedEnum({
  Ready: { runId: Schema.String },
  Starting: { runId: Schema.String },
  Started: { runId: Schema.String },
  Refused: { reason: Schema.String },
  Unanswered: { runId: Schema.String },
})

export const StartRunMessage = UiSchema.TaggedEnum({
  ClickedStart: {},
  ClickedRetry: {},
})

export const StartRunProps = Schema.Struct({
  scope: Scope,
  flow: Schema.String,
  label: Schema.String,
  variant: Schema.Literals(["primary", "outline"]),
})

export const newRunId = (): string => `run_${crypto.randomUUID()}`

export const refusalWords = (answer: Answer, fallback: string): string =>
  answer.message !== undefined && answer.message !== "" ? answer.message : answer.code === undefined ? fallback : `${fallback} (${answer.code})`

export const StartRunScreen = define({
  name: "StartRun",
  props: StartRunProps,
  state: StartRunState,
  message: StartRunMessage,
  calls: { start: { actionId: START_RUN, version: "1", capability: START_RUN } },
  initial: "Ready",
  pending: { Starting: { awaits: "start", deadlineMs: 15_000 } },
  terminal: ["Started"],
  error: ["Refused", "Unanswered"],
})({
  initial: () => StartRunState.Ready({ runId: newRunId() }),
  on: {
    Ready: {
      ClickedStart: {
        target: "Starting",
        next: ({ state }) => StartRunState.Starting({ runId: state.runId }),
        start: { call: "start", input: ({ props, state }) => ({ flow: props.flow, runId: state.runId }) },
      },
    },
    Refused: {
      ClickedRetry: { target: "Ready", next: () => StartRunState.Ready({ runId: newRunId() }) },
    },
    Unanswered: {
      ClickedStart: {
        target: "Starting",
        next: ({ state }) => StartRunState.Starting({ runId: state.runId }),
        start: { call: "start", input: ({ props, state }) => ({ flow: props.flow, runId: state.runId }) },
      },
    },
  },
  outcomes: {
    Starting: {
      accepted: { target: "Started", next: ({ state }) => StartRunState.Started({ runId: state.runId }) },
      refused: { target: "Refused", next: ({ message }) => StartRunState.Refused({ reason: refusalWords(message, "The cell refused to start this run.") }) },
      pending_approval: { target: "Refused", next: () => StartRunState.Refused({ reason: "Starting this flow waits on an approval." }) },
      network_failure: { target: "Unanswered", next: ({ state }) => StartRunState.Unanswered({ runId: state.runId }) },
      not_served: { target: "Refused", next: () => StartRunState.Refused({ reason: "This cell doesn't serve runs yet." }) },
      timeout: { target: "Unanswered", next: ({ state }) => StartRunState.Unanswered({ runId: state.runId }) },
    },
  },
})

export const StartRunHostMessage = UiSchema.TaggedEnum({
  ReachedStarted: { runId: Schema.String },
})

const openRun = (runId: string) => Stream.make(StartRunHostMessage.ReachedStarted({ runId }))

export const StartRunView = Html.component(StartRunScreen.logic, { message: StartRunHostMessage }).make({
  update: {
    ReachedStarted: ($, { runId }) => $.run(AppNavigation.Run.push({ params: { id: runId } }).pipe(Command.asNoop)),
  },
  subscriptions: ({ model }) => [model._tag === "Started" && Subscription.make("open-run", [model.runId], ([runId]) => openRun(runId))],
  view: (h, state) => {
    const variant = h.props.variant
    const button = (busy: boolean, text: string) =>
      Button(h, { onPress: StartRunMessage.ClickedStart(), variant, size: "sm", busy }).children(Icon(h, Play, { class: "size-3.5" }), text)
    return h.span.attr("data-screen", "StartRun").class("inline-flex flex-wrap items-center gap-2").children(
      StartRunState.match(state, {
        Ready: () => button(false, h.props.label),
        Starting: () => button(true, h.props.label),
        Started: () => button(true, "Opening the run…"),
        Refused: ({ reason }) =>
          h.span.attr("role", "alert").class("inline-flex flex-wrap items-center gap-2 text-meta text-destructive-text").children(
            reason,
            Button(h, { onPress: StartRunMessage.ClickedRetry(), size: "sm", variant: "ghost" }).children("Back"),
          ),
        Unanswered: () =>
          h.span.attr("role", "alert").class("inline-flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
            "The cell did not answer; the run may have started.",
            button(false, "Try again"),
          ),
      }),
    )
  },
})

export const StartRun = Component.provide(StartRunView, { key: (props) => scopeJson(props.scope), layer: routeCallsFor })
