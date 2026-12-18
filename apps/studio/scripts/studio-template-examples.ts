import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { AppDesign, AppRule } from "../exact/blueprint.ts"
import { amountActions, checkTemplateRules, minor, moneyLimit } from "./studio-template-limits.ts"

type AmountAction = ReturnType<typeof amountActions>[number]
type NativeStep = {
  op: "action"
  actionId: string
  idempotencyKey: string
  actor: { userId: string; roles: string[] }
  input: { ids: Record<string,string>; input: Record<string,string|number> }
  expect: { assertReceipt: true } | { refusalCode: string }
}

const receivableMin = 1
const cashMin = 0
const namespace = (app: AppDesign) => app.kind === "cash-count" ? "treasury" : "receivables"

function fail(message: string): never { throw Error(message) }

function major(value: number) {
  return `${Math.floor(value / 100)}.${String(value % 100).padStart(2,"0")}`
}

function passes(rule: AppRule, value: number) {
  const bound = minor(rule.value)
  switch (rule.operator) {
    case "eq": return value === bound
    case "ne": return value !== bound
    case "gt": return value > bound
    case "ge": return value >= bound
    case "lt": return value < bound
    case "le": return value <= bound
    default: return false
  }
}

function candidates(rules: AppRule[], min: number, max: number) {
  const values = new Set([min,max])
  for (const rule of rules) {
    const bound = minor(rule.value)
    for (const value of [bound - 1,bound,bound + 1])
      if (value >= min && value <= max) values.add(value)
  }
  return [...values].sort((a,b) => a - b)
}

function acceptedValues(rules: AppRule[], min: number, max: number) {
  return candidates(rules,min,max).filter(value => rules.every(rule => passes(rule,value)))
}

function witnesses(app: AppDesign, selected: AppRule, action: AmountAction) {
  const min = app.kind === "cash-count" ? cashMin : receivableMin
  const max = moneyLimit(app)
  const sameAction = app.model.rules.filter(rule => rule.on === selected.on)
  const others = sameAction.filter(rule => rule.key !== selected.key)
  const values = candidates(sameAction,min,max).filter(value => others.every(rule => passes(rule,value)))
  const near = (a: number,b: number) => Math.abs(a - minor(selected.value)) - Math.abs(b - minor(selected.value))
  const allowed = values.filter(value => passes(selected,value)).sort((a,b) => near(a,b) || a - b)[0]
  const refused = values.filter(value => !passes(selected,value)).sort((a,b) => near(a,b) || a - b)[0]
  if (allowed === undefined || refused === undefined) {
    fail(`Could not find both an allowed and a refused amount for “${selected.label}” on ${action.label}. Check other amount rules on this action and the supported amount range.`)
  }
  return { allowed, refused }
}

function actionStep(app: AppDesign, action: string, user: string, roles: string[], ids: Record<string,string>, input: Record<string,string|number>, expect: NativeStep["expect"]): NativeStep {
  return { op:"action", actionId:`${namespace(app)}.${action}`, idempotencyKey:`studio-limit-${action}-${ids.proposal ?? ids.credit ?? ids.receivable ?? ids.account ?? "case"}-${input.amount_minor ?? input.reported_minor ?? input.expected_balance ?? "setup"}`,
    actor:{userId:user,roles},input:{ids,input},expect }
}

function openInput(app: AppDesign, amountMinor: number): Record<string,string|number> {
  return app.kind === "receivables" ? { order_ref:"ORDER-EXAMPLE",customer:"Example buyer",account_ref:"ACCOUNT-EXAMPLE",currency:"USD",amount_minor:amountMinor } : {}
}

function amountInput(action: AmountAction, value: number, kind: AppDesign["kind"]) {
  return { [action.input]: kind === "cash-count" ? major(value) : value }
}

