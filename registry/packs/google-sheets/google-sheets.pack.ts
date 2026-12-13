import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const SyncDirection = Schema.Literals(["pull", "append"])

export const RowRecord = Norn.interfaceType({
  name: "sheets.RowRecord",
  title: "Google Sheets row observation contract",
  version: "0.1.0",
  role: "happening",
  description: "Mapping target interface for observed Google Sheets tabular rows.",
  properties: Schema.Struct({
    observation_id: Schema.String,
    source_system: Schema.String,
    source_record: Schema.String,
    spreadsheet_id: Schema.String,
    sheet_range: Schema.String,
    row_index: Schema.Int,
    row_key: Schema.String,
    cells_json: Schema.String,
  }),
})

export const RowObservation = Norn.type({
  name: "sheets.RowObservation",
  title: "Google Sheets row observation",
  version: "0.1.0",
  role: "happening",
  description: "Immutable observed Google Sheets row anchored to L1 core.Observation.",
  implements: ["core.Observation", RowRecord],
  properties: Schema.Struct({
    observation_id: Schema.String,
    source_system: Schema.String,
    source_record: Schema.String,
    phenomenon_time: Schema.NullOr(Norn.json()),
    result_time: Schema.NullOr(Schema.Int),
    knowledge_frontier: Schema.NullOr(Schema.Int),
    spreadsheet_id: Schema.String,
    sheet_range: Schema.String,
    row_index: Schema.Int,
    row_key: Schema.String,
    cells_json: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["observation_id"] }],
})

export const RowIndexPositive = Norn.law("positive_row_index", {
  on: RowObservation,
  must: (self) => self.row_index >= 1,
  because: "Google Sheets rows use 1-based A1 indexing; non-positive row numbers are invalid.",
})

export const RowIndexPositiveHolds = Norn.example("row index 2 holds", {
  of: RowIndexPositive,
  given: {
    observation_id: "sheet-1-row-2",
    source_system: "google_sheets",
    source_record: "sheet-1!A2:D2",
    phenomenon_time: null,
    result_time: 1762084800,
    knowledge_frontier: 1,
    spreadsheet_id: "sheet-1",
    sheet_range: "Ledger!A2:D2",
    row_index: 2,
    row_key: "inv-001",
    cells_json: "[\"inv-001\",\"USD\",\"100.00\"]",
  },
  expect: "holds",
})

export const RowIndexZeroViolated = Norn.example("row index 0 is refused", {
  of: RowIndexPositive,
  given: {
    observation_id: "sheet-1-row-0",
    source_system: "google_sheets",
    source_record: "sheet-1!A0:D0",
    phenomenon_time: null,
    result_time: 1762084800,
    knowledge_frontier: 1,
    spreadsheet_id: "sheet-1",
    sheet_range: "Ledger!A0:D0",
    row_index: 0,
    row_key: "inv-bad",
    cells_json: "[]",
  },
  expect: "violated",
})

export const RangeSync = Norn.type({
  name: "sheets.RangeSync",
  title: "Google Sheets range sync occurrence",
  version: "0.1.0",
  role: "happening",
  description: "Committed Google Sheets range sync or append occurrence anchored to L1 core.Occurrence.",
  implements: ["core.Occurrence"],
  properties: Schema.Struct({
    sync_id: Schema.String,
    seq: Schema.Int,
    written: Norn.json(),
    linked: Norn.json(),
    attribution: Schema.NullOr(Norn.json()),
    spreadsheet_id: Schema.String,
    sheet_range: Schema.String,
    rows_appended: Schema.Int,
    direction: SyncDirection,
  }),
  identity: [{ name: "primary", properties: ["sync_id"] }],
})

export const RangeSyncNonNegative = Norn.law("non_negative_rows_appended", {
  on: RangeSync,
  must: (self) => self.rows_appended >= 0,
  because: "A range sync occurrence cannot append a negative number of rows.",
})

export const SheetsConnector = Norn.connector({
  id: "sheets.connector",
  title: "Google Sheets bi-directional connector",
  version: "0.1.0",
  auth: {
    kind: "oauth2",
    authId: "google_sheets_oauth",
    authorizationUrl: "https://accounts.google.com/o/oauth2/v2/auth",
    tokenUrl: "https://oauth2.googleapis.com/token",
    scopes: ["https://www.googleapis.com/auth/spreadsheets"],
    clientSecretRef: "secrets.google_sheets.client_secret",
  },
  resources: [
    {
      kind: "paginated",
      resourceId: "range_values",
      endpoint: "/v4/spreadsheets/{spreadsheetId}/values/{range}",
      method: "GET",
      pageParam: "pageToken",
      itemsPath: "/values",
      missingItemsIsEmpty: true,
    },
  ],
  mappings: [
    { kind: "external_id", resourceId: "range_values", sourcePath: "/0", targetObjectKind: "sheets.RowObservation", externalSource: "google_sheets" },
    { kind: "field", resourceId: "range_values", sourcePath: "/1", targetObjectKind: "sheets.RowObservation", targetField: "cells_json" },
  ],
  deadLetterPolicy: { maxFailures: 3, route: "ledger" },
  poll: {
    feeds: [{ resourceId: "range_values", recordKeyPath: "/0" }],
  },
  pull: {
    source: "google_sheets",
    pipeline: "norn-sheets-pull/1",
    token: { header: "Authorization", prefix: "Bearer " },
    feeds: [{
      dataset: "SheetRow",
      request: { method: "GET", path: "/v4/spreadsheets/{{param:spreadsheetId}}/values/{{param:range}}", query: { majorDimension: "ROWS" } },
      itemsPath: "/values",
      paging: { kind: "snapshot", size: 1000 },
      idPath: "address:",
      versionPath: "",
      versionKind: "uint64",
      initial: { version: "0", id: null },
      fields: { id: "source-id:", spreadsheet_id: "param:spreadsheetId", sheet_range: "param:range", row_index: "index:", row_key: "text:/0", cells_json: "json:" },
    }],
  },
})

