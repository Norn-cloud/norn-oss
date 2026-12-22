import { validImpactProjection } from "@norn/authoring/client"
import { receivableColumns, planReceivables } from "./receivables-import.ts"
import { financeContext } from "./finance-adapter.ts"
import type { AppDesign, AppField, DataPipeline, DataStep, FieldMap } from "./blueprint.ts"
import { modelNamespace, modelRole, recordTargets } from "./blueprint.ts"
import type { CellRow, Command, ImportRow, WorkContext } from "./work-items.ts"
import { appComparison, displayValue, isRecordDate, isRecordInteger, matchesRecord, recordTextFits } from "./record-model.ts"
import { fieldEntry, fieldGap, isTyped, sameStored, storedValue, type FieldInput } from "./record-fields.ts"

const MAX_BYTES = 262144
export const MAX_ROWS = 250
const MAX_FIELD_BYTES = 4096
const MAX_COLUMN_BYTES = 120
const MAX_STEPS = 32
const MAX_STEP_TEXT_BYTES = 512
export const MAX_TEST_INPUT_BYTES = 12288
export const MAX_TEST_ROWS = 10
const RECORD_KEY = /^[A-Za-z0-9_-]{1,48}$/
const RECEIVABLES = receivableColumns.map(column => column.key)
const RESERVED_FIELDS = new Set(["__proto__", "prototype", "constructor"])

type ParsedRow = { line: string; cells: string[]; error?: string; sample?: { text: string; ranges?: ColumnRange[] } }
type StepTrace = { key: string; label: string; field: string; input: string; output: string; error: string; skipped?: boolean }
type MappingTrace = { field:string; column:string; input:string; output:string; transform:FieldMap["transform"] }
type PreviewRow = { line: string; key: string; values: { field: string; value: string }[]; mappedValues: { field: string; value: string }[]; mappings:MappingTrace[]; steps: StepTrace[]; error: string; failedStep?: string }
type Csv = { headers: string[]; rows: ParsedRow[] }
type MappingResult = { headers: string[]; rows: PreviewRow[]; csv: Csv }

type ColumnRange = { start: number; end: number }

function parseLine(source: string, ranges?: ColumnRange[]): string[] {
  let start = 0
  const values: string[] = []
  let value = "", quoted = false, closed = false
  for (let i = 0; i < source.length; i++) {
    const character = source[i]!
    if (quoted) {
      if (character !== '"') value += character
      else if (source[i + 1] === '"') { i++; value += '"' }
      else { quoted = false; closed = true }
    } else if (character === ",") {
      ranges?.push({ start, end: i })
      start = i + 1
      values.push(value)
      value = ""
      closed = false
    } else if (character === '"' && value === "" && !closed) quoted = true
    else if (closed && character !== " " && character !== "\t") throw Error("Unexpected text after a closing quote.")
    else if (character === '"') throw Error("Check the quotation marks.")
    else if (!closed) value += character
  }
  if (quoted) throw Error("Close the quotation mark on this line.")
  ranges?.push({ start, end: source.length })
  values.push(value)
  if (values.some(cell => new TextEncoder().encode(cell).length > MAX_FIELD_BYTES))
    throw Error("A field is too long. Use 4,096 bytes or fewer.")
  return values
}

function parseCsv(source: string, sampleLimit = 0): Csv {
  if (typeof source !== "string" || new TextEncoder().encode(source).length > MAX_BYTES)
    throw Error("Choose a CSV file under 256 KB.")
  const withoutBom = source.replace(/^\ufeff/, "")
  const body = withoutBom.replace(/(?:\r?\n)+$/, "")
  if (!body) throw Error("Add a header row and at least one record.")
  const lines = body.split(/\r?\n/)
  if (lines.length < 2) throw Error("Add at least one record beneath the header.")
  if (lines.length > MAX_ROWS + 1) throw Error("Use 250 records or fewer per file.")
  const headers = parseLine(lines[0]!).map(header => header.trim())
  if (!headers.length || headers.some(header => !header || new TextEncoder().encode(header).length > MAX_COLUMN_BYTES))
    throw Error("Give every column a name of 120 bytes or fewer.")
  if (new Set(headers).size !== headers.length) throw Error("Column names must be unique.")
  const rows = lines.slice(1).map((line, index) => {
    if (line.includes("\r")) throw Error("Use one physical line per record.")
    const number = String(index + 2)
    const ranges: ColumnRange[] | undefined = index < sampleLimit ? [] : undefined
    try {
      const cells = parseLine(line, ranges)
      return { line: number, cells, ...(ranges && { sample: { text: line, ranges } }) }
    } catch (error) {
      const message = error instanceof Error ? error.message : "Check this row."
      return { line: number, cells: [], error: message, ...(ranges && { sample: { text: line } }) }
    }
  })
  return { headers, rows }
}

