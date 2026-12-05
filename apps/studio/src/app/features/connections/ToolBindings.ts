import { Command, Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Link2, Play, Wrench } from "lucide"

import { Scope } from "#domain/Account"
import { FixAction, RunRole, showValue, type Binding, type Bindings, type Tool } from "#domain/Connections"
import { buildInput, buildMapping, formFields, type FormField } from "#domain/ToolForm"
import { ConnectorsTag, GetBindings, GetInventory, GetTools } from "#queries/Connectors"
import { Connectors } from "#services/Connectors"
import { Badge, Button, Dialog, EmptyState, Icon, Panel, ReadWaiting } from "#ui"
import { ConnectorProblem, Problem, ProblemOr, problemOf, startFix } from "./ConnectorProblem.ts"

const Mode = Schema.Literals(["view", "edit", "run"])
type Mode = typeof Mode.Type

const Draft = Schema.Struct({ label: Schema.String, runRole: RunRole, fixed: Schema.Record(Schema.String, Schema.String) })
type Draft = typeof Draft.Type

const Purpose = Schema.Literals(["save", "remove", "run", "reconcile"])

export const ToolBindingsMessage = UiSchema.TaggedEnum({
  ToggledMode: { id: Schema.String, mode: Mode },
  PickedApp: { app: Schema.String },
  ClickedBind: { app: Schema.String, tool: Schema.String },
  UpdatedLabel: { key: Schema.String, label: Schema.String },
  PickedRunRole: { key: Schema.String, runRole: Schema.String },
  ToggledFixed: { key: Schema.String, field: Schema.String, fixed: Schema.Boolean },
  UpdatedFixed: { key: Schema.String, field: Schema.String, text: Schema.String },
  SubmittedBinding: { key: Schema.String },
  ClickedCancelEdit: { key: Schema.String },
  UpdatedRunInput: { id: Schema.String, field: Schema.String, text: Schema.String },
  SubmittedRun: { id: Schema.String },
  ClickedRemove: { id: Schema.String, label: Schema.String },
  ConfirmedRemove: {},
  RequestedCloseRemove: {},
  ObservedPendingBindings: { pending: Schema.String },
  ClickedFix: { key: Schema.String, action: FixAction },
  SucceededBindingsCall: { key: Schema.String, purpose: Purpose, result: Schema.Unknown },
  FailedBindingsCall: { key: Schema.String, problem: Problem },
})
export type ToolBindingsMessage = typeof ToolBindingsMessage.Type

const enc = encodeURIComponent

export class BindingsCall extends Command.Service<BindingsCall>()("connections/BindingsCall", {
  args: { scope: Schema.NullOr(Scope), key: Schema.String, purpose: Purpose, path: Schema.String, method: Schema.Literals(["POST", "PATCH", "DELETE"]), body: Schema.Unknown },
  success: ToolBindingsMessage,
  invalidates: () => [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return ({ scope, key, purpose, path, method, body }) =>
        connectors.call(scope, path, { method, ...(body === undefined ? {} : { body }) }).pipe(
          Effect.match({
            onSuccess: (result) => ToolBindingsMessage.SucceededBindingsCall({ key, purpose, result }),
            onFailure: (failure) => ToolBindingsMessage.FailedBindingsCall({ key, problem: problemOf(failure) }),
          }),
        )
    }),
  )
}

export class BindingsFix extends Command.Service<BindingsFix>()("connections/BindingsFix", {
  args: { scope: Schema.NullOr(Scope), key: Schema.String, action: FixAction },
  success: ToolBindingsMessage,
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return ({ scope, key, action }) =>
        startFix(connectors, scope, action).pipe(
          Effect.match({
            onSuccess: () => ToolBindingsMessage.SucceededBindingsCall({ key, purpose: "save", result: null }),
            onFailure: (failure) => ToolBindingsMessage.FailedBindingsCall({ key, problem: problemOf(failure) }),
          }),
        )
    }),
  )
}

