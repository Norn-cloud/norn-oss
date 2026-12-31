import { viewLabel, installedViews } from "./installed-views.ts"
import { studioTone, type ViewPresentation } from "./labels.ts"
import { reportScale } from "./review-input.ts"
import { reviewEntry } from "./lookup.ts"
import { reviewSummary } from "./review.ts"
import { digest } from "./work-items.ts"
import { caseView, caseObject, projectedFields } from "./review-binding.ts"
import { formatNumber, isTitleText } from "./record-model.ts"

type Page = Awaited<ReturnType<typeof installedViews>>[number]
export type ViewRow = Page["rows"][number]
type Field = ViewRow["fields"][number]
type Scope = { org: string; env: string }

class ReportRecordError extends Error {
  readonly caseRef: string
  readonly recordId: string
  readonly revision: number | null
  constructor(message: string, caseRef: string, recordId: string, revision: number | null) {
    super(message)
    this.caseRef = caseRef
    this.recordId = recordId
    this.revision = revision
  }
}

function objectLabel(id: string) {
  return viewLabel(id.slice(id.lastIndexOf(".") + 1))
}

function title(id: string, authored?: string) {
  if (authored) return authored
  return id === caseView ? "Report reconciliation" : objectLabel(id)
}

const technical = (field: Field) =>
  /(?:^|_)(digest|sha256|hash|fingerprint|token|key|schema|pin)(?:_|$)/i.test(field.id) ||
  /^(?:sha256:)?[0-9a-f]{48,}$/i.test(field.value)
const numeric = (field: Field) => !field.missing && ["int","quantity","decimal"].includes(field.type)
const ordinary = (field: Field) => !field.missing && !technical(field) && field.value.trim() !== ""
const shown = (f: Field) => typeof f.display === "string" && f.display !== "" ? f.display : f.value
const metric = (f: Field) => ({ id:f.id, label:f.label, value:shown(f), tone:"neutral" })
const titleIds = ["display_name","name","title","label","customer","reference","code"]
const titled = (f: Field) => f.type === "text" && !/(?:^|_)(?:status|state|stage)$/.test(f.id) && isTitleText(f.value)
const full = (v: string) => v.trim().length > 0
const validCaseRef = (v: string) =>
  v.length > 0 && v.trim() === v && v.normalize("NFC") === v &&
  !/[\u0000-\u001f\u007f]|\p{Cf}/u.test(v) && new TextEncoder().encode(v).byteLength <= 120

function parseIdentity(identity: string): [string, string] {
  const parsed: unknown = JSON.parse(identity)
  if (!Array.isArray(parsed) || parsed.length !== 2 || typeof parsed[0] !== "string" || !parsed[0] ||
      typeof parsed[1] !== "string" || !parsed[1])
    throw Error("Missing view scope")
  return [parsed[0], parsed[1]]
}

function pageScope(pin: string, expectedUser: string, expectedOrg: string): Scope {
  const parsed: unknown = JSON.parse(pin)
  if (!Array.isArray(parsed) || typeof parsed[0] !== "string") throw Error("Missing view scope")
  const scope: unknown = JSON.parse(parsed[0])
  if (!scope || typeof scope !== "object" || Array.isArray(scope)) throw Error("Missing view scope")
  const { org, env, user } = scope as Record<string, unknown>
  if (typeof org !== "string" || !org || typeof env !== "string" || !env) throw Error("Missing view scope")
  if (org !== expectedOrg || user !== expectedUser) throw Error("Workspace changed")
  return { org, env }
}

function readReportColumns(row: ViewRow) {
  if (!row || typeof row !== "object" || !Array.isArray(row.fields)) throw Error("Unexpected report column")
  const fields = new Map<string, Field>()
  for (const field of row.fields) {
    if (!field || typeof field !== "object" || typeof field.id !== "string" || fields.has(field.id))
      throw Error("Unexpected report column")
    fields.set(field.id, field)
  }
  const values: Record<string, string> = {}
  for (const [key, spec] of Object.entries(projectedFields)) {
    const f = fields.get(key)
    if (!f || !f.source || typeof f.source !== "object" || f.source.kind !== "field" || f.source.field !== key ||
        f.type !== spec.schema.kind || typeof f.missing !== "boolean" || typeof f.value !== "string" ||
        (f.missing && !spec.nullable) || (f.missing && f.value !== ""))
      throw Error("Unexpected report column")
    values[key] = f.missing ? "" : f.value
  }
  return values
}

