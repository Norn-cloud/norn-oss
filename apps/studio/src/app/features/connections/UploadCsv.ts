import { Command, Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { ChartLine, Database, FileUp, Rows3, Upload } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { Begun, ColumnChoice, Completed, DatasetLoaded, Defined, KINDS, Kind, Outcome, RecordsLoaded, Typing, choiceOf, columnId, initialChoices, numericKind, typingOf } from "#domain/Uploads"
import { SourceConnectionsTag } from "#queries/SourceConnections"
import { WorkspaceTag } from "#queries/Workspace"
import { CellPost, decodeAs, STEP_MS } from "#services/CellPost"
import { Button, Dialog, Icon, LinkButton } from "#ui"
import { AppRoute } from "../../routes.ts"

const Uploaded = Schema.Struct({ uploadId: Schema.String, completed: Completed })
type Uploaded = typeof Uploaded.Type

const LoadKind = Schema.Literals(["dataset", "records"])

export const UploadCsvMessage = UiSchema.TaggedEnum({
  RequestedOpenUpload: {},
  RequestedCloseUpload: {},
  ChoseFile: { file: Schema.instanceOf(File) },
  SucceededUploadFile: { attempt: Schema.Number, uploaded: Uploaded },
  FailedUploadFile: { attempt: Schema.Number, reason: Schema.String },
  UpdatedTypeName: { text: Schema.String },
  ToggledKeep: { id: Schema.String, checked: Schema.Boolean },
  ToggledKey: { id: Schema.String, checked: Schema.Boolean },
  PickedKind: { id: Schema.String, kind: Schema.String },
  ToggledMeasure: { id: Schema.String, checked: Schema.Boolean },
  ClickedLoad: { as: LoadKind },
  SucceededLoad: { attempt: Schema.Number, outcome: Outcome },
  FailedLoad: { attempt: Schema.Number, reason: Schema.String },
  ClickedStartOver: {},
})
export type UploadCsvMessage = typeof UploadCsvMessage.Type

const enc = encodeURIComponent

const stepFailure = (step: "storage" | "cell") => (error: CellError): string =>
  error._tag === "CellUnavailable" && error.status === 0
    ? step === "storage"
      ? `The storage did not take the file within ${STEP_MS / 1000} seconds; nothing was loaded.`
      : `The cell did not answer within ${STEP_MS / 1000} seconds; nothing was loaded.`
    : step === "storage" && error._tag === "CellUnavailable"
      ? `The storage refused the file (${error.status}); nothing was loaded.`
      : cellErrorWords(error)

export class UploadFile extends Command.Service<UploadFile>()("upload/UploadFile", {
  args: { scope: Scope, attempt: Schema.Number, file: Schema.instanceOf(File) },
  success: UploadCsvMessage,
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const cell = yield* CellPost
      return ({ scope, attempt, file }) =>
        cell.post(scope, "/v1/uploads:begin", { fileName: file.name, contentType: file.type === "" ? "text/csv" : file.type, size: file.size }, "Uploads").pipe(
          Effect.flatMap(decodeAs(Begun, "The upload")),
          Effect.flatMap((begun) =>
            cell.put(begun.putUrl, begun.putHeaders, file).pipe(
              Effect.mapError((error) => stepFailure("storage")(error)),
              Effect.flatMap(() =>
                cell.post(scope, `/v1/uploads/${enc(begun.uploadId)}:complete`, {}, "Uploads").pipe(
                  Effect.flatMap(decodeAs(Completed, "The upload")),
                  Effect.map((completed) => ({ uploadId: begun.uploadId, completed })),
                  Effect.mapError(stepFailure("cell")),
                ),
              ),
            ),
          ),
          Effect.mapError((error) => (typeof error === "string" ? error : stepFailure("cell")(error))),
          Effect.match({
            onSuccess: (uploaded) => UploadCsvMessage.SucceededUploadFile({ attempt, uploaded }),
            onFailure: (reason) => UploadCsvMessage.FailedUploadFile({ attempt, reason }),
          }),
        )
    }),
  )
}