export function validKey(value: unknown): value is string {
  return typeof value === "string" && RECORD_KEY.test(value)
}

function validName(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 48 &&
    /^[a-z][a-z0-9_]*$/.test(value) && !RESERVED_FIELDS.has(value)
}

const STEP_OPERATIONS = ["trim", "upper", "lower", "replace", "prefix", "suffix", "require", "reject", "copy"]

function stepText(value: unknown) {
  return typeof value === "string" && new TextEncoder().encode(value).length <= MAX_STEP_TEXT_BYTES
}

function checkSteps(steps: DataStep[], fields: Set<string>, modelFields?: Map<string,AppField>) {
  if (!Array.isArray(steps) || steps.length > MAX_STEPS) throw Error("Use 32 pipeline steps or fewer.")
  const keys = new Set<string>()
  for (const step of steps) {
    if (!step || !validName(step.key) || keys.has(step.key) || typeof step.label !== "string" || !step.label.trim() || step.label.length > 120 ||
        !validName(step.field) || !fields.has(step.field) || !STEP_OPERATIONS.includes(step.operation) ||
        !stepText(step.value) || !stepText(step.replacement))
      throw Error("Each pipeline step needs a unique key, label, target field, supported operation, and bounded values.")
    keys.add(step.key)
    if (step.operation === "replace" && step.value === "")
      throw Error("A replace step needs a non-empty literal to find.")
    if (step.operation === "copy" && !fields.has(step.value))
      throw Error("A copy step must name another app field in its value.")
    if (step.when !== undefined) {
      if (!modelFields) throw Error("Conditional data steps are only supported for record apps.")
      if (!Array.isArray(step.when) || step.when.length < 1 || step.when.length > 6)
        throw Error("A conditional data step needs between 1 and 6 conditions.")
      step.when.forEach((condition,index) => appComparison(condition,`pipeline step ${step.key}.when[${index}]`,modelFields))
    }
  }
}

function applySteps(steps: DataStep[], currentValues: { field: string; value: string }[], traceEnabled: boolean, modelFields?: Map<string,AppField>) {
  const values = new Map(currentValues.map(value => [value.field, value.value]))
  const trace: StepTrace[] = []
  for (const step of steps) {
    const current = values.get(step.field) ?? ""
    if (step.when?.length) {
      let failedCondition = ""
      let applies = true
      for (const condition of step.when) {
        const checked=[condition.field,...(condition.other ? [condition.value] : [])].map(key=>({key,field:modelFields?.get(key),value:values.get(key) ?? ""}))
        const invalid=checked.find(({field,value})=>!field || (value.trim() === "" ? field.required || field.kind === "date" : !validValue(field,value)))
        if (invalid) {
          failedCondition=`cannot evaluate because ${invalid.field?.label ?? invalid.key} is not a valid ${invalid.field ? typeName(invalid.field.kind) : "field value"}`
          break
        }
        if (!matchesRecord([...modelFields!.values()],Object.fromEntries(checked.map(({key,field,value})=>[key,wireType(field!,value)])),condition,(field,row)=>row[field.key])) applies=false
      }
      if (failedCondition) {
        const message=`Step “${step.label}” ${failedCondition}.`
        if (traceEnabled) trace.push({key:step.key,label:step.label,field:step.field,input:current,output:current,error:message})
        return { values: [...values].map(([field, value]) => ({ field, value })), trace, failedStep: step.label, error: message }
      }
      if (!applies) {
        if (traceEnabled) trace.push({key:step.key,label:step.label,field:step.field,input:current,output:current,error:"",skipped:true})
        continue
      }
    }
    let next = current
    let failure = ""
    switch (step.operation) {
      case "trim": next = current.trim(); break
      case "upper": next = current.toLocaleUpperCase("en-US"); break
      case "lower": next = current.toLocaleLowerCase("en-US"); break
      case "prefix": next = step.value + current; break
      case "suffix": next = current + step.value; break
      case "replace": next = current.replaceAll(step.value, step.replacement); break
      case "copy": next = values.get(step.value) ?? ""; break
      case "require":
        if (step.value === "" ? current.trim() === "" : current !== step.value)
          failure = step.value === "" ? "requires a non-blank value" : "requires the exact value “" + step.value + "”"
        break
      case "reject":
        if (current === step.value) failure = "rejects the value “" + step.value + "”"
        break
    }
    const oversized = !failure && new TextEncoder().encode(next).length > MAX_FIELD_BYTES
    if (oversized) failure = "creates a value over 4,096 bytes"
    const stepError = failure ? "Step “" + step.label + "” " + failure + "." : ""
    if (traceEnabled) trace.push({key:step.key,label:step.label,field:step.field,input:current,output:failure ? current : next,error:stepError})
    if (failure) return { values: [...values].map(([field, value]) => ({ field, value })), trace, failedStep: step.label, error: stepError }
    values.set(step.field, next)
  }
  return { values: [...values].map(([field, value]) => ({ field, value })), trace, failedStep: undefined, error: "" }
}