export function reportMoney(value: string, currency: string) {
  const scale = reportScale(currency)
  if (!/^-?(0|[1-9]\d*)$/.test(value)) throw Error("Invalid minor units")
  if (scale === undefined) return formatNumber(value) + " " + currency + " (minor units)"
  const digits = value.replace(/^-/, "").padStart(scale + 1,"0")
  const whole = (scale ? digits.slice(0,-scale) : digits).replace(/\B(?=(\d{3})+(?!\d))/g,",")
  return (value.startsWith("-") ? "−" : "") + whole + (scale ? "." + digits.slice(-scale) : "") + " " + currency
}

export function reportRecord(row: ViewRow) {
  const values = readReportColumns(row)
  const case_ref = values.case_ref!
  if (!validCaseRef(case_ref)) throw Error("Inconsistent report summary")
  const id = values.id!, rawRevision = values.revision!
  const revision = /^[1-9]\d*$/.test(rawRevision) ? Number(rawRevision) : NaN
  const validRevision = Number.isSafeInteger(revision) && revision >= 1 ? revision : null
  const recordId = full(id) ? id.trim() : ""
  const report_digest = values.report_digest!, currency = values.currency!, status = values.status!
  const printed = values.printed_total_minor!, lines = values.line_total_minor!, delta = values.difference_minor!
  const repeated = values.repeated_printed_total_minor!, copies = values.repeated_rows!, signals = values.outstanding_signal_count!
  const page = values.page!, line = values.line!, otherPage = values.duplicate_page!, otherLine = values.duplicate_line!
  const observations = values.observed_rows!, windowComplete = values.window_complete!
  const duplicate = copies !== "0"
  if (![id,report_digest,values.opened_by!,values.source_receipt_ref!,values.source_evidence_key!,
        values.receipt_digest!,values.redacted_source_key!,values.report_schema!,values.receipt_schema!].every(full) ||
      !/^[A-Z]{3}$/.test(currency) || !["pending","confirmed","correction_requested"].includes(status) ||
      validRevision === null ||
      !/^[1-9][0-9]{0,6}$/.test(observations) ||
      ![report_digest,values.receipt_digest!].every(v => /^sha256:[a-f0-9]{64}$/.test(v)) ||
      ![printed,lines,copies,signals,...(repeated === "" ? [] : [repeated])].every(v => /^(0|[1-9]\d*)$/.test(v) && Number.isSafeInteger(Number(v))) ||
      Number(observations) <= Number(copies) ||
      String(Number(lines) - Number(printed)) !== delta ||
      ![page,line,...(duplicate ? [otherPage,otherLine] : [])].every(v => /^[1-9]\d*$/.test(v)) ||
      !["true","false"].includes(windowComplete) ||
      values.duplicate_signal! !== String(duplicate) || duplicate !== !!otherPage || duplicate !== !!otherLine)
    throw new ReportRecordError("Inconsistent report summary", case_ref, recordId, validRevision)
  const disagreement = repeated !== "" && repeated !== printed
  const incomplete = windowComplete !== "true"
  const mismatch = delta !== "0"
  const blocked = mismatch || duplicate || incomplete || disagreement || signals !== "0"
  if (blocked && status === "confirmed")
    throw new ReportRecordError("Inconsistent report decision", case_ref, recordId, validRevision)
  return { id, case_ref, currency, revision, report_digest, status, blocked, duplicate, disagreement, mismatch,
    incomplete, copies, signals, observations, printed, lines, delta, repeated, page, line, otherPage, otherLine,
    openedBy:values.opened_by!, decidedBy:values.decision_by!, reason:values.decision_reason!,
    conflictingTotal:disagreement ? reportMoney(repeated,currency) : "",
    source:values.redacted_source_key!, receipt:values.source_receipt_ref!, evidence:values.source_evidence_key! }
}

export function reportMetrics(currency:string, printed:string, lines:string) {
  const difference = BigInt(lines) - BigInt(printed)
  return [
    {id:"printed",label:"Printed total",value:reportMoney(printed,currency),tone:"neutral"},
    {id:"lines",label:"Sum of lines",value:reportMoney(lines,currency),tone:"neutral"},
    {id:"difference",label:"Difference",value:reportMoney(String(difference),currency),tone:difference !== 0n ? "rose" : "neutral"},
  ]
}

