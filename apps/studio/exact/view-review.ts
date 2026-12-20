import { workspace } from "./dashboard.ts"
import { installedAction, preflightAction, scopedPath } from "./installed.ts"
import { installedViews, installedReport } from "./installed-views.ts"
import { caseView, openCase, decideCase, correctCase, sameValue, reportDuties, reviewPermissions } from "./review-binding.ts"
import { parseReport, reportInputMessage, storedEvidence, storedPageTotals, type ParsedReport } from "./review-input.ts"
import { presentViews, reportMetrics, reportMoney, type reportRecord } from "./view-present.ts"
import { digest } from "./work-items.ts"

type Send = Parameters<typeof workspace>[0]
type Report = ReturnType<typeof reportRecord>
type Command = ParsedReport & { action:string; title:string; explanation:string; target:string; version:number; source:string; status:string;
  priorReason?:string; checks?:ReturnType<typeof reportMetrics> }

function outcome(status:string, message:string, proof="", receipt="", focus="", title="", checks:Command["checks"]=[], code="") {
  return { status,message,code,proof,receipt,focus,title,checks }
}

function rejected(code:string, message = "") {
  return outcome(code === "core.fuel" ? "unavailable" : "refused",refusal(code, message),"","","","",[],code)
}

function interrupted(error:unknown) {
  const reason = error instanceof Error ? error.message : ""
  const [code,message] = /session|workspace/i.test(reason)
    ? ["client.session_changed","Couldn’t confirm your session or workspace. Reopen this view and try again."]
    : /^(?:View selection|View definitions|Report selection) changed$/.test(reason)
      ? ["client.view_changed","This view changed while you were working. Refresh and review it again."]
    : /^(?:Inconsistent|Unexpected|Ambiguous|Mismatched|Invalid|Unsupported|Stored page totals) |^(?:Missing report evidence|Report evidence unavailable|Missing view scope)$/.test(reason)
      ? ["client.integrity_check","The stored report didn’t pass an integrity check, so nothing was sent. Ask the workspace maintainer to inspect this revision."]
    : /denied$|^Report review unavailable$/.test(reason)
      ? ["client.access","Report review isn’t available to you here. Check your workspace access."]
      : ["client.unavailable","Couldn’t reach the workspace to check this report. Try again."]
  return outcome("unavailable",message,"","","","",[],code)
}

function refusal(code:string, message:string) {
  const hint = code.replace(/^report_reconciliation\./, "")
  if (hint === "reconciliation_blocked") return "The totals or source checks are unresolved. Request a correction."
  if (hint === "missing_reason") return "Explain what needs to change before sending this back."
  if (hint === "not_independent") return "Someone other than the person who submitted this report must review it."
  if (code === "action.permission_denied" || code === "client.permission_denied" || hint === "permission_denied") return "Your current assignment does not allow this action."
  if (code === "core.fuel") return "The host couldn’t check all the evidence. Keep the full summary and ask the workspace maintainer for help."
  if (hint === "reused_evidence") return "Use new page evidence, a new report and receipt. Keep unchanged pages and their evidence intact."
  if (hint === "stale_case" || hint === "wrong_state" || hint === "revision_mismatch") return "This revision changed. Refresh and review it again."
  if (hint === "missing_evidence") return "The capture is incomplete. Check the report references and page coverage."
  return message || "The cell refused this change."
}

function intake(text:string, prior?:{item:Report; evidence:Awaited<ReturnType<typeof references>>}):Command {
  const previous = prior?.item
  const {ids,input} = parseReport(text,prior ? {
    id:prior.item.id, case_ref:prior.item.case_ref, revision:prior.item.revision,
    report_digest:prior.item.report_digest,rows:Number(prior.item.observations),...prior.evidence,
  } : undefined)
  const currency = String(input.currency)
  const checks = reportMetrics(currency,String(input.printed_total_minor),String(input.line_total_minor))
  const other = input.repeated_printed_total_minor
  if (typeof other === "number") checks.push({id:"conflict",label:"Conflicting page total",
    value:reportMoney(String(other),currency),tone:"rose"})
  checks.push({id:"repeated",label:"Repeated rows",value:String(input.repeated_rows),tone:input.repeated_rows ? "amber" : "neutral"})
  const explanation = input.repeated_rows || input.outstanding_signal_count
    ? "A reviewer can request a correction. Confirmation is blocked until the evidence agrees."
    : "The totals agree. A different person must review this summary."
  return { ids,input,checks,action:previous ? correctCase : openCase,target:String(input.id),source:String(input.report_digest),
    version:(previous?.revision ?? 0) + 1,status:"pending",title:String(input.case_ref),explanation,priorReason:previous?.reason ?? "" }
}

function decision(item:Report, op:string, text:string):Command {
  const reason = text.trim()
  if ((op !== "confirmed" && op !== "correction_requested") ||
      (op === "correction_requested" && !reason) || new TextEncoder().encode(reason).length > 500)
    throw Error("Invalid decision")
  const input = {expected_id:item.id,expected_revision:item.revision,expected_report_digest:item.report_digest,decision:op,reason}
  return { ids:{report_case:item.id}, input, action:decideCase,target:item.id,version:item.revision,
    title:item.case_ref,source:item.report_digest,status:op,explanation:op === "confirmed"
      ? "Confirm the totals in the submitted summary. No payment or ledger entry will be created."
      : "Return this revision for correction. The discrepancy and original evidence will stay on record." }
}

