import { sourceSelection } from "./record-views.ts"
import { MAX_ROWS, planFeed } from "./pipeline.ts"
import { installedAction, preflightAction } from "./installed.ts"
import { fetchOptionalWorkLabels, refusalCatalogMessage, type LabelCatalog } from "./labels.ts"
import type { ImportRow, WorkAdapter } from "./work-items.ts"
import { digest, importState } from "./work-items.ts"
import { openWork, type Send } from "./work-session.ts"
import { bindCommand } from "./work-pages.ts"
import { identity, permit } from "./work-actions.ts"

type Outcome = "review" | "recorded" | "partial" | "unchanged" | "held" | "unconfirmed" | "failed"

function result(entries: ImportRow[], message: string, proof = "", created = 0, failed = false, outcome: Outcome = "review") {
  const rows = entries.map(({ line, label, status, reason, detail, receipt }) =>
    ({ line, label, status, state: importState(status), reason, detail: detail ?? "", receipt: receipt ?? "" }))
  const count = (state: string) => rows.filter(row => row.state === state).length
  return { message, proof, created, failed, outcome: failed ? "failed" as const : outcome,
    ready: count("ready"), held: count("held"), unconfirmed: count("unconfirmed"), unchanged: count("unchanged"), rows }
}
const failure = (message: string) => result([],message,"",0,true)

function recorded(entries: ImportRow[], created: number, paused: boolean) {
  const { held, unconfirmed, unchanged } = result(entries,"")
  const outcome: Outcome = unconfirmed ? created ? "partial" : "unconfirmed" : held ? created ? "partial" : "held"
    : created ? "recorded" : "unchanged"
  const parts = [[created,"recorded"],[unconfirmed,"not confirmed"],[held,"held"],[unchanged,"unchanged"]] as const
  const summary = parts.filter(([n]) => n > 0).map(([n,word]) => n + " " + word).join(" · ") || "Nothing to record"
  const next = unconfirmed ? " · Check the unconfirmed row before importing again"
    : paused ? " · Import paused. Review the rows again to continue"
      : outcome === "held" ? " · Correct the held rows in the source" : ""
  return result(entries, summary + next, "", created, false, outcome)
}

function heldReason(
  { code, message, explanation }: { code: string; message: string; explanation: string },
  adapter: WorkAdapter,
  catalog?: LabelCatalog,
) {
  const translated = refusalCatalogMessage(catalog, code)
  if (translated) return translated
  const domain = adapter.refusalMessage?.(code)
  if (domain) return domain
  if (code === "source.changed") return "The source record changed. Review the records again."
  if (code.startsWith("authz.") || code.endsWith("permission_denied")) return "You don’t have permission to record this row."
  if (code === "action.idempotency_conflict" || code === "commit.v2.replay_mismatch")
    return "This row was already recorded with different values. Check the existing record."
  return [message, explanation].filter(Boolean).join(" ") ||
    "The current rules don’t allow this row. Check its values against the existing records."
}

export async function importData(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string,
  contents: string, sample: boolean, approval: string) {
  return reviewRows(send,adapters,page,pin,approval,{contents,sample})
}

export async function transferRecords(send: Send, adapters: readonly WorkAdapter[], page:string, pin:string, approval:string, incoming=false) {
  return reviewRows(send,adapters,page,pin,approval,null,incoming)
}