export class LoadUpload extends Command.Service<LoadUpload>()("upload/LoadUpload", {
  args: { scope: Scope, attempt: Schema.Number, uploadId: Schema.String, typing: Typing, as: LoadKind },
  success: UploadCsvMessage,
  invalidates: () => [WorkspaceTag, SourceConnectionsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const cell = yield* CellPost
      return ({ scope, attempt, uploadId, typing, as }) => {
        const asRecords = cell.post(scope, `/v1/uploads/${enc(uploadId)}:load`, typing, "Uploads").pipe(
          Effect.flatMap(decodeAs(RecordsLoaded, "The load")),
          Effect.map(({ objectType }): Outcome => Outcome.cases.Records.make({ objectType })),
        )
        const asDataset = cell.post(scope, `/v1/uploads/${enc(uploadId)}:define`, typing, "Defining a type from an upload").pipe(
          Effect.flatMap(decodeAs(Defined, "The definition")),
          Effect.flatMap(({ objectType }) =>
            cell.post(scope, "/v1/datasets:load", { uploadId, objectType }, "Analysis datasets").pipe(
              Effect.flatMap(decodeAs(DatasetLoaded, "The dataset load")),
              Effect.map((loaded): Outcome => Outcome.cases.Dataset.make({ objectType, loaded })),
              Effect.catchIf(
                (error) => error._tag === "NotServed" || (error._tag === "CellRefused" && error.status === 501),
                () => Effect.succeed(Outcome.cases.NoEngine.make({ objectType })),
              ),
            ),
          ),
        )
        return (as === "dataset" ? asDataset : asRecords).pipe(
          Effect.match({
            onSuccess: (outcome) => UploadCsvMessage.SucceededLoad({ attempt, outcome }),
            onFailure: (error) => UploadCsvMessage.FailedLoad({ attempt, reason: cellErrorWords(error) }),
          }),
        )
      }
    }),
  )
}

const UploadModel = Schema.Struct({
  open: Schema.Boolean,
  attempt: Schema.Number,
  fileName: Schema.NullOr(Schema.String),
  uploading: Schema.Boolean,
  uploadError: Schema.NullOr(Schema.String),
  uploaded: Schema.NullOr(Uploaded),
  typeName: Schema.String,
  choices: Schema.Record(Schema.String, ColumnChoice),
  loading: Schema.NullOr(LoadKind),
  loadError: Schema.NullOr(Schema.String),
  outcome: Schema.NullOr(Outcome),
})
type UploadModel = typeof UploadModel.Type

const fresh = (attempt: number): UploadModel => ({ open: false, attempt, fileName: null, uploading: false, uploadError: null, uploaded: null, typeName: "", choices: {}, loading: null, loadError: null, outcome: null })

const isKind = Schema.is(Kind)

const CHECK = "size-4 accent-current"

const Columns = <M>(h: Html.H<M>, completed: Completed, choices: Readonly<Record<string, ColumnChoice>>, messages: { readonly keep: (id: string, checked: boolean) => M; readonly key: (id: string, checked: boolean) => M; readonly kind: (id: string, kind: string) => M; readonly measure: (id: string, checked: boolean) => M }) =>
  h.div.class("overflow-x-auto rounded-(--radius-well) border border-(--table-border)").children(
    h.table.attr("aria-label", "Columns").class("w-max min-w-full border-collapse text-body").children(
      h.thead.class("bg-surface-subtle text-meta text-muted-foreground").children(
        h.tr.children(["Keep", "Column", "Key", "Kind", "Adds up", "Samples"].map((head) => h.th.key(head).attr("scope", "col").class("px-3 py-2 text-start font-normal").children(head))),
      ),
      h.tbody.children(
        completed.columns.map((column) => {
          const id = columnId(column)
          const choice = choiceOf(choices, column)
          const measurable = numericKind(choice.type) && !choice.key
          return h.tr.key(id).class("border-t border-(--table-border)").children(
            h.td.class("px-3 py-2").children(h.input.attr("type", "checkbox").attr("aria-label", `Keep ${column.name}`).class(CHECK).checked(choice.include).on("change", ({ checked }) => messages.keep(id, checked))),
            h.td.class("px-3 py-2 font-mono text-meta").children(column.name, column.nullable ? h.span.class("ms-1 font-sans text-muted-foreground").children("(has empties)") : null),
            h.td.class("px-3 py-2").children(h.input.attr("type", "checkbox").attr("aria-label", `${column.name} is part of the key`).class(CHECK).checked(choice.key).on("change", ({ checked }) => messages.key(id, checked))),
            h.td.class("px-3 py-2").children(
              h.select.attr("aria-label", `Kind of ${column.name}`).class("h-8 rounded-md border border-input bg-background px-2 text-body").value(choice.type).on("change", ({ value }) => messages.kind(id, value)).children(
                KINDS.map((kind) => h.option.key(kind).attr("value", kind).children(kind)),
              ),
            ),
            h.td.class("px-3 py-2").children(
              h.label.attr("title", "A measure: questions may add its values up. Other columns describe a row.").class("flex items-center gap-1 text-meta text-muted-foreground").children(
                h.input
                  .attr("type", "checkbox")
                  .attr("aria-label", `${column.name} adds up`)
                  .attr("disabled", measurable ? undefined : "")
                  .class(CHECK)
                  .checked(measurable && choice.measure)
                  .on("change", ({ checked }) => messages.measure(id, checked)),
                "measure",
              ),
            ),
            h.td.class("max-w-56 truncate px-3 py-2 font-mono text-meta text-muted-foreground").children(column.samples.map((sample) => JSON.stringify(sample) ?? "").join(", ")),
          )
        }),
      ),
    ),
  )