function reportSummary(item: ReturnType<typeof reportRecord>) {
  const metrics = reportMetrics(item.currency,item.printed,item.lines)
  const location = (page:string,line:string) => "Page " + page + " · Line " + line
  const evidence = reviewSummary({
    title:"Submitted references",
    notice:"These references came from the submitted summary. Original pages aren’t available here.",
    readings:[
      {id:"source",label:"Source reference",value:item.source,tone:"indigo",icon:"symbol:document",record:location(item.page,item.line)},
      ...(item.duplicate ? [{id:"repeat",label:"Repeated line",value:location(item.otherPage,item.otherLine),
        tone:"amber" as const,icon:"symbol:layers",record:"First occurrence · " + location(item.page,item.line)}] : []),
      {id:"receipt",label:"Submitted receipt",value:item.receipt,tone:"neutral",icon:"symbol:bookmark",record:item.evidence},
    ],
    fields:[],
  })
  const summary = item.status === "confirmed" ? "Confirmed" : item.status === "correction_requested" ? "Correction requested"
    : item.blocked ? "Needs correction" : "Ready for review"
  const tone = item.status === "confirmed" ? "emerald" : item.status === "correction_requested" ? "violet"
    : item.blocked ? "amber" : "indigo"
  return { metrics, evidence, summary, tone }
}

async function presentRow(page: Page, row: ViewRow, review: boolean, user: string, scope: Scope) {
  const report = review ? reportRecord(row) : undefined
  const summary = report && reportSummary(report)
  const presentation: ViewPresentation | undefined = "presentation" in page ? page.presentation : undefined
  const viewHeading = "viewHeading" in page ? page.viewHeading : undefined
  const objectHeading = ("objectHeading" in page && page.objectHeading) ? page.objectHeading : objectLabel(page.from)
  const isTechnical = (field: Field) => {
    const authored = presentation?.fields[field.id]
    if (authored !== undefined) return authored.technical
    return technical(field)
  }
  const normal = row.fields.filter(field => !field.missing && !isTechnical(field) && field.value.trim() !== "")
  const candidates = normal.filter(titled)
  const authoredTitle = presentation?.titleProperty
    ? row.fields.find(f => f.id === presentation.titleProperty && !f.missing && f.value.trim() !== "")
    : undefined
  const primary = authoredTitle
    ?? titleIds.map(id => candidates.find(f => f.id === id)).find(f => f !== undefined)
    ?? candidates.find(f => titleIds.some(id => f.id.endsWith("_" + id)))
    ?? normal.find(f => f.type === "enum" && shown(f) !== f.value)
  const authoredMetrics = !summary && presentation?.summaryColumns?.length
    ? presentation.summaryColumns.flatMap(col => {
        const f = row.fields.find(item => item.id === col && !item.missing && item.value.trim() !== "")
        if (!f) return []
        const tone = studioTone(presentation.fields[f.id]?.values[f.value]?.tone)
        return [{ id: f.id, label: f.label, value: shown(f), tone }]
      })
    : undefined
  const metrics = summary?.metrics ?? (authoredMetrics?.length ? authoredMetrics : normal.filter(f => numeric(f) && f !== primary).slice(0,3).map(metric))
  const subtitle = normal.find(f => f !== primary && /^(?:status|state|category|date|stage)$/.test(f.id))
  const heading = report?.case_ref ?? (primary ? shown(primary) : page.rows.length === 1 ? title(page.id, viewHeading)
    : objectHeading + " · Row " + (Number(row.id) + 1))
  const detail = summary?.summary ?? (subtitle ? shown(subtitle) : metrics[0] ? metrics[0].label + " · " + metrics[0].value : objectHeading)
  const authoredTone = !summary && presentation
    ? [subtitle, primary].map(f => f ? presentation.fields[f.id]?.values[f.value]?.tone : undefined).find(t => t !== undefined)
    : undefined
  const tone = summary?.tone ?? studioTone(authoredTone)
  const fields = row.fields.map(field => ({ ...field, display:shown(field), technical:isTechnical(field) ||
    (!!report && (["id","opened_by","decision_by","source_receipt_ref"].includes(field.id) || field.id.endsWith("_minor"))) }))
  const key = await digest([scope.org,scope.env,page.id,report ? [report.id,report.revision,report.report_digest] : [page.from,row.id,fields.map(f=>[f.id,f.type,f.missing,f.value,f.source])]])
  return {
    key, heading, detail, tone, fields, metrics, latest:true,
    subtitle:report ? "Revision " + report.revision : primary?.label ?? objectHeading,
    status:report?.status ?? "", flagged:report?.blocked ?? false,
    search:[heading,detail,...fields.filter(f => !f.missing && !f.technical).flatMap(f => f.display === f.value ? [f.value] : [f.value,f.display])].join(" ").toLowerCase(),
    evidence:summary ? [summary.evidence] : [],
    reports:report ? [{ ...report, own:[user,"user:" + user].includes(report.openedBy),
      decidedHere:[user,"user:" + user].includes(report.decidedBy) }] : [],
  }
}

