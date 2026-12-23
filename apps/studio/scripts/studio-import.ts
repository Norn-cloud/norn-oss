import { templateRefusal, type AppDesign } from "../exact/blueprint.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import type { Send } from "../exact/work-session.ts"
import { bindCommand } from "../exact/work-pages.ts"
import { installedAction } from "../exact/installed.ts"
import { planPipeline } from "../exact/pipeline.ts"
import { recordsAdapter } from "../exact/records.ts"
import type { Entry } from "../exact/studio-view.ts"
import type { Person } from "./studio-project.ts"

export type TestImport = (stamp:string, app:string, user:string, csv:string) => ReturnType<typeof testImport>

export async function testImport(app:AppDesign, page:WorkPage, user:Person, roles:string[], csv:string, send:Send) {
  const rows = await planPipeline(app,{actor:"user:" + user.id,roles,practice:true,read:async () => []},csv,false)
  if (rows.length > 10) throw Error("Run at most 10 rows at a time in the test workspace.")
  const records = app.kind === "records" ? recordsAdapter(app) : undefined
  let accepted = 0, held = 0
  const checks:Entry[] = []
  const acceptedOrders = new Set<string>()
  for (const row of rows) {
    const result = (tag:string,detail:string) => checks.push({id:String(row.line),label:row.label,tag,detail})
    const command = row.command
    if (!command) {
      if (row.status === "Held") held++
      result(row.status,row.reason)
      continue
    }
    if (row.afterOrder && !acceptedOrders.has(row.afterOrder)) {
      held++
      result("Held","Resolve the held order first.")
      continue
    }
    const binding = bindCommand(page,"import",command)
    if (!binding.roles.some(role => roles.includes(role))) {
      held++
      result("Held","This person cannot perform the import action.")
      continue
    }
    const answer = await installedAction(send,command.action,command.ids,command.input,"studio-import-" + row.line)
    if (answer.kind === "unknown" || answer.kind === "sent") throw Error("The test import did not return a decision. Run it again.")
    if (answer.kind === "refused") {
      held++
      const rule = await records?.refusalMessage?.(answer.code) ?? templateRefusal(app,answer.code)
      result("Held",rule ?? "Check this row against the current rules and the selected person’s roles.")
      continue
    }
    if (command.action === "receivables.open_receivable" && command.ids.receivable) acceptedOrders.add(command.ids.receivable)
    accepted++
    result("Accepted",row.reason + " · Test receipt " + answer.receipt.slice(7,19))
  }
  const lines = ["Test as " + user.name + " · Empty workspace · No live records are read or changed.",
    ...checks.map(row => "Row " + row.id + " · " + row.label + " · " + row.tag + " · " + row.detail)]
  const skipped = rows.length-held-accepted
  return {message:accepted + " accepted · " + held + " held" + (skipped ? " · " + skipped + " unchanged" : "") + " · Test data discarded",lines,checks}
}
