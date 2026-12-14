import { Data, Effect } from "effect"
import type { Json } from "../canonical.ts"
import { UI_SDK } from "../../generated/ui-sdk.ts"
import { type CoreWireProgram, coreConstText } from "./core-program.ts"
import { type EnvelopeOptions, envelope } from "./envelope.ts"
import type { LocaleText } from "./labels.ts"
import type { Message } from "./message.ts"

export { isMessage, messageId, msg, type Message } from "./message.ts"

/** User-facing text: a source message (`msg`), or locale-keyed text in older contracts. */
export type Text = Message | LocaleText

type Catalog = typeof UI_SDK.components
/** A UI SDK primitive at the version the checker's catalog pins (`ui-sdk:<component>`). */
export type UiSdkComponent = Extract<keyof Catalog, string>
/** The options of `C` a page may bind: every option that is not a callback or a structure. */
export type UiSdkProp<C extends UiSdkComponent> = Catalog[C]["props"][number]
/** The callbacks of `C`, which a page raises as `user` events that name the node (`emits`). */
export type UiSdkCallback<C extends UiSdkComponent> = Catalog[C]["callbacks"][number]

/** The pinned UI SDK version the checker's catalog names. */
export const UI_SDK_VERSION: string = UI_SDK.version

export type ValueType = "text" | "integer" | "number" | "boolean" | "date" | "timestamp" | "duration" | "json"
export type CallOutcome =
  | "accepted" | "refused" | "pending_approval" | "answer_moved" | "network_failure" | "not_served"
  | "stale" | "subscription_refused" | "timeout" | "cancelled"
export type RefusalCategory = "visibility" | "permission" | "precondition" | "conflict" | "invalid" | "limit" | "internal"
export type StateRole = "idle" | "pending" | "error" | "terminal"
/** A typed CoreProgram expression over `input.fields` and `input.event`. */
export type WidgetExpr = CoreWireProgram

/** A typed boolean widget condition (`norn_ir::WidgetCondition`). */
export interface WidgetCondition {
  readonly expression: CoreWireProgram
  readonly inputs: Readonly<Record<string, unknown>>
}

export interface ArtifactRef { readonly id: string; readonly version: string }
export interface PropertyRef { readonly bindingId: string; readonly propertyId: string }

export interface MachineField {
  readonly fieldId: string
  readonly type: ValueType
  readonly required: boolean
  readonly initial?: Json
}

export type EventSource =
  | { readonly kind: "page_opened" }
  | { readonly kind: "user"; readonly nodeId: string; readonly emits?: string }
  | { readonly kind: "outcome"; readonly outcome: CallOutcome; readonly category?: RefusalCategory; readonly code?: string }
  | { readonly kind: "subscription"; readonly bindingId: string }
  | { readonly kind: "timer"; readonly afterMs: number }

export interface MachineEvent<Id extends string = string> { readonly eventId: Id; readonly source: EventSource; readonly payload?: ReadonlyArray<MachineField> }

export type MachineCall =
  | { readonly kind: "action"; readonly bindingId: string }
  | { readonly kind: "read"; readonly bindingId: string }
  | { readonly kind: "operation"; readonly operationId: string }

export interface MachineState {
  readonly stateId: string
  readonly role: StateRole
  readonly awaits?: MachineCall
  readonly deadlineMs?: number
}

export type MachineEffect =
  | { readonly kind: "start"; readonly call: MachineCall; readonly input?: Readonly<Record<string, WidgetExpr>> }
  | { readonly kind: "cancel" }
  | { readonly kind: "navigate"; readonly itemId: string }

export interface MachineTransition {
  readonly transitionId: string
  readonly from: string
  readonly on: string
  readonly target: string
  readonly guard?: WidgetExpr
  readonly assign?: Readonly<Record<string, WidgetExpr>>
  readonly effects?: ReadonlyArray<MachineEffect>
}

export interface Machine {
  readonly initialStateId: string
  readonly fields?: ReadonlyArray<MachineField>
  readonly events: ReadonlyArray<MachineEvent>
  readonly states: ReadonlyArray<MachineState>
  readonly transitions: ReadonlyArray<MachineTransition>
}

/** Construct a typed constant text CoreProgram for widget expression slots. */
export function literal(text: string): WidgetExpr {
  return coreConstText(text)
}

type TypedMachine<State extends string, Event extends string> = Omit<Machine, "states" | "events" | "initialStateId" | "transitions"> & {
  readonly states: ReadonlyArray<MachineState & { readonly stateId: State }>
  readonly events: ReadonlyArray<MachineEvent<Event>>
  readonly initialStateId: NoInfer<State>
  readonly transitions: ReadonlyArray<MachineTransition & { readonly from: NoInfer<State>; readonly target: NoInfer<State>; readonly on: NoInfer<Event> }>
}

/** Check transition state and event references against the declared machine. */
export function machine<const State extends string, const Event extends string>(spec: TypedMachine<State, Event>): TypedMachine<State, Event> {
  return spec
}

