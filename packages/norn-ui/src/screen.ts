import { Command, Component } from "@effect/ui"
import { Schema } from "effect"

import type { Machine, MachineEvent, MachineField, MachineState, MachineTransition, ValueType } from "../../norn-react/src/machine/machine.ts"
import { ACTION_OUTCOMES, Answer, type ActionOutcome, NornCall } from "./call.ts"

export interface Cased {
  readonly Type: { readonly _tag: string }
  readonly cases: Readonly<Record<string, { readonly Type: { readonly _tag: string }; readonly fields: Schema.Struct.Fields }>>
}

export type Tagged = { readonly _tag: string }
export type Of<T extends Tagged, K> = Extract<T, { readonly _tag: K }>

export interface ActionRef {
  readonly actionId: string
  readonly version: string
  readonly capability: string
}

export interface Pending<C extends string> {
  readonly awaits: C
  readonly deadlineMs: number
}

export interface Lifecycle<ST extends Tagged> {
  readonly objectType: string
  readonly property: string
  readonly assumes?: { readonly [T in ST["_tag"]]?: readonly string[] }
}

export type Codec<T> = Schema.Codec<T, unknown, never, never>

export interface Spec<Name extends string, ST extends Tagged, Calls extends Readonly<Record<string, ActionRef>>> {
  readonly name: Name
  readonly calls: Calls
  readonly initial: ST["_tag"]
  readonly pending: { readonly [T in ST["_tag"]]?: Pending<keyof Calls & string> }
  readonly terminal?: readonly ST["_tag"][]
  readonly error?: readonly ST["_tag"][]
  readonly lifecycle?: Lifecycle<ST>
}

export interface Context<P, S, Msg> {
  readonly props: P
  readonly state: S
  readonly message: Msg
}

export interface Edge<ST extends Tagged, Ctx, Calls> {
  readonly target: ST["_tag"]
  readonly next: (ctx: Ctx) => ST
  readonly start?: { readonly call: keyof Calls & string; readonly input: (ctx: Ctx) => unknown; readonly action?: (ctx: Ctx) => string }
  readonly syncs?: string
}

type PendingTags<Sp> = Sp extends { readonly pending: infer Pd } ? keyof Pd & string : never
type InitialTag<Sp> = Sp extends { readonly initial: infer I } ? I : never

export interface Body<PT, ST extends Tagged, MT extends Tagged, Calls, Sp> {
  readonly initial: (ctx: { readonly props: PT }) => Of<ST, InitialTag<Sp>>
  readonly on: {
    readonly [T in ST["_tag"]]?: {
      readonly [G in MT["_tag"]]?: Edge<ST, Context<PT, Of<ST, T>, Of<MT, G>>, Calls>
    }
  }
  readonly outcomes: {
    readonly [T in PendingTags<Sp>]: {
      readonly [O in ActionOutcome]: Edge<ST, Context<PT, Of<ST, T>, Answer>, Calls>
    }
  }
}

export const Answered = Schema.TaggedStruct("NornAnswered", { call: Schema.String, answer: Answer })
export type Answered = typeof Answered.Type

const isAnswered = (message: { readonly _tag: string }): message is Answered => message._tag === "NornAnswered"

function valueType(schema: unknown): ValueType {
  const tag = typeof schema === "object" && schema !== null && "ast" in schema && typeof schema.ast === "object" && schema.ast !== null && "_tag" in schema.ast ? schema.ast._tag : undefined
  switch (tag) {
    case "String":
    case "Literal":
    case "TemplateLiteral":
      return "text"
    case "Number":
      return "number"
    case "Boolean":
      return "boolean"
    default:
      return "json"
  }
}

function payloadOf(fields: Schema.Struct.Fields): MachineField[] {
  return Object.entries(fields)
    .filter(([name]) => name !== "_tag")
    .map(([fieldId, schema]) => ({ fieldId, type: valueType(schema), required: true }))
}

export const VIEW_NODE = "view"

export interface Screen<Name extends string, L> {
  readonly name: Name
  readonly logic: L
  readonly machine: Machine
  readonly calls: Readonly<Record<string, ActionRef>>
  readonly events: readonly { readonly eventId: string; readonly payload: readonly MachineField[] }[]
}

export function define<
  const Name extends string,
  PT,
  ST extends { readonly _tag: string },
  MT extends { readonly _tag: string },
  const Calls extends Readonly<Record<string, ActionRef>>,
  const Sp extends Spec<Name, ST, Calls>,
