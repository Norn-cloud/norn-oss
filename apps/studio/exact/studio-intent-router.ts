import { evidenceMap } from "./studio-stream-blocks.ts"
import { readDocument } from "../src/lib/exact.ts"
import { rankedDirectory, words, type DirectoryRow } from "./lookup.ts"
import type { parseIntent, IntentAction } from "./studio-intent-composer.ts"
import type { ViewWidget } from "./view-widgets.ts"
import type { Send } from "./work-session.ts"

type Draft = ReturnType<typeof parseIntent>
export type IntentBinding = {
  request: Send
  page: string
  searchEnabled: boolean
  classifierEnabled?: boolean
  widgets?: readonly ViewWidget[]
  snapshot?: number
}

type Analysis = {status:"available"; view:string; snapshot:number; values:string[]} | {status:"stale"|"unavailable"}
const unavailable = {status:"unavailable"} as const
const analytical = /^(?:compare|comparison|total|sum|average|count|how many)\b|\b(?:versus|vs)\b/
const decimal = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/

export function analyticalIntent(text:string) {
  return !text.trim().startsWith("@") && analytical.test(words(text))
}

async function analyze(binding:IntentBinding, text:string, signal:AbortSignal):Promise<Analysis> {
  const query = " "+words(text)+" "
  const mentions = (name:string) => query.includes(" "+words(name)+" ")
  const candidates = binding.widgets?.filter(widget =>
    /^[A-Za-z][A-Za-z0-9_-]{0,63}\.[A-Za-z][A-Za-z0-9_-]{0,63}$/.test(widget.view) && (widget.kind === "metrics" || widget.kind === "chart") &&
    (mentions(widget.view.split(".")[1]!) || (widget.kind === "metrics" ? widget.columns.some(mentions) : mentions(widget.value))))
  const widget = candidates?.[0]
  if (candidates?.length !== 1 || !widget || (widget.kind !== "metrics" && widget.kind !== "chart")) return unavailable
  const {view} = widget
  try {
    const response = await binding.request("/v1/views/"+view,{method:"GET",signal,cache:"no-store"})
    if (response.status === 409 || response.status === 412) return {status:"stale"}
    if (!response.ok) return unavailable
    const {document:data,numbers} = readDocument<{
      viewId:string; snapshotVersion:number; rows:Record<string,unknown>[]; stale?:boolean
    }>(await response.text(),"live")
    const snapshot = data.snapshotVersion
    if (data.viewId !== view || !Number.isSafeInteger(snapshot) || snapshot < 0) return unavailable
    if (data.stale === true || (binding.snapshot !== undefined && snapshot !== binding.snapshot)) return {status:"stale"}
    if (!Array.isArray(data.rows) || !data.rows.length || data.rows.length > 24 ||
        (widget.kind === "metrics" && data.rows.length !== 1)) return unavailable
    const values = data.rows.flatMap((row,index) => {
      const columns = widget.kind === "metrics" ? widget.columns : [widget.value]
      return columns.map(column => {
        const raw = row[column]
        const value = typeof raw === "number" ? numbers.get("/rows/"+index+"/"+column) : raw
        const label = widget.kind === "metrics" ? column : row[widget.label]
        if (typeof value !== "string" || !decimal.test(value) || typeof label !== "string" || !label.trim())
          throw Error("Incomplete view")
        return label+" "+value
      })
    })
    return {status:"available",view,snapshot,values}
  } catch { return unavailable }
}