function examples(app: AppDesign, action: AmountAction, value: number, expected: NativeStep["expect"]) {
  const steps: NativeStep[] = []
  const collector = { user:"example-collector", roles:["collector"] }
  const reviewer = { user:"example-reviewer", roles:["reviewer"] }
  const supervisor = { user:"example-supervisor", roles:["supervisor"] }
  const order = "ORDER-EXAMPLE"
  const source = "SOURCE-EXAMPLE"
  const credit = "CREDIT-EXAMPLE"
  const report = "REPORT-EXAMPLE"
  const maxAllowed = (name: string) => {
    const found = amountActions(app).find(item => item.id === name)
    if (!found) return moneyLimit(app)
    const allowed = acceptedValues(app.model.rules.filter(rule => rule.on === name), app.kind === "cash-count" ? cashMin : receivableMin, moneyLimit(app))
    if (!allowed.length) fail(`The other native amount rules leave no allowed value for prerequisite ${found.label}. Change a rule before testing “${action.label}”.`)
    return allowed[allowed.length - 1]!
  }
  const requireAtLeast = (name: string, minimum: number) => {
    const found = amountActions(app).find(item => item.id === name)
    if (!found) return
    const allowed = acceptedValues(app.model.rules.filter(rule => rule.on === name), receivableMin, moneyLimit(app)).filter(amount => amount >= minimum)
    if (!allowed.length) fail(`The amount limit for prerequisite ${found.label} prevents a value large enough for “${action.label}”. Review that rule.`)
  }
  const openOrder = (amount = maxAllowed("open_receivable")) => {
    steps.push(actionStep(app,"open_receivable",collector.user,collector.roles,{receivable:order},openInput(app,amount),{assertReceipt:true}))
  }
  const addReport = (amount: number) => {
    steps.push(actionStep(app,"record_report",collector.user,collector.roles,{receivable:order,report},
      {report_code:report,reported_minor:amount,report_reference:"Buyer report"},{assertReceipt:true}))
  }
  const addCredit = (amount: number, code = credit, version = 1) => {
    steps.push(actionStep(app,"record_credit",reviewer.user,reviewer.roles,{credit:code,source},
      {credit_code:code,source_system:"bank-example",source_ref:source,source_version:version,digest:`sha256:example-${version}`,
        order_ref:order,customer:"Example buyer",account_ref:"ACCOUNT-EXAMPLE",direction:"credit",amount_minor:amount,currency:"USD",
        booking_date:"2020-01-01",observed_at:"2020-01-01T00:00:00Z"},{assertReceipt:true}))
  }

  if (app.kind === "receivables") {
    if (action.id === "open_receivable") {
      steps.push(actionStep(app,action.id,collector.user,collector.roles,{receivable:order},openInput(app,value),expected))
      return steps
    }
    if (action.id === "record_report") {
      openOrder()
      steps.push(actionStep(app,action.id,collector.user,collector.roles,{receivable:order,report},
        {report_code:report,reported_minor:value,report_reference:"Buyer report"},expected))
      return steps
    }
    if (action.id === "record_credit") {
      steps.push(actionStep(app,action.id,reviewer.user,reviewer.roles,{credit,source},
        {credit_code:credit,source_system:"bank-example",source_ref:source,source_version:1,digest:"sha256:example-1",
          order_ref:order,customer:"Example buyer",account_ref:"ACCOUNT-EXAMPLE",direction:"credit",amount_minor:value,currency:"USD",
          booking_date:"2020-01-01",observed_at:"2020-01-01T00:00:00Z"},expected))
      return steps
    }
    if (action.id === "correct_credit") {
      openOrder()
      const originalAmount = acceptedValues(app.model.rules.filter(rule => rule.on === "record_credit"),receivableMin,moneyLimit(app))[0]
      if (originalAmount === undefined) fail("The amount limit for Record statement entry leaves no allowed value for the correction example.")
      addCredit(originalAmount)
      steps.push(actionStep(app,action.id,reviewer.user,reviewer.roles,{receivable:order,source,credit,corrected:"CREDIT-CORRECTED"},
        {credit_code:"CREDIT-CORRECTED",source_version:2,digest:"sha256:example-2",direction:"credit",amount_minor:value,
          booking_date:"2020-01-01",observed_at:"2020-01-01T00:00:00Z"},expected))
      return steps
    }
    if (action.id === "propose_allocation") {
      requireAtLeast("open_receivable",value)
      requireAtLeast("record_report",value)
      const orderAmount = maxAllowed("open_receivable")
      const reportedAmount = acceptedValues(app.model.rules.filter(rule => rule.on === "record_report"),receivableMin,moneyLimit(app))
        .filter(amount => amount >= value).at(-1)
      if (reportedAmount === undefined || orderAmount < value)
        fail(`Native prerequisite limits on the receivable or buyer report prevent testing “${action.label}” at this amount.`)
      openOrder(orderAmount)
      addReport(reportedAmount)
      const creditRules = app.model.rules.filter(rule => rule.on === "record_credit")
      if (value < receivableMin || value > moneyLimit(app) || !creditRules.every(rule => passes(rule,value)))
        fail(`The statement-entry amount rule blocks the credit required to test “${action.label}”. Choose a compatible limit.`)
      addCredit(value)
      steps.push(actionStep(app,"choose_credit",reviewer.user,reviewer.roles,{receivable:order,source,credit},{},{assertReceipt:true}))
      steps.push(actionStep(app,action.id,collector.user,collector.roles,{receivable:order,source,credit,proposal:"PROPOSAL-EXAMPLE"},
        {proposal_code:"PROPOSAL-EXAMPLE",amount_minor:value,expires_on:"2099-12-31"},expected))
      return steps
    }
    return fail(`No native example setup is defined for ${action.label}.`)
  }

  if (action.id === "open_shift") {
    steps.push(actionStep(app,"register_account",supervisor.user,supervisor.roles,{account:"TILL-EXAMPLE"},
      {resource_code:"TILL-EXAMPLE",account_kind:"cash_till",currency:"USD",assigned_cashier_id:"example-cashier"},{assertReceipt:true}))
    steps.push(actionStep(app,action.id,supervisor.user,supervisor.roles,{account:"TILL-EXAMPLE"},
      {expected_balance:major(value),previous_shift:0},expected))
    return steps
  }
  return fail(`No native example setup is defined for ${action.label}.`)
}