type Presented = Awaited<ReturnType<typeof presentViews>>[number]["rows"][number]

async function references(send:Send, pin:string, row:Presented) {
  const item = row.reports[0]
  if (!item || item.incomplete) throw Error("Missing report")
  const record = await installedReport(send,pin,item.id)
  for (const field of row.fields) {
    if (!Object.hasOwn(record,field.id) || field.source.kind !== "field" || field.id !== field.source.field ||
        (field.missing ? record[field.id] !== null : String(record[field.id]) !== field.value))
      throw Error("Report selection changed")
  }
  const {pages,pairs} = storedEvidence(record.page_digests,record.repeated_pairs,item.observations)
  const first = pairs[0]
  if (pages.length < Number(item.page) || pairs.length !== Number(item.copies) ||
      (first && (first.page !== Number(item.page) || first.line !== Number(item.line) ||
       first.duplicate_page !== Number(item.otherPage) || first.duplicate_line !== Number(item.otherLine))))
    throw Error("Inconsistent report evidence")
  const totals = storedPageTotals(record.page_printed_totals_minor,pages.length,item.printed,item.repeated)
  return {pages,pairs,totals,currency:item.currency}
}

export async function reportEvidence(send:Send, pin:string, identity:string, key:string) {
  const [page] = await presentViews(await installedViews(send,caseView,pin,identity),identity)
  const row = page?.rows.find(r => r.key === key)
  if (!row || page?.pin !== pin) throw Error("Report not available in this workspace")
  const {pages,pairs,totals,currency} = await references(send,pin,row)
  return {
    key,
    hasPageTotals:totals.length > 0,
    pages: pages.map((digest,index) => ({id:String(index + 1),digest,
      total:totals.length ? reportMoney(String(totals[index]),currency) : "",
      differs:totals.length > 0 && totals[index] !== totals[0]})),
    pairs: pairs.map(p => ({
      id:p.duplicate_page + "/" + p.duplicate_line, page:p.page, line:p.line,
      otherPage:p.duplicate_page, otherLine:p.duplicate_line,
    })),
  }
}

async function currentPage(send:Send, pin:string, identity:string) {
  const [page] = await presentViews(await installedViews(send,caseView,pin,identity),identity)
  if (!page?.writable || page.denied || page.pin !== pin) throw Error("Report review unavailable")
  return page
}

function matches(record:unknown, fields:Record<string,unknown>) {
  if (!record || typeof record !== "object" || Array.isArray(record)) return false
  return Object.entries(fields).every(([name,value]) => Object.hasOwn(record,name) &&
    sameValue((record as Record<string,unknown>)[name],value))
}

function opening(command:Command, actor:string) {
  const values = Object.fromEntries(Object.entries(command.input).filter(([name]) =>
    name !== "previous_revision" && name !== "expected_report_digest" && name !== "revision_link_id"))
  return {...values,revision:command.version,opened_by:actor,
    difference_minor:Number(values.line_total_minor) - Number(values.printed_total_minor),
    duplicate_signal:Number(values.repeated_rows) > 0}
}

function verifyChange(command:Command, actor:string, output:Record<string,unknown>, record:Record<string,unknown>) {
  if (record.id !== command.target || record.case_ref !== command.title ||
      record.revision !== command.version || record.report_digest !== command.source)
    throw Error("Unexpected report revision")
  if (command.action === decideCase) {
    const expected = {decision_by:actor,decision_reason:command.input.reason,status:command.status}
    if (!matches(record,expected) || !matches(output.report_case,expected)) throw Error("Unconfirmed decision")
    return command.status === "confirmed" ? "Totals confirmed." : "Correction requested. The discrepancy remains open."
  }
  if (command.action === correctCase && !matches(output.revision_link,{
    id:command.ids.revision_link, prior_case_ref:command.title, prior_revision:command.version - 1,
    next_case_ref:command.title, next_revision:command.version, correction_reason:command.priorReason,
  })) throw Error("Unconfirmed revision link")
  const created = command.action === correctCase ? output.revised_case : output.report_case
  const fields = opening(command,actor)
  if (!matches(created,{...fields,status:"pending",decision_by:"",decision_reason:""}) || !matches(record,fields))
    throw Error("Unconfirmed report evidence")
  if (record.status === "pending" && record.decision_by === "" && record.decision_reason === "")
    return "Report saved for independent review."
  if (typeof record.decision_by !== "string" || !record.decision_by || record.decision_by === actor)
    throw Error("Unexpected report reviewer")
  if (record.status === "confirmed") return "Report receipt recovered. A reviewer has since confirmed the totals."
  if (record.status === "correction_requested" && typeof record.decision_reason === "string" && record.decision_reason.trim())
    return "Report receipt recovered. A reviewer has since requested a correction."
  throw Error("Unexpected report decision")
}

