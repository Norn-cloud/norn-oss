import { E, Norn, T } from "@norn/authoring/v2"
import { presetId, studio } from "./preset.norn.ts"

export const bindingsAuthor = Norn.access(studio, { id: "bindings_author", roles: ["designer"] })

export const BindingCatalog = Norn.object(studio, {
  name: "BindingCatalog",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    operations: T.list(T.record({
      id: T.text({ maxBytes: 64 }),
      name: T.text({ maxBytes: 48 }),
      effect: T.enum(["read", "action", "local"]),
      arity: T.int({ lo: 0, hi: 6 }),
      min_arity: T.int({ lo: 0, hi: 6 }),
      arguments: T.list(T.enum(["text", "number", "boolean", "unknown"]), { maxLen: 6 }),
      surfaces: T.list(T.enum(["preview", "web", "native"]), { maxLen: 3 }),
    }), { maxLen: 68 }),
  },
  invariants: {
    argument_arity: catalog => E.fold(catalog.operations, E.bool(true), (ok, operation) =>
      ok && E.and(E.eq(operation.arity, E.len(operation.arguments)), E.le(operation.min_arity, operation.arity))),
    operation_identity: catalog => E.fold(catalog.operations, E.bool(true), (ok, operation) =>
      ok && E.and(E.gt(E.len(operation.id), 0), E.gt(E.len(operation.name), 0))),
    operation_surface: catalog => E.fold(catalog.operations, E.bool(true), (ok, operation) =>
      ok && E.and(E.gt(E.len(operation.surfaces), 0), E.le(E.len(operation.surfaces), 3))),
    local_page_writes: catalog => E.fold(catalog.operations, E.bool(true), (ok, operation) =>
      ok && (operation.name === "previewPage" || operation.name === "compose" || operation.name === "keepPage"
        ? operation.effect === "action" && E.eq(E.len(operation.surfaces), 1) &&
          E.fold(operation.surfaces, true, (local, surface) => local && surface === "preview")
        : true)),
    signed_in_reads: catalog => E.fold(catalog.operations, E.bool(true), (ok, op) =>
      ok && (op.name === "studioAppFile" || op.name === "studioView" || op.name === "workInbox" ||
        op.name === "workQueue" || op.name === "checkStep" || op.name === "inspectImport"
        ? E.eq(E.len(op.surfaces), 1) && E.fold(op.surfaces, true, (web, surface) => web && surface === "web") &&
          op.effect === "read"
        : true)),
    signed_in_writes: catalog => E.fold(catalog.operations, E.bool(true), (ok, op) =>
      ok && (op.name === "studioEdit" || op.name === "trySample" || op.name === "recordImport" ||
        op.name === "submitStep" || op.name === "showProtected"
        ? E.eq(E.len(op.surfaces), 1) && E.fold(op.surfaces, true, (web, surface) => web && surface === "web") &&
          op.effect === "action"
        : true)),
    planning_screens: catalog => E.fold(catalog.operations, E.bool(true), (ok, op) =>
      ok && (op.name === "loadPlan" || op.name === "previewPlan" || op.name === "checkPlan" || op.name === "applyPlan" ||
        op.name === "previewBudget" || op.name === "actBudget" || op.name === "previewSchedule" || op.name === "actSchedule"
        ? E.eq(E.len(op.surfaces), 1) && E.fold(op.surfaces, true, (web, surface) => web && surface === "web") &&
          (op.name === "applyPlan" || op.name === "actBudget" || op.name === "actSchedule" ? op.effect === "action" : op.effect === "read")
        : true)),
    counter_screens: catalog => E.fold(catalog.operations, E.bool(true), (ok, op) =>
      ok && (op.name === "previewCounter" || op.name === "actCounter"
        ? E.eq(E.len(op.surfaces), 1) && E.fold(op.surfaces, true, (web, surface) => web && surface === "web") &&
          (op.name === "actCounter" ? op.effect === "action" : op.effect === "read")
        : true)),
    signed_in_views: catalog => E.fold(catalog.operations, E.bool(true), (ok, op) =>
      ok && (op.name === "studioAccess" || op.name === "installedViews" || op.name === "reportEvidence" ||
        op.name === "checkReport" || op.name === "saveReport"
        ? E.eq(E.len(op.surfaces), 1) && E.fold(op.surfaces, true, (web, surface) => web && surface === "web") &&
          (op.name === "saveReport" ? op.effect === "action" : op.effect === "read")
        : true)),
    effect_arity: catalog => E.fold(catalog.operations, E.bool(true), (ok, operation) =>
      ok && E.or(E.ne(operation.effect, "action"), E.gt(operation.arity, 0))),
  },
})

export const configureBindings = Norn.action(studio, {
  access: "studio.bindings_author",
  id: "configure_bindings",
  produces: { change: BindingCatalog },
  input: { id: BindingCatalog.properties.id, operations: BindingCatalog.properties.operations },
  decide: ctx => ({ write: { change: {
    id: ctx.input.id, code: "bindings", label: "Operation bindings",
    operations: ctx.input.operations,
  } } }),
})