function transform(map: FieldMap, value: string): string {
  switch (map.transform) {
    case "constant": return map.column
    case "trim": return value.trim()
    case "upper": return value.trim().toLocaleUpperCase("en-US")
    case "lower": return value.trim().toLocaleLowerCase("en-US")
    case "copy": return value
  }
}

export function checkPipeline(app: AppDesign): void {
  if (!app || !validName(app.id.replaceAll("-", "_")) || !["records", "receivables", "cash-count"].includes(app.kind))
    throw Error("Choose a valid app before configuring a data pipeline.")
  if (app.outbound && (app.kind !== "records" || !validImpactProjection(app.outbound) ||
      app.outbound.fields.some(({field})=>!app.model.fields.some(f=>f.key===field))))
    throw Error("Choose a destination path and distinct patch properties mapped to record fields.")
  if (app.kind === "cash-count") {
    if (app.pipeline !== null) throw Error("Cash count uses its own governed actions and cannot import records.")
    return
  }
  if (app.kind === "records") {
    const keys = new Set<string>()
    if (!Array.isArray(app.model?.fields) || !app.model.fields.length || !Array.isArray(app.model.roles))
      throw Error("Define the record fields and at least one role before connecting a file.")
    for (const field of app.model.fields) {
      if (!validName(field.key) || keys.has(field.key) || typeof field.label !== "string" ||
          !field.label.trim() || field.label.length > 120 || !["text", "int", "bool", "date", "money", "person", "link"].includes(field.kind) ||
          typeof field.required !== "boolean") throw Error("Every record field needs a unique key, label, type, and required setting.")
      keys.add(field.key)
    }
    if (keys.has("reference")) throw Error("The field key reference is reserved for the stable import key.")
    const roleKeys = new Set<string>()
    for (const role of app.model.roles) {
      if (!role || !validName(role.key) || roleKeys.has(role.key) || typeof role.label !== "string" ||
          !role.label.trim() || role.label.length > 120 || typeof role.create !== "boolean" || typeof role.edit !== "boolean")
        throw Error("Every app role needs a unique key, label, and create/edit grants.")
      roleKeys.add(role.key)
    }
    if (!app.model.roles.some(role => role.create)) throw Error("Give at least one app role permission to create records.")
  }
  if (!app.pipeline) throw Error("Choose a file key and map its columns to the app fields.")
  const { name, keyColumn, fields } = app.pipeline
  if (typeof name !== "string" || !name.trim() || name.length > 120 ||
      typeof keyColumn !== "string" || !keyColumn.trim() || keyColumn.length > MAX_COLUMN_BYTES ||
      !Array.isArray(fields) || !fields.length || fields.length > 64)
    throw Error("Give the pipeline a name, a key column, and at least one field mapping.")
  if (app.kind === "records") {
    const targets = new Set<string>()
    const modelFields = new Map(app.model.fields.map(field => [field.key, field]))
    for (const map of fields) {
      if (!map || !validName(map.field) || targets.has(map.field) || !modelFields.has(map.field))
        throw Error("Each mapped field must name one app field exactly once.")
      if (typeof map.column !== "string" || !map.column.trim() || map.column.length > MAX_COLUMN_BYTES ||
          !["copy", "trim", "upper", "lower", "constant"].includes(map.transform))
        throw Error("Each mapping needs a column or constant and a supported transform.")
      targets.add(map.field)
    }
    for (const field of app.model.fields) if (field.required && !targets.has(field.key))
      throw Error("Map a source column into the required field “" + field.label + "”.")
    checkSteps(app.pipeline.steps ?? [], new Set(app.model.fields.map(field => field.key)), new Map(app.model.fields.map(field=>[field.key,field])))
    if (!app.model.roles.some(role => role.create)) throw Error("No app role can create these records.")
    return
  }
  if (app.kind === "receivables") {
    if (fields.length !== RECEIVABLES.length) throw Error("Receivables maps the 11 columns in examples/template.csv.")
    const targets = new Set<string>()
    for (const map of fields) {
      if (!map || !RECEIVABLES.includes(map.field) || targets.has(map.field) ||
          typeof map.column !== "string" || !map.column.trim() || map.column.length > MAX_COLUMN_BYTES ||
          !["copy", "trim", "upper", "lower", "constant"].includes(map.transform))
        throw Error("Map each receivables field to one CSV column or a fixed value.")
      targets.add(map.field)
    }
    if (targets.size !== RECEIVABLES.length || RECEIVABLES.some(field => !targets.has(field)))
      throw Error("Receivables requires all 11 columns in examples/template.csv.")
    checkSteps(app.pipeline.steps ?? [], new Set(RECEIVABLES))
  }
}