function native(app: AppDesign, rule: AppRule, source: string, action: AmountAction, value: number, accepted: boolean) {
  const staging = mkdtempSync(join(tmpdir(),"norn-template-limit-"))
  try {
    writeFileSync(join(staging,"model.norn.ts"),source,{mode:0o600,flag:"wx"})
    const steps = examples(app,action,value,accepted ? {assertReceipt:true} : {refusalCode:`${namespace(app)}.limit_${rule.key}`})
    writeFileSync(join(staging,"scenario.json"),JSON.stringify({name:`studio-${app.id}-${rule.key}-${accepted ? "allowed" : "refused"}`,
      org:"org_demo",env:"dev",pack:{source:"./model.norn.ts"},steps}),{mode:0o600,flag:"wx"})
    const binary = Bun.which("norn")
    if (!binary) fail("The native Norn CLI must be on PATH to test this amount rule.")
    const result = Bun.spawnSync([binary,"test","--foundation","--json",join(staging,"scenario.json")],{cwd:staging,timeout:30_000})
    let report: { ok?: boolean; scenarios?: { passed?: boolean; steps?: { passed?: boolean }[] }[] }
    try { report = JSON.parse(result.stdout.toString()) }
    catch { fail(`Native examples for “${rule.label}” could not run. ${(result.stderr.toString() || result.stdout.toString()).replaceAll(staging,"scratch").trim().slice(0,600)}`) }
    const scenario = report.scenarios?.[0]
    if (result.exitCode !== 0 || report.ok !== true || !scenario?.passed || scenario.steps?.length !== steps.length || scenario.steps.some(step => !step.passed))
      fail(`The native example did not confirm the ${accepted ? "allowed" : "refused"} boundary for “${rule.label}” on ${action.label}. A prerequisite or another native rule may have blocked it. ${(result.stderr.toString() || result.stdout.toString()).replaceAll(staging,"scratch").trim().slice(0,500)}`)
  } finally { rmSync(staging,{recursive:true,force:true}) }
}

export function checkTemplateExamples(app: AppDesign, rule: AppRule, source: string): string[] {
  if (app.kind !== "receivables" && app.kind !== "cash-count") fail("Amount examples apply to Receivables and Cash count templates.")
  checkTemplateRules(app)
  if (!rule || !app.model.rules.some(item => item.key === rule.key && item.on === rule.on && item.operator === rule.operator && item.value === rule.value))
    fail("Save this amount rule before testing it.")
  const action = amountActions(app).find(item => item.id === rule.on)
  if (!action || rule.field !== "amount" || rule.operator === "present") fail("Choose a supported action and amount comparison first.")
  const bound = minor(rule.value)
  const min = app.kind === "cash-count" ? cashMin : receivableMin
  const max = moneyLimit(app)
  if (bound < min || bound > max) fail("The amount rule is outside the native action's supported range.")
  if (typeof source !== "string" || !source.trim()) fail("The checked typed template source is missing.")
  const {allowed,refused} = witnesses(app,rule,action)
  native(app,rule,source,action,allowed,true)
  native(app,rule,source,action,refused,false)
  return [`Allowed · ${action.label} · ${major(allowed)}`, `Refused · ${action.label} · ${major(refused)} · ${rule.label}`]
}