const newKey = (app: string, tool: string): string => `new:${app}:${tool}`

const pendingOf = (bindings: Bindings): string =>
  bindings.manage
    ? bindings.bindings
        .filter((binding) => binding.state === "pending")
        .map((binding) => binding.id)
        .toSorted()
        .join(",")
    : ""

const without = <A>(record: Readonly<Record<string, A>>, key: string): Readonly<Record<string, A>> => Object.fromEntries(Object.entries(record).filter(([name]) => name !== key))

const isRunRole = Schema.is(RunRole)

const CONTROL = "h-9 min-w-0 rounded-(--radius-search) border border-input bg-background px-2 text-body outline-none focus-visible:outline-2 focus-visible:outline-ring"

const FieldInput = <M>(h: Html.H<M>, field: FormField, value: string, onText: (text: string) => M) => {
  if (field.kind === "enum" || field.kind === "boolean") {
    return h.select.attr("aria-label", field.label).class(CONTROL).value(value).on("change", ({ value: picked }) => onText(picked)).children(
      h.option.key("").attr("value", "").children("—"),
      (field.kind === "boolean" ? ["true", "false"] : field.options).map((option) => h.option.key(option).attr("value", option).children(option)),
    )
  }
  if (field.kind === "json") return h.textarea.attr("aria-label", field.label).attr("rows", "2").class(CONTROL, "h-auto py-1 font-mono text-meta").value(value).on("input", ({ value: text }) => onText(text))
  return h.input
    .attr("aria-label", field.label)
    .attr("type", field.kind === "date" ? "date" : field.kind === "datetime" ? "datetime-local" : "text")
    .class(CONTROL)
    .value(value)
    .on("input", ({ value: text }) => onText(text))
}