export function feedColumns(app: AppDesign): string[] {
  const pipeline = app.pipeline
  if (!pipeline) return []
  return [...new Set(pipeline.fields.filter(m => m.transform !== "constant" && m.column !== pipeline.keyColumn).map(m => m.column))]
}

export function defaultPipeline(app: AppDesign): DataPipeline {
  if (app.kind === "cash-count") throw Error("Cash count has no file import. Use its count and review actions.")
  if (app.kind === "receivables") return {
    name: "Receivables CSV",
    keyColumn: "order",
    fields: RECEIVABLES.map(field => ({ column: field, field, transform: "copy" as const })),
  }
  const fields: AppField[] = app.model.fields
  if (!fields.length) throw Error("Add record fields before creating a data pipeline.")
  return { name: app.title + " CSV", keyColumn: "reference", fields: fields.map(field => ({
    column: field.key, field: field.key, transform: "trim",
  })) }
}

function mappingForRow(app: AppDesign, headers: string[], cells: string[], line: string, traceEnabled: boolean): PreviewRow {
  const pipeline = app.pipeline!
  const source = new Map(headers.map((header, index) => [header, cells[index] ?? ""]))
  const values: PreviewRow["values"] = []
  const mappings: MappingTrace[] = []
  const errors: string[] = []
  for (const map of pipeline.fields) {
    if (map.transform !== "constant" && !source.has(map.column)) continue
    const raw = map.transform === "constant" ? map.column : source.get(map.column)!
    const output = transform(map, raw)
    values.push({ field: map.field, value: output })
    if (traceEnabled) mappings.push({field:map.field,column:map.column,input:raw,output,transform:map.transform})
  }
  const mappedValues = values.map(value => ({...value}))
  const stepped = applySteps(pipeline.steps ?? [], values,traceEnabled,app.kind === "records" ? new Map(app.model.fields.map(field=>[field.key,field])) : undefined)
  if (cells.length !== headers.length) errors.push("Expected " + headers.length + " columns but found " + cells.length + ".")
  const key = (source.get(pipeline.keyColumn) ?? "").trim()
  if (!source.has(pipeline.keyColumn)) errors.push("The stable key column “" + pipeline.keyColumn + "” is missing.")
  if (!validKey(key)) errors.push("Use a stable key of 1–48 letters, numbers, underscores, or hyphens.")
  if (app.kind === "records" && !stepped.error) {
    const mapped = new Map(stepped.values.map(entry => [entry.field, entry.value]))
    for (const field of app.model.fields) {
      const value = mapped.get(field.key)
      if (value === undefined || value.trim() === "") {
        if (field.required || field.kind === "date") errors.push("“" + field.label + "” is required.")
        continue
      }
      if (!validValue(field, value)) errors.push(invalidValue(field,value))
    }
  }
  return { line, key, values: stepped.values, mappedValues, mappings, steps:stepped.trace, error: [stepped.error, ...errors].filter(Boolean).join(" "),
    ...(stepped.failedStep ? { failedStep: stepped.failedStep } : {}) }
}