export type Component<State extends string = string> =
  | { readonly kind: "section"; readonly section: { readonly sectionId: string; readonly kind: "section" | "tab"; readonly label: Text; readonly fields: ReadonlyArray<PropertyRef>; readonly order: number } }
  | { readonly kind: "list"; readonly dataBindingId: string; readonly fields: ReadonlyArray<PropertyRef>; readonly selection: "none" | "single" | "multiple"; readonly states?: ReadonlyArray<ListState> }
  | { readonly kind: "detail"; readonly dataBindingId: string }
  | { readonly kind: "form"; readonly formId: string }
  | { readonly kind: "field"; readonly fieldId: string }
  | { readonly kind: "action"; readonly placementId: string }
  | { readonly kind: "navigation"; readonly itemId: string }
  | { readonly kind: "control"; readonly label: Text; readonly input: "trigger" | "choice" | "text" }
  | { readonly kind: "catalog"; readonly entry: { readonly entryId: string; readonly widget?: ArtifactRef }; readonly props?: Readonly<Record<string, WidgetExpr>>; readonly heldIn?: ReadonlyArray<State> }

export type ListState = "loading" | "empty" | "unavailable"
export const LIST_STATES: ReadonlyArray<ListState> = ["loading", "empty", "unavailable"]

export interface WidgetNode<State extends string = string> {
  readonly nodeId: string
  readonly semanticId?: string
  readonly component: Component<State>
  /** UI SDK foundation behaviours (`<area>/<module>`), checked against the pinned catalog. */
  readonly behaviors?: ReadonlyArray<string>
  readonly children?: ReadonlyArray<WidgetNode<State>>
}

/** A UI SDK primitive placed on a page: its bindable options as typed CorePrograms, and the states it is held open in. */
export function uiSdk<C extends UiSdkComponent, const State extends string = never>(
  nodeId: string,
  component: C,
  options: { readonly props?: Partial<Record<UiSdkProp<C>, WidgetExpr>>; readonly heldIn?: ReadonlyArray<State>; readonly behaviors?: ReadonlyArray<string>; readonly children?: ReadonlyArray<WidgetNode<State>> } = {},
): WidgetNode<State> {
  return {
    nodeId,
    component: {
      kind: "catalog",
      entry: { entryId: `ui-sdk:${component}` },
      ...(options.props === undefined ? {} : { props: options.props as Readonly<Record<string, WidgetExpr>> }),
      ...(options.heldIn === undefined ? {} : { heldIn: options.heldIn }),
    },
    ...(options.behaviors === undefined ? {} : { behaviors: options.behaviors }),
    ...(options.children === undefined ? {} : { children: options.children }),
  }
}

/** A person's event from a UI SDK node's callback, typed by the primitive's own callbacks. */
export function fromUiSdk<C extends UiSdkComponent, const Id extends string>(eventId: Id, nodeId: string, _component: C, callback: UiSdkCallback<C>): MachineEvent<Id> {
  return { eventId, source: { kind: "user", nodeId, emits: callback } }
}

/** An outcome event; `code` refines a refusal with a code the bound action declares. */
export function outcome<const Id extends string>(eventId: Id, value: CallOutcome, refine: { readonly category?: RefusalCategory; readonly code?: string } = {}): MachineEvent<Id> {
  return { eventId, source: { kind: "outcome", outcome: value, ...refine } }
}

/** One typed value the host supplies when it opens a page (its route's parameters). */
export interface ContextParam {
  readonly paramId: string
  readonly type: ValueType
  readonly required: boolean
  readonly runtimeKeyOf?: ArtifactRef
}

export interface ContextRead {
  readonly bindingId: string
  readonly pageId: string
  readonly typeParameterId: string
  readonly keyParameterId: string
}

export interface CatalogEntry {
  readonly entryId: string
  readonly label: Text
  readonly trust: "native" | "contract_checked" | "opaque_island"
  readonly framework?: string
  readonly props?: ReadonlyArray<MachineField>
  readonly events?: ReadonlyArray<{ readonly eventId: string; readonly payload?: ReadonlyArray<MachineField> }>
}

export interface Page {
  readonly pageId: string
  readonly name: string
  readonly contextParams?: ReadonlyArray<ContextParam>
  readonly root: WidgetNode
  readonly machine?: Machine
  readonly view?: Json
}

/** Relate every catalog node's heldIn states to the page machine. */
export function page<const State extends string, const Event extends string>(
  spec: Omit<Page, "machine" | "root"> & { readonly machine: TypedMachine<State, Event>; readonly root: WidgetNode<NoInfer<State>> },
): Page {
  return spec
}

export interface ActionBinding {
  readonly bindingId: string
  readonly action: ArtifactRef
  readonly inputMapping?: Readonly<Record<string, WidgetExpr>>
  readonly requiredCapability: string
}