export const SheetsSource = Norn.sourceSchema({
  id: "sheets.source",
  title: "Google Sheets Values API v4 observed schema",
  version: "0.1.0",
  source: { system: "google_sheets", instance: "emulate", version: "v4" },
  observedAt: "2026-11-04T00:00:00Z",
  adapter: { name: "norn-sheets-pull", version: "1" },
  rawMetadata: { uri: "registry/packs/google-sheets/synthetic.json", sha256: "86210032448ec3d47bdf762c579b23e50db87053df5f5cf6c06979f737def545" },
  datasets: [{ id: "SheetRow", nativeName: "values", kind: "table" }],
  fields: [
    { dataset: "SheetRow", name: "id", ordinal: 0, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "SheetRow", name: "spreadsheet_id", ordinal: 1, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "SheetRow", name: "sheet_range", ordinal: 2, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "SheetRow", name: "row_index", ordinal: 3, nativeType: "integer", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "SheetRow", name: "row_key", ordinal: 4, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "SheetRow", name: "cells_json", ordinal: 5, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
  ],
  constraints: [{ id: "sheet_row_pk", kind: "primary_key", dataset: "SheetRow", fields: ["id"], origin: "declared" }],
})

const SheetRowInput = Schema.Struct({
  id: Schema.String,
  spreadsheet_id: Schema.String,
  sheet_range: Schema.String,
  row_index: Schema.Int,
  row_key: Schema.String,
  cells_json: Schema.String,
})

export const SheetsMapping = Norn.mapping({
  id: "sheets.rows.mapping",
  title: "Google Sheets rows to L1 core.Observation",
  version: "0.1.0",
  source: SheetsSource,
  sourceContract: { kind: "generic" },
  interfaces: [RowRecord],
  maps: [
    {
      id: "sheet_row",
      source: { dataset: "SheetRow" },
      target: { type: RowObservation, interface: RowRecord },
      subject: Norn.expression(SheetRowInput, (input) => input.id),
      sourceRecord: Norn.expression(SheetRowInput, (input) => input.id),
      properties: [
        { property: "observation_id", value: Norn.expression(SheetRowInput, (input) => input.id) },
        { property: "source_system", value: Norn.expression(SheetRowInput, () => "google_sheets") },
        { property: "source_record", value: Norn.expression(SheetRowInput, (input) => input.id) },
        { property: "spreadsheet_id", value: Norn.expression(SheetRowInput, (input) => input.spreadsheet_id) },
        { property: "sheet_range", value: Norn.expression(SheetRowInput, (input) => input.sheet_range) },
        { property: "row_index", value: Norn.expression(SheetRowInput, (input) => input.row_index) },
        { property: "row_key", value: Norn.expression(SheetRowInput, (input) => input.row_key) },
        { property: "cells_json", value: Norn.expression(SheetRowInput, (input) => input.cells_json) },
      ],
      gaps: [
        { member: "phenomenon_time", reason: "not_in_source", note: "Spreadsheet values ranges carry no per-row event timestamp." },
        { member: "result_time", reason: "derived_elsewhere", note: "Captured by the sync run timestamp." },
        { member: "knowledge_frontier", reason: "derived_elsewhere", note: "Assigned by the local cell ledger upon commit." },
      ],
    },
  ],
})

const AppendRangeInput = Schema.Struct({
  sync_id: Schema.String,
  seq: Schema.Int,
  spreadsheet_id: Schema.String,
  sheet_range: Schema.String,
  rows_appended: Schema.Int,
  direction: SyncDirection,
  values_json: Schema.String,
})

export const AppendRange = Norn.action({
  id: "sheets.range.append",
  title: "Append rows via POST /v4/spreadsheets/{spreadsheetId}/values/{range}:append",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: AppendRangeInput,
  output: Schema.Struct({ sync_id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: AppendRangeInput }),
      (ctx) => ctx.input.rows_appended > 0 && ctx.input.spreadsheet_id !== "" && ctx.input.sheet_range !== "",
      { root: "context" },
    ),
  ],
  commands: [
    {
      connector: "sheets.connector",
      operation: "create",
      doctype: "ValuesAppend",
      fields: {
        spreadsheet_id: Norn.expression(Schema.Struct({ input: AppendRangeInput }), (ctx) => ctx.input.spreadsheet_id, { root: "context" }),
        sheet_range: Norn.expression(Schema.Struct({ input: AppendRangeInput }), (ctx) => ctx.input.sheet_range, { root: "context" }),
        values_json: Norn.expression(Schema.Struct({ input: AppendRangeInput }), (ctx) => ctx.input.values_json, { root: "context" }),
      },
    },
  ],
  writes: [{ type: RangeSync, change: "created" }],
  effect: { kind: "upsert_input_object", type: RangeSync, objectIdField: "sync_id", writeMode: { kind: "create_only" } },
  access: { artifactId: "sheets.access.policy", version: "0.1.0" },
})

export const SheetsAccess = Norn.access({
  id: "sheets.access",
  title: "Google Sheets tabular sync authorization policy",
  version: "0.1.0",
  rules: [
    {
      ruleId: "sheets_appender",
      actions: ["norn.read", AppendRange],
      resourceType: RangeSync,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["OpsEditor", "DataSteward", "admin", "owner"] } }],
    },
  ],
})