function typeName(kind: AppField["kind"]) {
  return kind === "int" ? "whole number" : kind === "bool" ? "true or false" : kind === "money" ? "amount" : kind === "link" ? "linked record" : kind
}

const invalidValue = (field: AppField, value: string) => isTyped(field) ? fieldGap(field,value) + "." : "“" + field.label + "” must be a valid " + typeName(field.kind) + "."

function validValue(field: AppField, value: string) {
  if (isTyped(field)) return !fieldGap(field,value)
  if (field.kind === "text") return recordTextFits(value)
  if (field.kind === "int") return isRecordInteger(value)
  if (field.kind === "bool") return value === "true" || value === "false"
  return isRecordDate(value)
}

function parseFailureRow(error: string): PreviewRow { return { line: "1", key: "", values: [], mappedValues:[], mappings:[], steps:[], error } }

function mapCsv(app: AppDesign, source: string, traceLimit = 0, sampleLimit = 0): MappingResult {
  checkPipeline(app)
  let parsed: Csv
  try { parsed = parseCsv(source, sampleLimit) }
  catch (error) {
    const message = error instanceof Error ? error.message : "Couldn’t read this file. Check its CSV format."
    return { headers: [], rows: [parseFailureRow(message)], csv: { headers: [], rows: [] } }
  }
  const required = new Set(app.pipeline!.fields.filter(field => field.transform !== "constant").map(field => field.column))
  const missing = [...required].filter(column => !parsed.headers.includes(column))
  const rows = parsed.rows.map((row,index) => {
    const malformed = "error" in row ? row.error : ""
    if (malformed) return { line: row.line, key: "", values: [], mappedValues:[], mappings:[], steps:[], error: malformed }
    const mapped = mappingForRow(app, parsed.headers, row.cells, row.line,index < traceLimit)
    if (missing.length) mapped.error = [mapped.error, "Missing CSV column" + (missing.length > 1 ? "s " : " ") + missing.map(column => "“" + column + "”").join(", ") + "."].filter(Boolean).join(" ")
    return mapped
  })
  return { headers: parsed.headers, rows, csv: parsed }
}

export function mappingPreview(app: AppDesign, csv: string) {
  const sampleLimit = typeof csv === "string" && new TextEncoder().encode(csv).length <= MAX_TEST_INPUT_BYTES ? MAX_TEST_ROWS : 0
  const mapped = mapCsv(app, csv, MAX_TEST_ROWS, sampleLimit)
  const header = sampleLimit && mapped.headers.length ? csv.replace(/^\ufeff/, "").split(/\r?\n/, 1)[0]! : ""
  const samples = mapped.csv.rows.slice(0, sampleLimit).map(({sample}, index) => ({ ...sample!, row: mapped.rows[index]! }))
  return { headers: mapped.headers, rows: mapped.rows, header, samples }
}

export function saveTestInput(app: AppDesign, source: string): { rows:number; bytes:number } {
  checkPipeline(app)
  const bytes = new TextEncoder().encode(source).length
  if (bytes === 0 || bytes > MAX_TEST_INPUT_BYTES) throw Error("Save a non-empty CSV under 12 KB.")
  const parsed = parseCsv(source)
  if (parsed.rows.length > MAX_TEST_ROWS) throw Error("Save 10 sample rows or fewer.")
  app.sampleCsv = source
  return {rows:parsed.rows.length,bytes}
}

export function clearTestInput(app: AppDesign): void {
  delete app.sampleCsv
}