export interface WidgetDef {
  readonly _tag: "Widget"
  readonly id: string
  readonly title: string
  readonly version: string
  readonly pages: ReadonlyArray<Page>
  readonly actionBindings?: ReadonlyArray<ActionBinding>
  readonly contextReads?: ReadonlyArray<ContextRead>
  readonly catalog?: ReadonlyArray<CatalogEntry>
  /** The rest of the contract, as the Rust checker reads it (`dataBindings`, `fields`, `forms`, …). */
  readonly contract?: Readonly<{
    dataBindings?: ReadonlyArray<Json>
    fields?: ReadonlyArray<Json>
    forms?: ReadonlyArray<Json>
    actionPlacements?: ReadonlyArray<Json>
    navigationItems?: ReadonlyArray<Json>
    overrides?: ReadonlyArray<Json>
    catalog?: ReadonlyArray<Json>
  }>
  /** Exact artifacts the contract names (entities and actions), as required dependencies. */
  readonly dependencies?: ReadonlyArray<{ readonly artifactId: string; readonly version: string; readonly kind: "entity" | "action" | "widget" }>
}

export function widget(def: Omit<WidgetDef, "_tag">): WidgetDef {
  return { _tag: "Widget", ...def }
}

export class MissingListStates extends Data.TaggedError("MissingListStates")<{ readonly message: string }> {}

const readsOf = (machine: Machine): ReadonlySet<string> => {
  const calls = [
    ...machine.states.flatMap((state) => (state.awaits === undefined ? [] : [state.awaits])),
    ...machine.transitions.flatMap((transition) => (transition.effects ?? []).flatMap((effect) => (effect.kind === "start" ? [effect.call] : []))),
  ]
  return new Set([
    ...calls.flatMap((call) => (call.kind === "read" ? [call.bindingId] : [])),
    ...machine.events.flatMap((event) => (event.source.kind === "subscription" ? [event.source.bindingId] : [])),
  ])
}

const requireListStates = (page: Page): Effect.Effect<void, MissingListStates> => {
  if (page.machine === undefined) return Effect.void
  const reads = readsOf(page.machine)
  const visit = (value: WidgetNode): Effect.Effect<void, MissingListStates> => {
    const component = value.component
    if (component.kind === "list" && reads.has(component.dataBindingId)) {
      const declared = new Set(component.states ?? [])
      const missing = LIST_STATES.filter((state) => !declared.has(state))
      if (missing.length > 0) {
        return Effect.fail(new MissingListStates({
          message: `page "${page.pageId}" list "${value.nodeId}": the page machine reads binding "${component.dataBindingId}", so the list must declare states ${LIST_STATES.join(", ")} (missing: ${missing.join(", ")})`,
        }))
      }
    }
    return Effect.forEach(value.children ?? [], visit, { discard: true })
  }
  return visit(page.root)
}

const node = (value: WidgetNode): Json => ({ ...value, children: (value.children ?? []).map(node) }) as unknown as Json

/** Lower a widget definition to its `widget` artifact envelope. */
export function lowerWidget(def: WidgetDef, options: EnvelopeOptions): Json {
  return Effect.runSync(checkWidget(def, options))
}

export const checkWidget = (def: WidgetDef, options: EnvelopeOptions): Effect.Effect<Json, MissingListStates> =>
  Effect.forEach(def.pages, requireListStates, { discard: true }).pipe(Effect.map(() => widgetEnvelope(def, options)))

function widgetEnvelope(def: WidgetDef, options: EnvelopeOptions): Json {
  const contract = def.contract ?? {}
  const ux = {
    uxVersion: "0.1",
    pages: def.pages.map((page) => ({
      pageId: page.pageId,
      name: page.name,
      contextParams: page.contextParams ?? [],
      root: node(page.root),
      ...(page.view === undefined ? {} : { view: page.view }),
      ...(page.machine === undefined ? {} : { machine: { machineVersion: "0.1", fields: [], ...page.machine } }),
    })),
    dataBindings: contract.dataBindings ?? [],
    actionBindings: (def.actionBindings ?? []).map((binding) => ({ inputMapping: {}, inputs: {}, ...binding })),
    fields: contract.fields ?? [],
    forms: contract.forms ?? [],
    actionPlacements: contract.actionPlacements ?? [],
    navigationItems: contract.navigationItems ?? [],
    overrides: contract.overrides ?? [],
    ...(def.catalog === undefined && contract.catalog === undefined ? {} : { catalog: [...def.catalog ?? [], ...contract.catalog ?? []] }),
    ...(def.contextReads === undefined ? {} : { contextReads: def.contextReads }),
  }
  return envelope(
    {
      kind: "widget",
      artifactId: def.id,
      namespace: def.id.split(".")[0] ?? def.id,
      name: def.title,
      version: def.version,
      dependencies: (def.dependencies ?? []).map((pin) => ({ ...pin, required: true })),
    },
    { widgetVersion: "0.1", widgetId: def.id, dataDependencies: [], viewStates: [{ stateId: "ready", kind: "ready" }], actionBindings: [], permissions: [], ux },
    options,
  )
}
