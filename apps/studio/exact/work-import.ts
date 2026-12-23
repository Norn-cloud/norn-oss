import { sourceSelection } from "./record-views.ts"
import { MAX_ROWS, planFeed } from "./pipeline.ts"
import { installedAction, preflightAction } from "./installed.ts"
import type { ImportRow, WorkAdapter } from "./work-items.ts"
import { digest, importState } from "./work-items.ts"
import { openWork, type Send } from "./work-session.ts"
import { bindCommand } from "./work-pages.ts"
import { permit } from "./work-actions.ts"
import { areaText, isArabic, type Say } from "./area-text.ts"
import { phraseBook } from "./phrase.ts"
import type { messages } from "./work-import-ar.ts"

type Message = keyof typeof messages
type Speak = Say<Message>

type Outcome = "review" | "recorded" | "partial" | "unchanged" | "held" | "unconfirmed" | "failed"

function result(entries: ImportRow[], message: string, proof = "", created = 0, failed = false, outcome: Outcome = "review") {
  const rows = entries.map(({ line, label, status, reason, detail, receipt }) =>
    ({ line, label, status, state: importState(status), reason, detail: detail ?? "", receipt: receipt ?? "" }))
  const count = (state: string) => rows.filter(row => row.state === state).length
  return { message, proof, created, failed, outcome: failed ? "failed" as const : outcome,
    ready: count("ready"), held: count("held"), unconfirmed: count("unconfirmed"), unchanged: count("unchanged"), rows }
}
const failure = (message: string) => result([],message,"",0,true)

function recorded(say: Speak, entries: ImportRow[], created: number, paused: boolean) {
  const { held, unconfirmed, unchanged } = result(entries,"")
  const outcome: Outcome = unconfirmed ? created ? "partial" : "unconfirmed" : held ? created ? "partial" : "held"
    : created ? "recorded" : "unchanged"
  const parts = [[created,"{count} recorded"],[unconfirmed,"{count} not confirmed"],[held,"{count} held"],[unchanged,"{count} unchanged"]] as const
  const summary = parts.filter(([n]) => n > 0).map(([n,text]) => say(text,{count:String(n)}))
  const next = unconfirmed ? [say("Check the unconfirmed row before importing again")]
    : paused ? [say("Import paused. Review the rows again to continue")]
      : outcome === "held" ? [say("Correct the held rows in the source")] : []
  return result(entries, [...(summary.length ? summary : [say("Nothing to record")]),...next].join(" · "), "", created, false, outcome)
}

async function heldReason(say: Speak, { code, message, explanation }: { code: string; message: string; explanation: string }, adapter: WorkAdapter, language: string) {
  const domain = await adapter.refusalMessage?.(code, language)
  if (domain) return domain
  if (code === "source.changed") return say("The source record changed. Review the records again.")
  if (code.startsWith("authz.") || code.endsWith("permission_denied")) return say("You don’t have permission to record this row.")
  if (code === "action.idempotency_conflict" || code === "commit.v2.replay_mismatch")
    return say("This row was already recorded with different values. Check the existing record.")
  return [message, explanation].filter(Boolean).join(" ") ||
    say("The current rules don’t allow this row. Check its values against the existing records.")
}

export async function importData(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string,
  contents: string, sample: boolean, approval: string, language = "en") {
  return reviewRows(send,adapters,page,pin,approval,{contents,sample},false,language)
}

export async function transferRecords(send: Send, adapters: readonly WorkAdapter[], page:string, pin:string, approval:string, incoming=false, language = "en") {
  return reviewRows(send,adapters,page,pin,approval,null,incoming,language)
}

async function linkedRows(say: Speak, send: Send, adapters: readonly WorkAdapter[], work:Awaited<ReturnType<typeof openWork>>, incoming:boolean) {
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
  const window = batch.length < rows.length ? say("Reviewing the first {count} of {total} new records.",{count:String(batch.length),total:String(rows.length)}) + " " : ""
  return { entries:await planFeed(app,source,batch,context,existing),input:[incoming,feed,app.pipeline,source.id,app.id],
    message:rows.length ? window + say("Review the values from {source}. People with access to {app} can read the new records. The originals will stay unchanged.",
      {source:source.title,app:app.title}) :
      incoming ? say("No new records need review.") : say("No visible records match this source view.") }
}