export async function reviewChange(send:Send, pin:string, identity:string, key:string, op:string, text:string, proof?:string) {
  const submit = proof !== undefined
  let sent = false
  try {
    if (!pin || !identity || (submit && !/^[0-9a-f]{64}$/.test(proof!)) || (op === "open") !== (key === ""))
      throw Error("Missing review selection")
    const page = await currentPage(send,pin,identity)
    const selection = page.rows.find(r => r.key === key)
    const item = selection?.reports[0]
    if (key && !item) return outcome("stale","This report is no longer visible. Refresh the list.")
    const recovering = op === "recover_correction" || op === "recover_decision"
    let command:Command
    if (op === "open" || op === "correct" || op === "recover_correction") {
      if (op !== "open" && item?.status !== "correction_requested")
        return outcome("stale","Select the returned report before attaching corrected evidence.")
      if (!page.canSubmit) return rejected("client.permission_denied")
      const prior = item && selection ? {item,evidence:await references(send,pin,selection)} : undefined
      try { command = intake(text,prior) }
      catch (error) { return outcome("invalid",reportInputMessage(error,op !== "open")) }
    } else if (op === "recover_decision") {
      if (!item?.decidedHere || item.status === "pending" || text !== "")
        return outcome("refused","Select a revision you have already reviewed.")
      command = decision(item,item.status,item.reason)
    } else {
      if (!item || !selection) throw Error("Missing review case")
      if (op === "confirmed" && !item.blocked && page.canDecide) await references(send,pin,selection)
      try { command = decision(item,op,text) }
      catch { return outcome("invalid","Use a short reason when requesting a correction. The limit is 500 bytes.") }
    }
    const {action,ids,input} = command
    const {active,query,confirm,duties} = await workspace(send,JSON.parse(pin)[0],reportDuties)
    const permissions = reviewPermissions(duties)
    if (!active.revision || page.canSubmit !== permissions.canSubmit || page.canDecide !== permissions.canDecide)
      throw Error("Session changed")
    const actor = "user:" + active.user
    const existing = page.rows.find(row => row.reports[0]?.id === command.target)?.reports[0]
    const retry = existing?.revision === command.version && existing.report_digest === command.source &&
      (action === decideCase ? existing.status === command.status && existing.decidedBy === actor && existing.reason === input.reason
        : existing.openedBy === actor)
    if (recovering && (!retry || (action === correctCase && (selection?.latest || existing?.case_ref !== item?.case_ref))))
      return outcome("stale","The original submission could not be matched. Check the revision and the file.")
    if (action === correctCase && !selection?.latest && !retry)
      return outcome("stale","This report already has a newer revision. Review the latest evidence.")
    const token = await digest([active.org,active.env,active.user,action,ids,input])
    const expected = await digest([pin,key,token])
    if (submit && expected !== proof) return outcome("stale","The review changed. Check the latest details before saving.")
    if (action === decideCase ? !permissions.canDecide : !permissions.canSubmit)
      return rejected("client.permission_denied")
    if (recovering && action === correctCase && !matches(await installedReport(send,pin,command.target),opening(command,actor)))
      return outcome("stale","The file differs from the original correction.")
    const scoped:Send = async (path,init) => {
      await confirm()
      const headers = new Headers(init.headers)
      headers.set("x-norn-expected-org",active.org)
      headers.set("x-norn-expected-env",active.env)
      if (!path.endsWith("/preflight")) sent = true
      return send("/api/host" + scopedPath(path,query),{...init,headers})
    }
    if (!submit) {
      const result = await preflightAction(scoped,action,ids,input,token)
      await confirm()
      if (result.kind === "refused") return rejected(result.code, result.message || result.explanation)
      if (result.kind !== "ready") return outcome("unavailable","The check couldn’t finish. Try again.")
      if (retry || result.replay) return outcome("replay","This revision is already on file. Retrieve the original receipt.",
        expected,"","",command.title,command.checks)
      if (recovering) return outcome("unavailable","The cell could not confirm a replay. No changes were sent.")
      return outcome("ready",command.explanation,expected,"","",command.title,command.checks)
    }
    const result = await installedAction(scoped,action,ids,input,token)
    await confirm()
    if (result.kind === "refused") return rejected(result.code, result.message || result.explanation)
    if (result.kind !== "committed") throw Error("Result uncertain")
    const record = await installedReport(send,pin,command.target)
    const message = verifyChange(command,actor,result.output,record)
    const after = await currentPage(send,pin,identity)
    const row = after.rows.find(r => r.reports[0]?.id === command.target)
    if (row && (row.reports[0]?.revision !== command.version || row.reports[0]?.report_digest !== command.source))
      throw Error("Mismatched report in list")
    await confirm()
    return outcome("committed",row ? message : command.title + " · " + message + " This revision is outside the visible list.",
      "",result.receipt,row?.key ?? "",command.title)
  } catch (error) {
    return sent
      ? outcome("unknown","The save may have completed. Check the same request again to recover its receipt.","","","","",[],"client.outcome_unknown")
      : interrupted(error)
  }
}