export const UploadCsvNoDeps = Html.component({
  name: "UploadCsv",
  props: Schema.Struct({ scope: Scope }),
  model: UploadModel,
  message: UploadCsvMessage,
  restore: (model) => ({ ...model, uploading: false, loading: null }),
}).make({
  init: () => fresh(0),
  update: ($, message) => {
    const choose = (id: string, change: (choice: ColumnChoice) => ColumnChoice) =>
      $.evolve({ choices: (choices) => ({ ...choices, [id]: change(choices[id] ?? { include: true, key: false, type: "text", measure: false }) }) })
    return UploadCsvMessage.match(message, {
      RequestedOpenUpload: () => $.evolve({ open: true }),
      RequestedCloseUpload: () => $.set(fresh($.model.attempt + 1)),
      ChoseFile: ({ file }) =>
        $.model.uploading
          ? $.model
          : $.evolve({ fileName: file.name, uploading: true, uploadError: null }).run(UploadFile.make({ scope: $.props.scope, attempt: $.model.attempt, file })),
      SucceededUploadFile: ({ attempt, uploaded }) => (attempt !== $.model.attempt ? $.model : $.evolve({ uploading: false, uploaded, choices: initialChoices(uploaded.completed) })),
      FailedUploadFile: ({ attempt, reason }) => (attempt !== $.model.attempt ? $.model : $.evolve({ uploading: false, uploadError: reason })),
      UpdatedTypeName: ({ text }) => $.evolve({ typeName: text }),
      ToggledKeep: ({ id, checked }) => choose(id, (choice) => ({ ...choice, include: checked })),
      ToggledKey: ({ id, checked }) => choose(id, (choice) => ({ ...choice, key: checked, measure: checked ? false : choice.measure })),
      PickedKind: ({ id, kind }) => (isKind(kind) ? choose(id, (choice) => ({ ...choice, type: kind })) : $.model),
      ToggledMeasure: ({ id, checked }) => choose(id, (choice) => ({ ...choice, measure: checked })),
      ClickedLoad: ({ as }) => {
        const uploaded = $.model.uploaded
        if (uploaded === null || $.model.loading !== null) return $.model
        return $.evolve({ loading: as, loadError: null }).run(
          LoadUpload.make({ scope: $.props.scope, attempt: $.model.attempt, uploadId: uploaded.uploadId, typing: typingOf($.model.typeName, uploaded.completed, $.model.choices), as }),
        )
      },
      SucceededLoad: ({ attempt, outcome }) => (attempt !== $.model.attempt ? $.model : $.evolve({ loading: null, outcome })),
      FailedLoad: ({ attempt, reason }) => (attempt !== $.model.attempt ? $.model : $.evolve({ loading: null, loadError: reason })),
      ClickedStartOver: () => $.set({ ...fresh($.model.attempt + 1), open: true }),
    })
  },
  view: (h, model) => {
    const uploaded = model.uploaded
    const busy = model.loading !== null
    const body =
      uploaded === null
        ? h.div.class("flex flex-col gap-3").children(
            h.label.class("flex flex-col gap-1.5 text-body").children(
              h.span.class("text-meta text-muted-foreground").children("CSV file"),
              h.input
                .attr("type", "file")
                .attr("accept", ".csv,text/csv")
                .attr("aria-label", "CSV file")
                .attr("disabled", model.uploading ? "" : undefined)
                .class("text-body file:me-3 file:rounded-full file:border file:border-input file:bg-background file:px-3 file:py-1")
                .value("")
                .on("change", ({ files }) => {
                  const [file] = files
                  return file === undefined ? undefined : UploadCsvMessage.ChoseFile({ file })
                }),
            ),
            model.uploading && model.fileName !== null
              ? h.p.attr("role", "status").class("flex items-center gap-2 text-body text-muted-foreground").children(Icon(h, FileUp, { class: "size-4" }), `Uploading ${model.fileName}…`)
              : null,
            model.uploadError === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.uploadError),
          )
        : model.outcome === null
          ? h.div.class("flex flex-col gap-4").children(
              h.p.class("text-body text-muted-foreground tabular-nums").children(
                `${uploaded.completed.rows} rows, ${uploaded.completed.columns.length} columns, ${uploaded.completed.size} bytes · sha256 `,
                h.code.class("font-mono text-meta").children(`${uploaded.completed.sha256.slice(0, 16)}…`),
              ),
              h.label.class("flex flex-col gap-1 text-body").children(
                h.span.children("Type name"),
                h.input
                  .attr("aria-label", "Type name")
                  .attr("placeholder", "e.g. Sale")
                  .class("h-9 rounded-(--radius-search) border border-input bg-background px-3 text-body outline-none focus-visible:outline-2 focus-visible:outline-ring")
                  .value(model.typeName)
                  .on("input", ({ value }) => UploadCsvMessage.UpdatedTypeName({ text: value })),
                h.span.class("text-meta text-muted-foreground").children("One word starting with a capital letter; the cell refuses any other."),
              ),
              Columns(h, uploaded.completed, model.choices, {
                keep: (id, checked) => UploadCsvMessage.ToggledKeep({ id, checked }),
                key: (id, checked) => UploadCsvMessage.ToggledKey({ id, checked }),
                kind: (id, kind) => UploadCsvMessage.PickedKind({ id, kind }),
                measure: (id, checked) => UploadCsvMessage.ToggledMeasure({ id, checked }),
              }),
              model.loadError === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.loadError),
            )
          : h.div.attr("role", "status").class("flex flex-col gap-2 rounded-(--radius-well) border border-line p-4 text-body").children(
              Outcome.match(model.outcome, {
                Dataset: ({ objectType, loaded }) => [
                  h.p.children(`${loaded.rows} rows loaded into ${objectType} in ${loaded.millis} ms.`),
                  h.p.class("text-muted-foreground").children(
                    loaded.rejected > 0 ? `${loaded.rejected} set aside: ${Object.entries(loaded.reasons).map(([reason, count]) => `${count} ${reason}`).join(", ")}.` : "No row was set aside.",
                  ),
                ],
                Records: ({ objectType }) => [h.p.children(`The rows were written as ${objectType} records, each checked by the cell.`)],
                NoEngine: ({ objectType }) => [
                  h.p.children(`The cell admitted ${objectType}, but it has no analytical engine to load the rows into.`),
                  h.div.children(Button(h, { onPress: UploadCsvMessage.ClickedLoad({ as: "records" }), size: "sm", busy }).children(Icon(h, Rows3, { class: "size-3.5" }), "Write them as governed records instead")),
                ],
              }),
            )
    const footer =
      uploaded === null
        ? []
        : model.outcome === null
          ? [
              Button(h, { onPress: UploadCsvMessage.ClickedStartOver(), variant: "ghost", size: "sm", disabled: busy }).children("Start over"),
              Button(h, { onPress: UploadCsvMessage.ClickedLoad({ as: "records" }), size: "sm", busy: model.loading === "records", disabled: busy }).attr("title", "Each row is written through the cell and checked against its laws, one at a time.").children(Icon(h, Rows3, { class: "size-3.5" }), model.loading === "records" ? "Loading…" : "As governed records"),
              Button(h, { onPress: UploadCsvMessage.ClickedLoad({ as: "dataset" }), variant: "primary", size: "sm", busy: model.loading === "dataset", disabled: busy }).attr("title", "Every row goes into the cell's analytical engine at once; questions answer over it.").children(Icon(h, Database, { class: "size-3.5" }), model.loading === "dataset" ? "Loading…" : `Load ${uploaded.completed.rows} rows as a dataset`),
            ]
          : [
              LinkButton(h, { href: AppRoute.Records.href({ params: { type: model.outcome.objectType } }), size: "sm" }).children(Icon(h, Rows3, { class: "size-3.5" }), "Open the type"),
              LinkButton(h, { href: AppRoute.Metrics.href(), variant: "primary", size: "sm" }).children(Icon(h, ChartLine, { class: "size-3.5" }), "See the metrics"),
            ]
    return h.div.class("contents").children(
      Button(h, { onPress: UploadCsvMessage.RequestedOpenUpload(), size: "sm" }).children(Icon(h, Upload, { class: "size-3.5" }), "Upload a CSV"),
      Dialog(h, {
        open: model.open,
        title: "Upload a CSV",
        description: "The cell stores the file and reads it back. You name the type, its key and which numbers add up; the cell admits the type and loads every row.",
        onRequestOpen: UploadCsvMessage.RequestedOpenUpload(),
        onRequestClose: UploadCsvMessage.RequestedCloseUpload(),
        children: [body],
        footer,
      }),
    )
  },
})

export const UploadCsv = UploadCsvNoDeps.pipe(Component.provide([UploadFile.layer, LoadUpload.layer]), Component.provide([CellPost.layer]))