>(spec: Sp & Spec<Name, ST, Calls> & { readonly props: Codec<PT>; readonly state: Cased & Codec<ST>; readonly message: Cased & Codec<MT> }) {
  return (body: Body<PT, ST, MT, Calls, Sp>) => {
    const props: Codec<PT> = spec.props
    const model: Codec<ST> = spec.state
    const userMessage: Codec<MT> = spec.message
    const message = Schema.Union([userMessage, Answered])
    const definition = Component.define({ name: spec.name, props, model, message })
    const pendingOf = (tag: string): Pending<string> | undefined => Reflect.get(spec.pending, tag)
    const outcomeTable: object = body.outcomes
    const messageTable: object = body.on
    const edgeOf = (state: ST, msg: MT | Answered): Edge<ST, Context<PT, ST, unknown>, Calls> | undefined => {
      if (isAnswered(msg)) {
        if (pendingOf(state._tag)?.awaits !== msg.call) return undefined
        const byOutcome: Readonly<Record<string, Edge<ST, Context<PT, ST, unknown>, Calls>>> | undefined = Reflect.get(outcomeTable, state._tag)
        return msg.answer.outcome === "answer_moved" ? byOutcome?.["refused"] : byOutcome?.[msg.answer.outcome]
      }
      const byMessage: Readonly<Record<string, Edge<ST, Context<PT, ST, unknown>, Calls>>> | undefined = Reflect.get(messageTable, state._tag)
      return byMessage?.[msg._tag]
    }
    const logic = definition.logic({
      init: ($) => body.initial({ props: $.props }),
      update: ($, msg) => {
        const state = $.model
        const edge = edgeOf(state, msg)
        if (edge === undefined) return $.model
        const ctx = { props: $.props, state, message: isAnswered(msg) ? msg.answer : msg }
        const step = $.set(edge.next(ctx))
        const start = edge.start
        if (start === undefined) return step
        const call = spec.calls[start.call]
        const deadlineMs = pendingOf(edge.target)?.deadlineMs ?? 15_000
        if (call === undefined) return step
        return step.run(
          NornCall.make({ actionId: start.action === undefined ? call.actionId : start.action(ctx), input: JSON.stringify(start.input(ctx)), deadlineMs }).pipe(
            Command.map((answer) => Answered.make({ call: start.call, answer })),
          ),
        )
      },
    })
    const screen: Screen<Name, typeof logic> = { name: spec.name, logic, ...describe(spec, body) }
    return screen
  }
}

function describe(
  spec: Spec<string, Tagged, Readonly<Record<string, ActionRef>>> & { readonly state: Cased; readonly message: Cased },
  body: { readonly on: object; readonly outcomes: object },
): Omit<Screen<string, unknown>, "name" | "logic"> {
  const userEvents = Object.entries(spec.message.cases).map(([eventId, member]) => ({ eventId, payload: payloadOf(member.fields) }))
  const terminal = new Set<string>(spec.terminal ?? [])
  const error = new Set<string>(spec.error ?? [])
  const states: MachineState[] = Object.keys(spec.state.cases).map((stateId) => {
    const pending: Pending<string> | undefined = Reflect.get(spec.pending, stateId)
    if (pending !== undefined) return { stateId, role: "pending", awaits: { kind: "action", bindingId: pending.awaits }, deadlineMs: pending.deadlineMs }
    return { stateId, role: terminal.has(stateId) ? "terminal" : error.has(stateId) ? "error" : "idle" }
  })
  const transitions: MachineTransition[] = []
  const syncs: { transitionId: string; lifecycleTransition: string }[] = []
  const add = (from: string, on: string, edge: { readonly target: string; readonly start?: { readonly call: string }; readonly syncs?: string }) => {
    const transitionId = `${from}--${on}`
    transitions.push({
      transitionId,
      from,
      on,
      target: edge.target,
      ...(edge.start === undefined ? {} : { effects: [{ kind: "start", call: { kind: "action", bindingId: edge.start.call } }] }),
    })
    if (edge.syncs !== undefined) syncs.push({ transitionId, lifecycleTransition: edge.syncs })
  }
  for (const [from, on, edge] of [...edgesOf(body.on), ...edgesOf(body.outcomes)]) add(from, on, edge)
  const outcomeEvents: MachineEvent[] = Object.keys(body.outcomes).length === 0 ? [] : ACTION_OUTCOMES.map((outcome) => ({ eventId: outcome, source: { kind: "outcome", outcome } }))
  const events: MachineEvent[] = [
    ...userEvents.map(({ eventId, payload }) => ({ eventId, source: { kind: "user" as const, nodeId: VIEW_NODE, emits: eventId }, ...(payload.length > 0 ? { payload } : {}) })),
    ...outcomeEvents,
  ]
  const lifecycle = spec.lifecycle
  const machine: Machine = {
    machineVersion: "0.1",
    initialStateId: spec.initial,
    fields: [],
    events,
    states,
    transitions,
    ...(lifecycle === undefined
      ? {}
      : {
          lifecycle: {
            objectType: lifecycle.objectType,
            property: lifecycle.property,
            ...(syncs.length > 0 ? { syncs } : {}),
            ...(lifecycle.assumes === undefined
              ? {}
              : { assumes: Object.entries(lifecycle.assumes).map(([stateId, lifecycleStates]) => ({ stateId, lifecycleStates: [...(lifecycleStates ?? [])] })) }),
          },
        }),
  }
  return { machine, calls: spec.calls, events: userEvents }
}

interface EdgeShape {
  readonly target: string
  readonly start?: { readonly call: string }
  readonly syncs?: string
}

function isEdge(value: unknown): value is EdgeShape {
  return typeof value === "object" && value !== null && "target" in value && typeof value.target === "string"
}

function edgesOf(table: object): [string, string, EdgeShape][] {
  const found: [string, string, EdgeShape][] = []
  for (const [from, row] of Object.entries(table)) {
    if (typeof row !== "object" || row === null) continue
    for (const [on, edge] of Object.entries(row)) if (isEdge(edge)) found.push([from, on, edge])
  }
  return found
}