export function pipelineTrace(app: AppDesign, source: string) {
  const held = (error:string) => ({headers:[],rows:[{line:"Saved input",key:"",mappedValues:[],mappings:[],values:[],steps:[],error,failedStep:"",held:true}]})
  if (new TextEncoder().encode(source).length > MAX_TEST_INPUT_BYTES) return held("Saved test input exceeds 12 KB. Clear it and save a smaller sample.")
  let parsed: Csv
  try { parsed = parseCsv(source) }
  catch (error) { return held(error instanceof Error ? error.message : "Couldn’t read this sample.") }
  if (parsed.rows.length > MAX_TEST_ROWS) return held("Saved test input exceeds 10 rows. Clear it and save a smaller sample.")
  try {
    const mapped = mapCsv(app,source,MAX_TEST_ROWS)
    return {headers:mapped.headers,rows:mapped.rows.map(row => ({line:row.line,key:row.key,mappedValues:row.mappedValues,mappings:row.mappings,values:row.values,steps:row.steps,error:row.error,failedStep:row.failedStep ?? "",held:row.error !== ""}))}
  } catch (error) {
    return held(error instanceof Error ? error.message : "Update the pipeline, then save this sample again.")
  }
}

function csvCell(value: string) {
  return /[",\r\n]/.test(value) ? '"' + value.replaceAll('"', '""') + '"' : value
}

function receivablesSource(mapped: MappingResult) {
  const lines = mapped.rows.flatMap(row => {
    if (row.error) return []
    const byField = new Map(row.values.map(value => [value.field, value.value]))
    return [RECEIVABLES.map(field => csvCell(byField.get(field) ?? "")).join(",")]
  })
  return RECEIVABLES.join(",") + "\n" + lines.join("\n")
}

function wireType(field: AppField, value: string): string | number | boolean {
  if (field.kind === "int") return value === "" ? 0 : Number(value)
  if (field.kind === "bool") return value === "" ? false : value === "true"
  return value
}

export async function planPipeline(app: AppDesign, context: WorkContext, source: string, sample: boolean): Promise<ImportRow[]> {
  checkPipeline(app)
  if (app.kind === "cash-count") throw Error("Cash count does not import files. Use its count and review actions.")
  if (app.kind === "receivables") {
    const local=financeContext(app,context)
    if (sample) return planReceivables(local, "", true)
    const mapped = mapCsv(app, source)
    const validRows = mapped.rows.filter(row => !row.error)
    const result = validRows.length
      ? await planReceivables(local, receivablesSource({ ...mapped, rows: validRows }), false)
      : []
    let cursor = 0
    return mapped.rows.map(row => {
      if (row.error) return { line: row.line, label: "Row " + row.line, status: "Held", reason: row.error }
      const entry = result[cursor++]
      return entry ? { ...entry, line: row.line } : { line: row.line, label: "Row " + row.line, status: "Held", reason: "The row could not be checked against this workspace." }
    })
  }
  if (sample) throw Error("This app has no built-in sample records. Use a CSV in a practice workspace.")
  return planRecords(app,context,mapCsv(app,source).rows)
}

async function planRecords(app:AppDesign,context:WorkContext,previews:PreviewRow[], destination?:CellRow[]) {
  const rows: ImportRow[] = previews.map(row => ({ line: row.line, label: row.key || "Row " + row.line,
    status: row.error ? "Held" : "Pending", reason: row.error, ...(row.failedStep && validKey(row.key) ? {recordCheck:"rule"} : {}) }))
  if (!previews.some(row => !row.error)) return rows
  const createRoles = app.model.roles.filter(role => role.create)
  const allowed = createRoles.some(role => context.roles.includes(modelRole(app, role.key)))
  if (!allowed) {
    for (const row of rows) if (row.status === "Pending") { row.status = "Held"; row.recordCheck = "denied"; row.reason = "Your workspace assignment does not allow creating these records." }
    return rows
  }
  const namespace = modelNamespace(app)
  const existing = destination ?? await context.read(namespace + ".Record")
  const byReference = new Map(existing.flatMap(row => typeof row.values.reference === "string"
    ? [[row.values.reference, row] as const] : []))
  const accepted = new Map<string, Record<string, FieldInput>>()
  for (const row of rows) {
    if (row.status !== "Pending") continue
    const preview = previews.find(item => item.line === row.line)!
    const fields = app.model.fields
    const input: Record<string, FieldInput> = { reference: preview.key }
    let invalid = ""
    for (const field of fields) {
      const text = preview.values.find(item => item.field === field.key)?.value
      const value = text ?? ""
      if (value.trim() === "" && (field.required || field.kind === "date")) {
        invalid = "“" + field.label + "” is required."; break
      }
      if (value.trim() !== "" && !validValue(field, value)) { invalid = invalidValue(field,value); break }
      Object.assign(input,isTyped(field) ? fieldEntry(field,value) : { [field.key]: wireType(field,value) })
    }
    if (invalid) { row.status = "Held"; row.reason = invalid; continue }
    row.detail=fields.map(field=>field.label+" · "+((isTyped(field) ? displayValue(field,storedValue(field,input)) : String(input[field.key])) || "—")).join("\n")
    const repeated = accepted.get(preview.key)
    if (repeated) {
      const same = JSON.stringify(repeated) === JSON.stringify(input)
      row.status = same ? "Unchanged" : "Held"
      row.recordCheck = same ? "duplicate" : "conflict"
      row.reason = same ? "The same record appears earlier in this file." : "This key appears with different values in this file."
      continue
    }
    const current = byReference.get(preview.key)
    if (current) {
      const same = fields.every(field => isTyped(field) ? sameStored(field,current.values,input) : current.values[field.key] === input[field.key])
      row.status = same ? "Unchanged" : "Held"
      row.recordCheck = same ? "existing" : "conflict"
      row.reason = same ? "This record is already in the workspace." : "This key already exists with different values."
      accepted.set(preview.key, input)
      continue
    }
    accepted.set(preview.key, input)
    row.status = "Ready"
    row.reason = "Create this record in " + app.title + "."
    const record = preview.key
    row.command = { action: namespace + ".create", ids: recordTargets(app,record), input } satisfies Command
  }
  return rows
}

export async function planFeed(app: AppDesign, source: AppDesign, selected: CellRow[], context: WorkContext, destination?:CellRow[]) {
  checkPipeline(app)
  const {feed,pipeline} = app
  if (app.kind !== "records" || !pipeline || !feed || source.kind !== "records" || source.id !== feed.app || feed.app === app.id)
    throw Error("Invalid record source")
  const keys = feedColumns(app)
  const columns = keys.map(key => feed.columns.find(m => m.column === key)?.field)
  const valid = new Set(["reference",...source.model.fields.map(field => field.key)])
  if (keys.length !== feed.columns.length || columns.some(key => !key || !valid.has(key))) throw Error("Invalid source field")
  const headers = [pipeline.keyColumn,...keys]
  const records = [...selected].sort((a,b)=>a.id<b.id ? -1 : a.id>b.id ? 1 : 0)
  if (records.length > MAX_ROWS) throw Error("Too many selected records")
  const previews = records.map((row,index) => {
    if (row.id !== row.values.reference || !Number.isSafeInteger(row.version) || row.version < 1)
      throw Error("Invalid record identity")
    const cells = columns.map(key => {
      const field = source.model.fields.find(item => item.key === key && isTyped(item))
      const value = field ? storedValue(field,row.values) : row.values[key!]
      if ((!field && !Object.hasOwn(row.values,key!)) || (field?.required && value === "") || !["string","boolean","number"].includes(typeof value))
        throw Error("Unavailable source field")
      return String(value)
    })
    return mappingForRow(app,headers,[row.id,...cells],String(index+1),true)
  })
  const snapshot = records.map((r,i) => [r.id,r.version,previews[i]!.values])
  if (new TextEncoder().encode(JSON.stringify(snapshot)).length > MAX_BYTES) throw Error("Too much data selected")
  const entries = await planRecords(app,context,previews,destination)
  return entries.map((entry,i) => {
    const row=records[i]!
    const header=source.title + " · " + row.id + " · Version " + row.version
    return {...entry,sourceVersion:row.version,detail:[header,entry.detail].filter(Boolean).join("\n")}
  })
}
