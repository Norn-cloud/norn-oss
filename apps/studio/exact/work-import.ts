import { installedAction, preflightAction } from "./installed.ts"
import type { ImportRow, WorkAdapter } from "./work-items.ts"
import { digest } from "./work-items.ts"
import { openWork, type Send } from "./work-session.ts"
import { bindCommand } from "./work-pages.ts"
import { identity, permit } from "./work-actions.ts"

const result = (entries: ImportRow[], message: string, proof = "", created = 0) => ({
  message, proof, created,
  ready: entries.filter(e => e.status === "Ready").length,
  rows: entries.map(({ line, label, status, reason }) => ({ line, label, status, reason })),
})

export async function importData(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string,
  contents: string, sample: boolean, approval: string) {
  let started = false
  try {
    const work = await openWork(send,adapters,page,pin)
    if (!work.adapter.planImport || (sample && !work.active.practice)) throw Error("Unavailable import")
    if (new TextEncoder().encode(contents).length > 262144) throw Error("Oversized upload")
    const entries = await work.adapter.planImport(work.context,contents,sample)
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
    const proof = await digest([pin,page,sample,contents,entries])
    await work.check()
    if (!approval) return result(entries, "Only ready rows will be recorded. Check the amounts and fix held rows in the source.", proof)
    if (approval !== proof) return result([], "The file or workspace changed. Review the file again.")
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
      started = true
      const answer = await installedAction(work.request, command.action, command.ids, command.input, key)
        .catch(() => ({ kind: "unknown" as const }))
      if (answer.kind === "committed") {
        entry.status = "Recorded"
        entry.reason = "Receipt " + answer.receipt.slice(7,19)
        created++
      } else {
        interrupted = true
        entry.status = answer.kind === "unknown" ? "Unconfirmed" : "Held"
        entry.reason = answer.kind === "unknown" ? "Refresh and check this row before retrying." :
          work.adapter.refusalMessage?.(answer.code) ?? "Check the current source and permissions."
      }
    }
    await work.check()
    return result(entries, created + " recorded · " + entries.filter(r => r.status === "Held").length + " held" +
      (interrupted ? " · Import paused" : ""), "", created)
  } catch {
    return result([], started ? "Import interrupted. Refresh and review the same file to resume safely." :
      "Couldn’t read this import. Check your workspace and use the CSV template with up to 250 rows and 256 KB.")
  }
}