export const ToolBindingsNoDeps = Html.component({
  name: "ToolBindings",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({
    mode: Schema.Record(Schema.String, Mode),
    addApp: Schema.NullOr(Schema.String),
    drafts: Schema.Record(Schema.String, Draft),
    runTexts: Schema.Record(Schema.String, Schema.Record(Schema.String, Schema.String)),
    results: Schema.Record(Schema.String, Schema.String),
    errors: Schema.Record(Schema.String, Schema.String),
    problems: Schema.Record(Schema.String, Problem),
    busy: Schema.Array(Schema.String),
    removing: Schema.NullOr(Schema.Struct({ id: Schema.String, label: Schema.String })),
    reconciled: Schema.NullOr(Schema.String),
  }),
  message: ToolBindingsMessage,
  queries: {
    bindings: {
      query: GetBindings,
      args: ({ props }) => props.scope,
      onChange: (result) => (AsyncResult.isSuccess(result) && pendingOf(result.value) !== "" ? ToolBindingsMessage.ObservedPendingBindings({ pending: pendingOf(result.value) }) : undefined),
    },
    inventory: { query: GetInventory, args: ({ props, queries }) => (AsyncResult.isSuccess(queries.bindings) && queries.bindings.value.manage ? props.scope : undefined) },
    tools: {
      queryMany: GetTools,
      args: ({ props, model, queries }) => {
        const bindings = AsyncResult.isSuccess(queries.bindings) ? queries.bindings.value.bindings : []
        const apps = new Set([...bindings.filter((binding) => binding.id in model.mode).map((binding) => binding.app), ...(model.addApp === null ? [] : [model.addApp])])
        return [...apps].map((app) => ({ scope: props.scope, app }))
      },
    },
  },
  restore: (model) => ({ ...model, busy: [], removing: null }),
}).make({
  init: () => ({ mode: {}, addApp: null, drafts: {}, runTexts: {}, results: {}, errors: {}, problems: {}, busy: [], removing: null, reconciled: null }),
  update: ($, message) => {
    const scope = $.props.scope
    const toolOf = (app: string, name: string): Tool | undefined => {
      const entry = $.queries.tools.find((candidate) => candidate.args.app === app)?.result
      return entry !== undefined && AsyncResult.isSuccess(entry) ? entry.value.tools.find((tool) => tool.name === name) : undefined
    }
    const bindingOf = (id: string): Binding | undefined => (AsyncResult.isSuccess($.queries.bindings) ? $.queries.bindings.value.bindings.find((binding) => binding.id === id) : undefined)
    const call = (key: string, purpose: "save" | "remove" | "run" | "reconcile", path: string, method: "POST" | "PATCH" | "DELETE", body: unknown) =>
      $.model.busy.includes(key) ? $.model : $.evolve({ busy: (busy) => [...busy, key], problems: (problems) => without(problems, key), errors: (errors) => without(errors, key) }).run(BindingsCall.make({ scope, key, purpose, path, method, body }))
    const editDraft = (key: string, change: (draft: Draft) => Draft) =>
      $.evolve({ drafts: (drafts) => {
        const draft = drafts[key]
        return draft === undefined ? drafts : { ...drafts, [key]: change(draft) }
      } })
    return ToolBindingsMessage.match(message, {
      ToggledMode: ({ id, mode }) => {
        if ($.model.mode[id] === mode) return $.evolve({ mode: (modes) => without(modes, id), drafts: (drafts) => without(drafts, id) })
        const binding = bindingOf(id)
        const draft: Draft | undefined = binding === undefined ? undefined : { label: binding.label, runRole: binding.runRole, fixed: Object.fromEntries(Object.entries(binding.inputMapping).map(([name, { fixed }]) => [name, showValue(fixed)])) }
        return $.evolve({ mode: (modes) => ({ ...modes, [id]: mode }), drafts: (drafts) => (mode === "edit" && draft !== undefined ? { ...drafts, [id]: draft } : drafts) })
      },
      PickedApp: ({ app }) => $.evolve({ addApp: app === "" ? null : app }),
      ClickedBind: ({ app, tool }) => {
        const key = newKey(app, tool)
        return $.evolve({ drafts: (drafts) => (key in drafts ? without(drafts, key) : { ...drafts, [key]: { label: tool, runRole: "member", fixed: {} } }) })
      },
      UpdatedLabel: ({ key, label }) => editDraft(key, (draft) => ({ ...draft, label })),
      PickedRunRole: ({ key, runRole }) => (isRunRole(runRole) ? editDraft(key, (draft) => ({ ...draft, runRole })) : $.model),
      ToggledFixed: ({ key, field, fixed }) => editDraft(key, (draft) => ({ ...draft, fixed: fixed ? { ...draft.fixed, [field]: "" } : without(draft.fixed, field) })),
      UpdatedFixed: ({ key, field, text }) => editDraft(key, (draft) => ({ ...draft, fixed: { ...draft.fixed, [field]: text } })),
      SubmittedBinding: ({ key }) => {
        const draft = $.model.drafts[key]
        if (draft === undefined) return $.model
        const binding = key.startsWith("new:") ? undefined : bindingOf(key)
        const [, newApp = "", newTool = ""] = key.startsWith("new:") ? key.split(":") : []
        const tool = binding === undefined ? toolOf(newApp, newTool) : toolOf(binding.app, binding.tool)
        if (tool === undefined) return $.model
        const mapping = buildMapping(formFields(tool.inputSchema), draft.fixed)
        if (!mapping.ok) return $.evolve({ errors: (errors) => ({ ...errors, [key]: mapping.error }) })
        return binding === undefined
          ? call(key, "save", "/bindings", "POST", { app: tool.app, tool: tool.name, label: draft.label, runRole: draft.runRole, inputMapping: mapping.value })
          : call(key, "save", `/bindings/${enc(binding.id)}`, "PATCH", { label: draft.label, runRole: draft.runRole, inputMapping: mapping.value })
      },
      ClickedCancelEdit: ({ key }) => $.evolve({ drafts: (drafts) => without(drafts, key), mode: (modes) => without(modes, key) }),
      UpdatedRunInput: ({ id, field, text }) => $.evolve({ runTexts: (texts) => ({ ...texts, [id]: { ...texts[id], [field]: text } }) }),
      SubmittedRun: ({ id }) => {
        const binding = bindingOf(id)
        const tool = binding === undefined ? undefined : toolOf(binding.app, binding.tool)
        if (binding === undefined || tool === undefined) return $.model
        const fields = formFields(tool.inputSchema).filter((field) => !Object.hasOwn(binding.inputMapping, field.name))
        const built = buildInput(fields, $.model.runTexts[id] ?? {})
        if (!built.ok) return $.evolve({ errors: (errors) => ({ ...errors, [id]: built.error }) })
        return call(id, "run", `/bindings/${enc(id)}/run`, "POST", { input: built.value })
      },
      ClickedRemove: (removing) => $.evolve({ removing }),
      RequestedCloseRemove: () => $.evolve({ removing: null }),
      ConfirmedRemove: () => {
        const target = $.model.removing
        if (target === null) return $.model
        return $.evolve({ removing: null, busy: (busy) => [...busy, target.id] }).run(BindingsCall.make({ scope, key: target.id, purpose: "remove", path: `/bindings/${enc(target.id)}`, method: "DELETE", body: undefined }))
      },
      ObservedPendingBindings: ({ pending }) => ($.model.reconciled === pending ? $.model : $.evolve({ reconciled: pending }).run(BindingsCall.make({ scope, key: "reconcile", purpose: "reconcile", path: "/bindings:reconcile", method: "POST", body: undefined }))),
      ClickedFix: ({ key, action }) => $.evolve({ busy: (busy) => [...busy, key] }).run(BindingsFix.make({ scope, key, action })),
      SucceededBindingsCall: ({ key, purpose, result }) => {
        const done = $.evolve({ busy: (busy) => busy.filter((entry) => entry !== key) })
        switch (purpose) {
          case "save":
            return $.evolve({ busy: (busy) => busy.filter((entry) => entry !== key), drafts: (drafts) => without(drafts, key), mode: (modes) => without(modes, key) })
          case "remove":
            return $.evolve({ busy: (busy) => busy.filter((entry) => entry !== key), mode: (modes) => without(modes, key) })
          case "run": {
            const output: unknown = typeof result === "object" && result !== null ? Reflect.get(result, "result") : null
            return $.evolve({ busy: (busy) => busy.filter((entry) => entry !== key), results: (results) => ({ ...results, [key]: JSON.stringify(output ?? null, null, 2) }) })
          }
          case "reconcile":
            return done
        }
      },
      FailedBindingsCall: ({ key, problem }) => $.evolve({ busy: (busy) => busy.filter((entry) => entry !== key), problems: (problems) => ({ ...problems, [key]: problem }), reconciled: (reconciled) => (key === "reconcile" ? null : reconciled) }),
    })
  },
  view: (h, model) => {
    const fix = (key: string) => (action: FixAction) => ToolBindingsMessage.ClickedFix({ key, action })
    const problemAt = (key: string) => {
      const problem = model.problems[key]
      return problem === undefined ? null : ConnectorProblem(h, problem, fix(key))
    }
    const errorAt = (key: string) => {
      const error = model.errors[key]
      return error === undefined ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(error)
    }
    const toolsFor = (app: string) => h.queries.tools.find((entry) => entry.args.app === app)?.result
    const Editor = (key: string, tool: Tool, binding: Binding | undefined) => {
      const draft = model.drafts[key]
      if (draft === undefined) return null
      const fields = formFields(tool.inputSchema)
      const dropped = Object.keys(binding?.inputMapping ?? {}).filter((name) => !fields.some((field) => field.name === name))
      return h.form.key(`editor:${key}`).attr("aria-label", binding === undefined ? `Bind ${tool.name}` : `Edit ${binding.label}`).class("flex flex-col gap-3 border-t border-(--well-border) px-4 py-3").on("submit", ToolBindingsMessage.SubmittedBinding({ key })).children(
        h.label.class("grid gap-1 text-body").children(
          h.span.children("Name"),
          h.input.attr("aria-label", "Binding name").attr("maxlength", "120").class(CONTROL).value(draft.label).on("input", ({ value }) => ToolBindingsMessage.UpdatedLabel({ key, label: value })),
        ),
        h.label.class("grid gap-1 text-body").children(
          h.span.children("Who may run it"),
          h.select.attr("aria-label", "Who may run it").class(CONTROL).value(draft.runRole).on("change", ({ value }) => ToolBindingsMessage.PickedRunRole({ key, runRole: value })).children(
            h.option.key("member").attr("value", "member").children("Members and admins"),
            h.option.key("admin").attr("value", "admin").children("Admins only"),
          ),
        ),
        h.fieldset.class("flex flex-col gap-2").children(
          h.legend.class("text-body").children("Fixed inputs"),
          fields.length === 0 ? h.p.class("text-meta text-muted-foreground").children("This tool's input has no fields to fix.") : null,
          fields.map((field) => {
            const value = draft.fixed[field.name]
            return h.div.key(field.name).class("flex flex-wrap items-center gap-2 text-body").children(
              h.label.class("flex w-48 items-center gap-2").children(
                h.input.attr("type", "checkbox").attr("aria-label", `Fix ${field.name}`).checked(value !== undefined).on("change", ({ checked }) => ToolBindingsMessage.ToggledFixed({ key, field: field.name, fixed: checked })),
                h.span.class("font-mono").children(field.name),
                h.span.class("text-meta text-muted-foreground").children(field.kind),
              ),
              value === undefined ? null : FieldInput(h, field, value, (text) => ToolBindingsMessage.UpdatedFixed({ key, field: field.name, text })),
            )
          }),
        ),
        dropped.length === 0
          ? null
          : h.p.attr("role", "status").class("text-body text-warning").children(`The tool no longer takes ${dropped.join(", ")}; saving removes ${dropped.length === 1 ? "that fixed input" : "those fixed inputs"} from this binding.`),
        h.div.class("flex gap-2").children(
          Button(h, { onPress: ToolBindingsMessage.SubmittedBinding({ key }), variant: "primary", size: "sm", submit: true, busy: model.busy.includes(key) }).children(binding === undefined ? "Add binding" : "Save binding"),
          Button(h, { onPress: ToolBindingsMessage.ClickedCancelEdit({ key }), variant: "ghost", size: "sm" }).children("Cancel"),
        ),
        errorAt(key),
      )
    }
    const TestRun = (binding: Binding, tool: Tool) => {
      const fields = formFields(tool.inputSchema).filter((field) => !Object.hasOwn(binding.inputMapping, field.name))
      const texts = model.runTexts[binding.id] ?? {}
      const result = model.results[binding.id]
      return h.form.key(`run:${binding.id}`).attr("aria-label", `Test run ${binding.label}`).class("flex flex-col gap-3 border-t border-(--well-border) px-4 py-3").on("submit", ToolBindingsMessage.SubmittedRun({ id: binding.id })).children(
        fields.map((field) =>
          h.label.key(field.name).class("grid gap-1 text-body").children(
            h.span.children(field.label, field.required ? h.span.class("text-destructive-text").children(" *") : null, " ", h.span.class("text-meta text-muted-foreground").children(field.kind)),
            FieldInput(h, field, texts[field.name] ?? "", (text) => ToolBindingsMessage.UpdatedRunInput({ id: binding.id, field: field.name, text })),
            field.description === null ? null : h.span.class("text-meta text-muted-foreground").children(field.description),
          ),
        ),
        h.div.children(Button(h, { onPress: ToolBindingsMessage.SubmittedRun({ id: binding.id }), size: "sm", submit: true, busy: model.busy.includes(binding.id) }).children(Icon(h, Play, { class: "size-3.5" }), "Run")),
        errorAt(binding.id),
        result === undefined ? null : h.pre.attr("aria-label", "Result").class("max-h-80 overflow-auto rounded-md bg-muted p-3 text-meta").children(result),
      )
    }
    const Row = (binding: Binding, manage: boolean) => {
      const mode = model.mode[binding.id]
      const tools = toolsFor(binding.app)
      const tool = tools !== undefined && AsyncResult.isSuccess(tools) ? tools.value.tools.find((entry) => entry.name === binding.tool) : undefined
      return h.div.key(binding.id).attr("data-binding", binding.id).class("border-t border-(--well-border) first:border-t-0").children(
        h.div.class("flex flex-wrap items-center gap-2 px-4 py-3").children(
          h.div.class("min-w-0 flex-1").children(h.div.children(binding.label), h.div.class("font-mono text-meta text-muted-foreground").children(h.bdi.attr("dir", "ltr").children(`${binding.app}.${binding.tool}`))),
          Badge(h).children(binding.runRole === "admin" ? "Admins only" : "Members"),
          Button(h, { onPress: ToolBindingsMessage.ToggledMode({ id: binding.id, mode: "view" }), variant: "ghost", size: "sm" }).attr("aria-expanded", mode === "view" ? "true" : "false").children("View"),
          Button(h, { onPress: ToolBindingsMessage.ToggledMode({ id: binding.id, mode: "run" }), size: "sm" }).children("Test run"),
          manage ? Button(h, { onPress: ToolBindingsMessage.ToggledMode({ id: binding.id, mode: "edit" }), size: "sm" }).children("Edit") : null,
          manage ? Button(h, { onPress: ToolBindingsMessage.ClickedRemove({ id: binding.id, label: binding.label }), size: "sm", disabled: model.busy.includes(binding.id) }).children("Remove") : null,
        ),
        mode === "view"
          ? h.dl.class("grid grid-cols-[8rem_minmax(0,1fr)] gap-x-3 gap-y-1 px-4 pb-3 text-body").children(
              h.dt.class("text-muted-foreground").children("Fixed inputs"),
              h.dd.children(Object.keys(binding.inputMapping).length === 0 ? "none" : Object.entries(binding.inputMapping).map(([name, { fixed }]) => `${name} = ${showValue(fixed)}`).join(", ")),
              h.dt.class("text-muted-foreground").children("Connector"),
              h.dd.class("font-mono text-meta").children(binding.connectorRef),
              h.dt.class("text-muted-foreground").children("In the cell"),
              h.dd.children(binding.definition === null ? "Kept by Studio until this deployment's cell stores bindings" : `${binding.definition.id} · v${binding.definition.version}`),
              h.dt.class("text-muted-foreground").children("Manifest"),
              h.dd.attr("title", binding.manifestDigest).class("truncate font-mono text-meta").children(binding.manifestDigest),
              h.dt.class("text-muted-foreground").children("Last changed"),
              h.dd.children(new Date(binding.updatedAt).toLocaleString()),
              h.dt.class("text-muted-foreground").children("Input schema"),
              h.dd.children(h.pre.class("max-h-48 overflow-auto rounded-md bg-muted p-2 text-meta").children(tools === undefined || AsyncResult.isInitial(tools) ? "Loading…" : JSON.stringify(tool?.inputSchema ?? null, null, 2))),
            )
          : null,
        mode === "edit" || mode === "run"
          ? tools === undefined || AsyncResult.isInitial(tools)
            ? h.p.class("border-t border-(--well-border) px-4 py-3 text-body text-muted-foreground").children("Loading the tool…")
            : AsyncResult.isFailure(tools)
              ? ProblemOr(h, tools.cause, fix(binding.id), "The tool could not be read.")
              : tool === undefined
                ? h.p.attr("role", "alert").class("border-t border-(--well-border) px-4 py-3 text-body text-destructive-text").children(`The gateway no longer lists ${binding.app}.${binding.tool}. Remove this binding, or bind the tool again once the app serves it.`)
                : mode === "edit"
                  ? Editor(binding.id, tool, binding)
                  : TestRun(binding, tool)
          : null,
        problemAt(binding.id),
      )
    }
    const Add = () => {
      const inventory = h.queries.inventory
      const tools = model.addApp === null ? undefined : toolsFor(model.addApp)
      return h.div.key("add").class("flex flex-col gap-2 border-t border-(--well-border) px-4 py-3").children(
        AsyncResult.isFailure(inventory) ? ProblemOr(h, inventory.cause, fix("add"), "The apps could not be read.") : null,
        h.label.class("flex flex-wrap items-center gap-2 text-body").children(
          h.span.children("Add a binding for"),
          h.select.attr("aria-label", "App").class(CONTROL).value(model.addApp ?? "").on("change", ({ value }) => ToolBindingsMessage.PickedApp({ app: value })).children(
            h.option.key("").attr("value", "").children("choose an app"),
            (AsyncResult.isSuccess(inventory) ? inventory.value.apps : []).map((app) => h.option.key(app.id).attr("value", app.id).children(app.name)),
          ),
        ),
        tools !== undefined && AsyncResult.isFailure(tools) ? ProblemOr(h, tools.cause, fix("add"), "The tools could not be read.") : null,
        tools !== undefined && AsyncResult.isSuccess(tools) && tools.value.tools.length > 0
          ? h.div.class("divide-y divide-(--well-border)").children(
              tools.value.tools.map((tool) => {
                const key = newKey(tool.app, tool.name)
                return h.div.key(tool.name).children(
                  h.div.class("flex items-center gap-2 py-2").children(
                    h.div.class("min-w-0 flex-1").children(
                      h.span.class("font-mono text-body").children(h.bdi.attr("dir", "ltr").children(tool.name)),
                      tool.description === null ? null : h.p.class("line-clamp-1 text-meta text-muted-foreground").children(tool.description),
                    ),
                    tool.bindings.length > 0 ? Badge(h, "success").children("Bound") : null,
                    Button(h, { onPress: ToolBindingsMessage.ClickedBind({ app: tool.app, tool: tool.name }), size: "sm" }).attr("aria-label", `Bind ${tool.name}`).children("Bind"),
                  ),
                  Editor(key, tool, undefined),
                  problemAt(key),
                )
              }),
            )
          : null,
      )
    }
    return h.div.class("contents").children(
      Panel(h, {
        title: "Tool bindings",
        icon: Link2,
        children: [
          AsyncResult.match(h.queries.bindings, {
            onInitial: () => h.div.class("p-4").children(ReadWaiting(h, "Reading tool bindings")),
            onFailure: (failure) => ProblemOr(h, failure.cause, fix("bindings"), "The tool bindings could not be read."),
            onSuccess: ({ value }) =>
              h.div.children(
                value.bindings.length === 0
                  ? EmptyState(h, { icon: Wrench, title: "No tools bound yet", description: "No tool can run from Norn until an admin binds it." })
                  : h.div.children(value.bindings.map((binding) => Row(binding, value.manage))),
                value.manage ? Add() : null,
              ),
          }),
          problemAt("reconcile"),
        ],
      }),
      Dialog(h, {
        open: model.removing !== null,
        title: `Remove ${model.removing?.label ?? ""}?`,
        description: "It can no longer run from Norn.",
        onRequestOpen: ToolBindingsMessage.RequestedCloseRemove(),
        onRequestClose: ToolBindingsMessage.RequestedCloseRemove(),
        children: [],
        footer: [
          Button(h, { onPress: ToolBindingsMessage.RequestedCloseRemove(), variant: "ghost", size: "sm" }).children("Cancel"),
          Button(h, { onPress: ToolBindingsMessage.ConfirmedRemove(), variant: "destructive", size: "sm" }).children("Remove"),
        ],
      }),
    )
  },
})


export const ToolBindings = ToolBindingsNoDeps.pipe(Component.provide([GetBindings.layer, GetInventory.layer, GetTools.layer, BindingsCall.layer, BindingsFix.layer]), Component.provide([Connectors.layer]))