const rowKey = ({ active: { org, env, actor } }: Awaited<ReturnType<typeof openWork>>, command: unknown) => digest([org, env, actor, command])

async function reviewRows(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, approval: string,
  csv: {contents:string;sample:boolean} | null, incoming: boolean, language: string) {
  const say = await areaText<Message>(language, () => import("./work-import-ar.ts"))
  let started = false
  try {
    const work = await openWork(send,adapters,page,pin,{locale:language})
    if (!work.adapter.planImport || (csv?.sample && !work.active.practice)) throw Error("Unavailable import")
    if (csv && new TextEncoder().encode(csv.contents).length > 262144) throw Error("Oversized upload")
    const {entries,input,message} = csv ? {entries:await work.adapter.planImport(work.context,csv.contents,csv.sample),
      input:csv,message:say("Only ready rows will be recorded. Check the values and correct held rows in the source.")} :
      await linkedRows(say,send,adapters,work,incoming)
    if (work.incomplete) throw Error("Incomplete source")
    if (isArabic(language)) {
      const rows = phraseBook((await import("./pipeline-ar.ts")).messages)
      for (const row of entries) { row.label = rows(row.label); row.reason = rows(row.reason) }
    }
    const sourceApp=csv ? "" : work.active.designs.find(design=>design.id===page)?.sourceId
    if (!csv && !sourceApp) throw Error("Missing import app")
    const newOrders = new Map<string,string>(), known = new Set<string>()
    for (const row of entries) if (row.command) {
      const {command} = row
      bindCommand(work.page, "import", command)
      if (!permit(work,command.action,"import")) throw Error("Unavailable action")
      if (row.afterOrder && !newOrders.has(row.afterOrder)) {
        row.status = "Held"
        row.reason = say("Resolve the held order before recording this row.")
        delete row.command
      } else if (row.afterOrder && command.ids.receivable && !known.has(row.afterOrder)) {
        row.reason += " " + say("Checked after the order on row {line} is recorded.",{line:newOrders.get(row.afterOrder)!})
      } else {
        const check = await preflightAction(work.request,command.action,command.ids,command.input,await rowKey(work,command))
        if (check.kind !== "ready") {
          row.status = "Held"
          row.reason = check.kind === "refused" ? await heldReason(say,check,work.adapter,language) : say("Couldn’t check this row. Review the rows again.")
          delete row.command
        } else {
          if (command.action === "receivables.open_receivable" && command.ids.receivable) {
            newOrders.set(command.ids.receivable,row.line)
            if (check.replay) known.add(command.ids.receivable)
          }
          if (check.replay) {
            row.status = "Unchanged"
            row.reason = say("Already recorded.")
            delete row.command
          }
        }
      }
    }
    const proof = await digest([pin,page,input,entries])
    await work.check()
    if (!approval) return result(entries,message,proof)
    if (approval !== proof) return failure(csv ? say("The file or workspace changed. Review the file again.") :
      say("The source, destination or workspace changed. Review the records again."))
    let created = 0, interrupted = false
    for (const entry of entries) {
      const command = entry.command
      if (!command) continue
      if (interrupted) {
        entry.status = "Held"
        entry.reason = say("Import paused. Check the earlier row before trying again.")
        continue
      }
      const key = await rowKey(work,command)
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
        entry.reason = say("Receipt {receipt}",{receipt:answer.receipt.slice(7,19)})
        entry.receipt = answer.receipt
        created++
      } else {
        interrupted = true
        const uncertain = answer.kind === "unknown" && submitted
        entry.status = uncertain ? "Unconfirmed" : "Held"
        entry.reason = uncertain ? say("No receipt was confirmed. Check the destination for this row before retrying.")
          : answer.kind === "unknown" ? say("Couldn’t check this row. Review the rows again.")
            : await heldReason(say,answer,work.adapter,language)
      }
    }
    await work.check()
    return recorded(say,entries,created,interrupted)
  } catch {
    if (!csv) return failure(started ? say("Import interrupted. Check the destination and review the source again.") :
      say("Couldn’t read this handoff. Check both app permissions, use complete records and select up to 250 rows and 256 KB."))
    return failure(started ? say("Import interrupted. Refresh and review the same file to resume safely.") :
      say("Couldn’t read this import. Use a CSV file with the template’s header row, up to 250 rows and 256 KB, then try again."))
  }
}