async function linkedRows(send: Send, adapters: readonly WorkAdapter[], work:Awaited<ReturnType<typeof openWork>>, incoming:boolean) {
  const {active,page,context}=work
  const destination = active.designs.find(d => d.id === page.id)
  const feed = destination?.feed
  if (!destination || !feed || !permit(work,work.adapter.namespace + ".create","import")) throw Error("Unavailable handoff")
  if (incoming && (!feed.inbox || !feed.view || destination.sourceId !== page.id)) throw Error("Unavailable handoff")
  const source = active.designs.find(d=>d.id===feed.app && d.sourceId===feed.app && d.kind==="records")
  if (!source || (feed.view && !source.views?.some(view=>view.key===feed.view))) throw Error("Missing record source")
  const reading = await openWork(send,adapters,feed.app,active.pin,{snapshot:active})
  const list = await reading.adapter.load(reading.context)
  if (reading.incomplete) throw Error("Incomplete record source")
  const existing = incoming ? await context.read(work.adapter.namespace + ".Record") : undefined
  if (work.incomplete) throw Error("Incomplete destination")
  const rows = sourceSelection(source,feed,list,existing)
  const batch = incoming ? rows.toSorted((a,b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0).slice(0,MAX_ROWS) : rows
  const app = {...destination,id:destination.sourceId}
  const window = batch.length < rows.length ? "Reviewing the first " + batch.length + " of " + rows.length + " new records. " : ""
  return { entries:await planFeed(app,source,batch,context,existing),input:[incoming,feed,app.pipeline,source.id,app.id],
    message:rows.length ? window + "Review the values from " + source.title + ". People with access to " + app.title +
      " can read the new records. The originals will stay unchanged." :
      incoming ? "No new records need review." : "No visible records match this source view." }
}

async function reviewRows(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, approval: string,
  csv: {contents:string;sample:boolean} | null, incoming=false) {
  let started = false
  try {
    const work = await openWork(send,adapters,page,pin)
    if (!work.adapter.planImport || (csv?.sample && !work.active.practice)) throw Error("Unavailable import")
    if (csv && new TextEncoder().encode(csv.contents).length > 262144) throw Error("Oversized upload")
    const {entries,input,message} = csv ? {entries:await work.adapter.planImport(work.context,csv.contents,csv.sample),
      input:csv,message:"Only ready rows will be recorded. Check the values and correct held rows in the source."} :
      await linkedRows(send,adapters,work,incoming)
    if (work.incomplete) throw Error("Incomplete source")
    const sourceApp=csv ? "" : work.active.designs.find(design=>design.id===page)?.sourceId
    if (!csv && !sourceApp) throw Error("Missing import app")
    let labelsLoaded = false
    let labelCatalog: LabelCatalog | undefined
    const loadLabels = async () => {
      if (!labelsLoaded) {
        labelsLoaded = true
        labelCatalog = await fetchOptionalWorkLabels(work.request, work.active.org, work.active.env)
      }
      return labelCatalog
    }
    const newOrders = new Map<string,string>()
    for (const row of entries) if (row.command) {
      const {command} = row
      bindCommand(work.page, "import", command)
      if (!permit(work,command.action,"import")) throw Error("Unavailable action")
      if (row.afterOrder && !newOrders.has(row.afterOrder)) {
        row.status = "Held"
        row.reason = "Resolve the held order before recording this row."
        delete row.command
      } else if (row.afterOrder && command.ids.receivable) {
        row.reason += " Checked after the order on row " + newOrders.get(row.afterOrder) + " is recorded."
      } else {
        const check = await preflightAction(work.request,command.action,command.ids,command.input,await identity(work,command))
        if (check.kind !== "ready") {
          row.status = "Held"
          row.reason = check.kind === "refused" ? heldReason(check,work.adapter,await loadLabels()) : "Couldn’t check this row. Nothing was recorded. Review the rows again."
          delete row.command
        } else if (command.action === "receivables.open_receivable" && command.ids.receivable) {
          newOrders.set(command.ids.receivable,row.line)
        }
      }
    }
    const proof = await digest([pin,page,input,entries])
    await work.check()
    if (!approval) return result(entries,message,proof)
    if (approval !== proof) return failure(csv ? "The file or workspace changed. Review the file again." :
      "The source, destination or workspace changed. Review the records again.")
    let created = 0, interrupted = false
    for (const entry of entries) {
      const command = entry.command
      if (!command) continue
      if (interrupted) {
        entry.status = "Held"
        entry.reason = "Import paused. Check the earlier row before trying again."
        continue
      }
      const key = await identity(work,command)
      if (!csv && !entry.sourceVersion) throw Error("Missing source version")
      let submitted = false
      const request: Send = (path,init) => {
        if (!path.endsWith("/preflight")) submitted = true
        if (csv || path !== "/v2/actions/" + command.action) return work.request(path,init)
        return work.request(path,{...init,headers:{...init.headers,"x-norn-source-version":String(entry.sourceVersion),"x-norn-import-app":sourceApp!}})
      }
      started = true
      const answer = await installedAction(request, command.action, command.ids, command.input, key)
        .catch(() => ({ kind: "unknown" as const }))
      if (answer.kind === "committed") {
        entry.status = "Recorded"
        entry.reason = "Receipt " + answer.receipt.slice(7,19)
        entry.receipt = answer.receipt
        created++
      } else {
        interrupted = true
        const uncertain = answer.kind === "unknown" && submitted
        entry.status = uncertain ? "Unconfirmed" : "Held"
        entry.reason = uncertain ? "No receipt was confirmed. Check the destination for this row before retrying."
          : answer.kind === "unknown" ? "Couldn’t check this row, so nothing was recorded. Review the rows again."
            : heldReason(answer,work.adapter,await loadLabels())
      }
    }
    await work.check()
    return recorded(entries,created,interrupted)
  } catch {
    if (!csv) return failure(started ? "Import interrupted. Check the destination and review the source again." :
      "Couldn’t read this handoff. Check both app permissions, use complete records and select up to 250 rows and 256 KB.")
    return failure(started ? "Import interrupted. Refresh and review the same file to resume safely." :
      "Couldn’t read this import. Use a CSV file with the template’s header row, up to 250 rows and 256 KB, then try again.")
  }
}