export async function routeIntent(binding:IntentBinding, draft:Draft, actions:readonly IntentAction[],
  rows:readonly DirectoryRow[], signal:AbortSignal, attachment?:string) {
  signal.throwIfAborted()
  if (analyticalIntent(draft.text)) {
    const analysis = await analyze(binding,draft.text,signal)
    signal.throwIfAborted()
    const prompt = analysis.status === "available" ? analysis.values.join(" · ") :
      analysis.status === "stale" ? "Report is stale" : "Report unavailable"
    return {matches:[],analysis,prompt}
  }
  const found = draft.conflict ? {matches:[]} : await rankedDirectory(rows,draft.query,
    binding.searchEnabled ? binding.request : undefined,signal)
  const {matches} = found
  signal.throwIfAborted()
  const ambiguous = draft.conflict || (!draft.action && draft.text.trim() && !draft.text.trim().startsWith("@"))
  if (binding.classifierEnabled && actions.length && (attachment || ambiguous)) {
    const response = await binding.request("/v1/intent/suggest",{
      method:"POST",headers:{"content-type":"application/json"},signal,
      body:JSON.stringify({page:binding.page,text:draft.text,attachment,actions:actions.map(action => action.id)}),
    }).catch(() => undefined)
    if (response && [401,403,409].includes(response.status)) throw Error("Directory access changed")
    const result = response?.ok ? await response.json().catch(() => null) : null
    signal.throwIfAborted()
    const suggestion = actions.find(action => action.id === result?.suggestion)
    if (suggestion) {
      const extraction:Awaited<ReturnType<typeof clairic>> | undefined = result.extraction
      const summary = extraction?.evidence.fields.map(field => field.label+" "+field.value) ?? []
      return {matches,corrected:found.corrected,suggestion:suggestion.id,extraction,
        prompt:[...found.prompt ? [found.prompt] : [],"Suggested action",suggestion.phrases[0],...summary].join(" · ")}
    }
  }
  return {...found}
}

type Scalar = "text" | "number" | "date" | "time" | "datetime" | "duration"
type Range = {min:number; max:number; step?:number}
export type ClairicField = {instructions?:string} & (
  | {type:"text" | "date" | "time" | "datetime"}
  | {type:"number"; unit?:string; decimals?:number}
  | {type:"duration"; unit:"seconds"|"minutes"|"hours"|"days"|"weeks"|"months"|"years"}
  | {type:"list"; items:"text"|"number"|"date"}
  | ({type:"estimate"} & Range)
  | ({type:"forecast"; horizon:number} & Range)
)
type Extraction = {state:string; fields:Readonly<Record<string,ClairicField>>; images?:readonly string[]}
export type ClairicGrant = Extraction & {revision:string; documents?:readonly {base64:string; pages:number}[]}
export type ClairicInference = (model:"@cf/cloudflare/clairic",body:Extraction & {
  model:"clairic"; documents?:readonly string[]
}) => Promise<unknown>

function object(raw:unknown):Record<string,unknown> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw Error("Invalid extraction")
  return raw as Record<string,unknown>
}

function number(raw:unknown) {
  if (typeof raw !== "number" || !Number.isFinite(raw)) throw Error("Invalid number")
  return raw
}

function probability(raw:unknown) {
  const value = number(raw)
  if (value < 0 || value > 1) throw Error("Invalid probability")
  return value
}

function scalar(kind:Scalar, raw:unknown) {
  if (kind === "number" || kind === "duration") return number(raw)
  if (typeof raw !== "string" || !raw.trim()) throw Error("Missing field")
  const time = /^(?:[01]\d|2[0-3]):[0-5]\d(?::[0-5]\d(?:\.\d+)?)?$/
  if (kind === "text" || kind === "time" && time.test(raw)) return raw
  const date = raw.slice(0,10)
  if (/^\d{4}-\d{2}-\d{2}$/.test(date) && new Date(date).toISOString().slice(0,10) === date &&
      (kind === "date" && raw === date || kind === "datetime" && raw[10] === "T" &&
        time.test(raw.slice(11).replace(/(?:Z|[+-](?:[01]\d|2[0-3]):[0-5]\d)$/,"")))) return raw
  throw Error("Invalid temporal value")
}

function interval(raw:unknown, range:Range) {
  const item = object(raw)
  const p10 = number(item.p10), median = number(item.median), p90 = number(item.p90)
  for (const key of ["p_above","p_below","confidence","p_null"])
    if (item[key] !== undefined) probability(item[key])
  if (item.value !== undefined && number(item.value) !== median) throw Error("Inconsistent estimate")
  if (p10 < range.min || p10 > median || median > p90 || p90 > range.max)
    throw Error("Invalid interval")
  return {p10,median,p90}
}

function fieldValue(spec:ClairicField, answer:Record<string,unknown>) {
  const {value} = answer
  if (value === null) return null
  if (spec.type === "forecast") {
    if (!Array.isArray(answer.steps) || answer.steps.length !== spec.horizon) throw Error("Invalid horizon")
    return Array.from(answer.steps,step => interval(step,spec))
  }
  if (spec.type === "estimate") return interval(answer,spec)
  if (spec.type === "list") {
    if (!Array.isArray(value)) throw Error("Invalid list")
    return Array.from(value,item => scalar(spec.items,item))
  }
  if (spec.type === "duration" && answer.unit !== spec.unit) throw Error("Unexpected duration unit")
  return scalar(spec.type,value)
}

