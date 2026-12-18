import { planFeed } from "./pipeline.ts"
import { installedAction, preflightAction } from "./installed.ts"
import type { ImportRow, WorkAdapter } from "./work-items.ts"
import { digest } from "./work-items.ts"
import { openWork, type Send } from "./work-session.ts"
import { bindCommand } from "./work-pages.ts"
import { identity, permit } from "./work-actions.ts"

const result = (entries: ImportRow[], message: string, proof = "", created = 0) => ({
  message, proof, created,
  ready: entries.filter(e => e.status === "Ready").length,
  rows: entries.map(({ line, label, status, reason, detail }) => ({ line, label, status, reason, detail:detail ?? "" })),
})

export async function importData(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string,
  contents: string, sample: boolean, approval: string) {
  return reviewRows(send,adapters,page,pin,approval,{contents,sample})
}

export async function transferRecords(send: Send, adapters: readonly WorkAdapter[], page:string, pin:string, approval:string) {
  return reviewRows(send,adapters,page,pin,approval,null)
}

async function linkedRows(send: Send, adapters: readonly WorkAdapter[], work:Awaited<ReturnType<typeof openWork>>) {
  const {active,page,context}=work
  const destination = active.designs.find(d => d.id === page.id)
  const feed = destination?.feed
  if (!destination || !feed || !permit(work,work.adapter.namespace + ".create","import")) throw Error("Unavailable handoff")
  const source = active.designs.find(d=>d.id===feed.app && d.sourceId===feed.app && d.kind==="records")
  if (!source || (feed.view && !source.views?.some(view=>view.key===feed.view))) throw Error("Missing record source")
  const reading = await openWork(send,adapters,feed.app,active.pin,{snapshot:active})
  const list = await reading.adapter.load(reading.context)
  if (reading.incomplete || !list.records || list.records.some(row=>row.revealable?.length ||
      !Object.hasOwn(row.values,"stage") || source.model.fields.some(field=>!Object.hasOwn(row.values,field.key))))
    throw Error("Incomplete record source")
  const filter = "view:" + feed.view
  const selected = new Set(list.rows.filter(row => !feed.view || Object.hasOwn(row.contributions,filter)).map(row=>row.id))
  const rows=list.records.filter(row=>selected.has(row.id))
  if (selected.size!==rows.length) throw Error("Incomplete record selection")
  const app = {...destination,id:destination.sourceId}
  return { entries:await planFeed(app,source,rows,context),input:[feed,app.pipeline,source.id,app.id],
    message:rows.length ? "Review the values from " + source.title + ". People with access to " + app.title +
      " can read the new records. The originals will stay unchanged." : "No visible records match this source view." }
}

async function reviewRows(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, approval: string,
  csv: {contents:string;sample:boolean} | null) {
  let started = false
  try {
    const work = await openWork(send,adapters,page,pin)
    if (!work.adapter.planImport || (csv?.sample && !work.active.practice)) throw Error("Unavailable import")
    if (csv && new TextEncoder().encode(csv.contents).length > 262144) throw Error("Oversized upload")
    const {entries,input,message} = csv ? {entries:await work.adapter.planImport(work.context,csv.contents,csv.sample),
      input:csv,message:"Only ready rows will be recorded. Check the values and correct held rows in the source."} :
      await linkedRows(send,adapters,work)
    if (work.incomplete) throw Error("Incomplete source")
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
          row.reason = check.kind === "refused" ? work.adapter.refusalMessage?.(check.code) ?? check.code : "Could not check this row."
          delete row.command
        } else if (command.action === "receivables.open_receivable" && command.ids.receivable) {
          newOrders.set(command.ids.receivable,row.line)
        }
      }
    }
    const proof = await digest([pin,page,input,entries])
    await work.check()
    if (!approval) return result(entries,message,proof)
    if (approval !== proof) return result([],csv ? "The file or workspace changed. Review the file again." :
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
      const request: Send = (path,init) => {
        if (csv || path !== "/v2/actions/" + command.action) return work.request(path,init)
        return work.request(path,{...init,headers:{...init.headers,"x-norn-source-version":String(entry.sourceVersion)}})
      }
      started = true
      const answer = await installedAction(request, command.action, command.ids, command.input, key)
        .catch(() => ({ kind: "unknown" as const }))
      if (answer.kind === "committed") {
        entry.status = "Recorded"
        entry.reason = "Receipt " + answer.receipt.slice(7,19)
        created++
      } else {
        interrupted = true
        entry.status = answer.kind === "unknown" ? "Unconfirmed" : "Held"
        entry.reason = answer.kind === "unknown" ? "Refresh and check this row before retrying." :
          answer.code === "source.changed" ? "The source record changed. Review the records again." :
          work.adapter.refusalMessage?.(answer.code) ?? "Check the current source and permissions."
      }
    }
    await work.check()
    return result(entries, created + " recorded · " + entries.filter(r => r.status === "Held").length + " held" +
      (interrupted ? " · Import paused" : ""), "", created)
  } catch {
    if (!csv) return result([],started ? "Import interrupted. Check the destination and review the source again." :
      "Couldn’t read this handoff. Check both app permissions, use complete records and select up to 250 rows and 256 KB.")
    return result([], started ? "Import interrupted. Refresh and review the same file to resume safely." :
      "Couldn’t read this import. Check your workspace and use the CSV template with up to 250 rows and 256 KB.")
  }
}