type PresentedRow = Awaited<ReturnType<typeof presentRow>>

export async function viewPage(send: Parameters<typeof installedViews>[0], id: string, pin: string, workspacePin: string, locale?: string) {
  if (!workspacePin) throw Error("Missing view scope")
  const {user,org} = JSON.parse(workspacePin)
  const identity = JSON.stringify([user,org])
  return presentViews(await installedViews(send,id,pin,identity,workspacePin,locale),identity)
}

export async function presentViews(pages: Page[], identity: string) {
  const [user, expectedOrg] = parseIdentity(identity)
  return Promise.all(pages.map(async page => {
    const scope = pageScope(page.pin, user, expectedOrg)
    const review = page.id === caseView && page.from === caseObject && !page.denied && "report" in page && page.report === true
    const results = await Promise.all(page.rows.map(async row => {
      try { return await presentRow(page,row,review,user,scope) }
      catch (error) {
        if (review && error instanceof ReportRecordError) return error
        throw error
      }
    }))
    const visible = results.filter((r): r is PresentedRow => !(r instanceof ReportRecordError))
    if (new Set(visible.map(r => r.key)).size !== visible.length) throw Error("Ambiguous view selection")
    const excluded = new Set<string>()
    const highest = new Map<string,number>()
    if (review) {
      const ids = new Set<string>()
      const revisions = new Set<string>()
      for (const result of results) {
        const broken = result instanceof ReportRecordError
        const report = broken ? undefined : result.reports[0]!
        const ref = broken ? result.caseRef : report!.case_ref
        const id = broken ? result.recordId : report!.id.trim()
        const revision = broken ? result.revision : report!.revision
        if (broken) excluded.add(ref)
        if (id && ids.has(id)) throw Error("Ambiguous report grouping")
        if (id) ids.add(id)
        if (revision !== null) {
          const key = JSON.stringify([ref,revision])
          if (revisions.has(key)) throw Error("Ambiguous report grouping")
          revisions.add(key)
          highest.set(ref,Math.max(highest.get(ref) ?? 0,revision))
        }
      }
    }
    const incomplete = excluded.size > 0
    const rows = visible.filter(row => {
      const report = row.reports[0]
      if (!report) return true
      row.latest = highest.get(report.case_ref) === report.revision
      return !excluded.has(report.case_ref)
    })
    const choices = page.choices.map(c => {
      const domain = viewLabel(c.from.slice(0,c.from.lastIndexOf(".")).replaceAll("."," "))
      const type = ("objectLabel" in c && c.objectLabel) ? c.objectLabel : objectLabel(c.from)
      const authoredDesc = "description" in c ? c.description : undefined
      const subtitle = authoredDesc ?? (c.id === caseView ? "Review totals, repeated lines and corrections" :
        c.id === "report_reconciliation.revisions_by_status" ? "Count report revisions by review status" : domain+" · "+type)
      const choiceTitle = c.id === caseView ? title(c.id) : (c.label || title(c.id))
      return reviewEntry({id:c.id,title:choiceTitle,subtitle,tone:"indigo",icon:"symbol:layers"},[c.id,c.from,type,domain])
    }).sort((a,b) => a.title.localeCompare(b.title))
    const {id,pin,version,denied,from,snapshot,limit,atLimit,locked,until,hideAfter} = page
    const viewHeading = "viewHeading" in page ? page.viewHeading : undefined
    const objectHeading = ("objectHeading" in page && page.objectHeading) ? page.objectHeading : objectLabel(from)
    const canSubmit = review && "canSubmit" in page && page.canSubmit === true
    const canDecide = review && "canDecide" in page && page.canDecide === true
    return { id,pin,version,denied,from,snapshot,limit,atLimit,locked,until,hideAfter,incomplete,choices,heading:title(id,viewHeading),type:objectHeading,review,rows,
      canSubmit,canDecide,writable:(canSubmit || canDecide) && "bound" in page && page.bound === true }
  }))
}