function validateAnswer(spec:ClairicField, raw:unknown) {
  const answer = object(raw)
  if (answer.type !== spec.type || (answer.valid !== undefined && answer.valid !== true) ||
      (answer.complete !== undefined && answer.complete !== true)) throw Error("Invalid answer")
  const distribution = spec.type === "estimate" || spec.type === "forecast"
  const confidence = distribution && answer.confidence === undefined ? undefined : probability(answer.confidence)
  const p_null = (distribution || spec.type === "list") && answer.p_null === undefined ? undefined : probability(answer.p_null)
  const value = fieldValue(spec,answer)
  let needsReview = value === null || confidence === undefined || confidence < 0.9 || p_null === undefined || p_null > 0.1
  if (spec.type === "forecast" && Array.isArray(answer.steps)) {
    for (const step of answer.steps) {
      const item = object(step)
      if (item.confidence !== undefined && probability(item.confidence) < 0.9 ||
          item.p_null !== undefined && probability(item.p_null) > 0.1) needsReview = true
    }
  }
  if (spec.type === "list" && Array.isArray(value)) {
    for (const key of ["confidences","p_nulls"]) {
      const scores = answer[key]
      if (scores === undefined) continue
      if (!Array.isArray(scores) || scores.length !== value.length) throw Error("Incomplete scores")
      for (const score of scores) if (key === "confidences" ? probability(score) < 0.9 : probability(score) > 0.1)
        needsReview = true
    }
  }
  return {confidence,p_null,needsReview,value:needsReview ? null : value,...(distribution ? {intervals:value} : {})}
}

export async function clairic(authorize:()=>ClairicGrant | undefined, run:ClairicInference) {
  const grant = authorize()
  if (!grant?.revision.trim()) throw Error("Extraction unavailable")
  const snapshot = JSON.stringify(grant)
  const {state,fields,images,documents} = grant
  const entries = Object.entries(fields)
  if (!entries.length || (!state.trim() && !images?.length && !documents?.length)) throw Error("Missing extraction input")
  for (const [id,spec] of entries) {
    if (!/^[a-z][a-z0-9_]{0,62}$/.test(id)) throw Error("Invalid field name")
    if (spec.type === "forecast" && (!Number.isInteger(spec.horizon) || spec.horizon < 1 || spec.horizon > 64))
      throw Error("Invalid horizon")
    if ((spec.type === "estimate" || spec.type === "forecast") && (number(spec.min) >= number(spec.max) ||
        spec.step !== undefined && number(spec.step) <= 0)) throw Error("Invalid bounds")
  }
  let pages = images?.length ?? 0
  for (const doc of documents ?? []) {
    if (!Number.isSafeInteger(doc.pages) || doc.pages < 1) throw Error("Unknown page count")
    pages += doc.pages
  }
  if (pages > 4) throw Error("Too many pages")
  const pdfs = documents?.map(doc => doc.base64)
  for (const data of [...images ?? [],...pdfs ?? []]) {
    if (!data || !/^[A-Za-z0-9+/]+={0,2}$/.test(data) || atob(data).length > 4194304) throw Error("Invalid media")
  }
  const body = {model:"clairic" as const,state,fields,...(images ? {images} : {}),...(pdfs ? {documents:pdfs} : {})}
  if (new TextEncoder().encode(JSON.stringify(body)).length > 16777216) throw Error("Extraction request too large")
  const response = object(await run("@cf/cloudflare/clairic",body))
  if (snapshot !== JSON.stringify(authorize())) throw Error("Stale extraction")
  const answers = object(response.answers)
  if ((response.model !== undefined && !["clairic","clairic-27b"].includes(String(response.model))) ||
      (response.truncated !== undefined && response.truncated !== false) || Object.keys(answers).length !== entries.length ||
      entries.some(([name]) => !Object.hasOwn(answers,name))) throw Error("Incomplete extraction")
  const candidates = entries.map(([id,spec]) => ({id,type:spec.type,...validateAnswer(spec,answers[id])}))
  const evidence = evidenceMap({title:"Review extracted fields",notice:"Check against the original before confirming.",
    fields:candidates.map(({id,value,needsReview}) => ({id,label:id,tone:needsReview ? "amber" : "indigo",
      value:needsReview ? "Needs review" : typeof value === "string" ? value : JSON.stringify(value)}))})
  return {candidates,evidence}
}
