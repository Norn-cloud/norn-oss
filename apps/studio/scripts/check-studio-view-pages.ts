import assert from "node:assert/strict"
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { adapters } from "../exact/operations.ts"
import { prepareStep, submitStep } from "../exact/work-actions.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { login, studioFixture } from "./check-studio-authoring.ts"
import { admitWorkPage } from "./work-admission.ts"
import { cashCount } from "../exact/cash-count.ts"

export const cashViews = `
export const managers = Norn.access(treasury, { id: "managers", roles: ["supervisor"] })
export const tills = Norn.view(treasury, {
  id: "tills", from: CashAccount, access: "treasury.managers", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, amount: Agg.count() },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
export const balances = Norn.view(treasury, {
  id: "balances", from: CashAccount, groupBy: ["account_kind", "currency"],
  select: { kind: row => row.account_kind, currency: row => row.currency, low: Agg.min("expected_balance") },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
export const shared = Norn.view(treasury, {
  id: "shared", from: CashAccount, access: "treasury.cash_operations", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, amount: Agg.count() },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
`

async function installed(dir:string) {
  const app=resolve(import.meta.dir,"..")
  const definitions=join(dir,"definitions")
  await mkdir(definitions)
  const { uiCoverage: _, ...project } = JSON.parse(await readFile(join(app,"norn.json"),"utf8"))
  await writeFile(join(dir,"norn.json"),JSON.stringify(project))
  await cp(join(app,"packs"),join(dir,"packs"),{recursive:true})
  await cp(resolve(app,"../../packs/studio-ui"),join(definitions,"studio-ui"),{recursive:true})
  const pack=join(dir,"packs/app-cash-count")
  const domain=join(pack,"src/cash-desk.norn.ts")
  const screen=join(pack,"exact/cash-count.screen.ts")
  const source=(await readFile(domain,"utf8")).replace("{ E, Norn, T }","{ Agg, E, Norn, T }")
  const page=(await readFile(screen,"utf8")).replace("{ CashAccount }","{ CashAccount, tills, balances, shared }")
    .replace("UI.workQueue(12),",`UI.workQueue(12),
    UI.metrics(tills, { columns: ["amount"] }),
    UI.chart(tills, { label: "kind", value: "amount", kind: "bar" }),
    UI.metrics(balances, { columns: ["low"] }),
    UI.metrics(shared, { columns: ["amount"] }),`)
  await writeFile(domain,source+cashViews)
  await writeFile(screen,page)
  const admitted=admitWorkPage(definitions,cashCount)
  assert.equal(admitted.projection.widgets?.length,4)
  assert.match(admitted.widgetReceipt ?? "",/^sha256:[a-f0-9]{64}$/)
  assert.throws(()=>admitWorkPage(definitions,cashCount,page.replace('value: "amount"','value: "kind"')),/numeric/)
  return definitions
}

type Client=Awaited<ReturnType<typeof login>>
const path=(id:string)=>"/api/host/v1/views/treasury."+id+"?orgId=company&environmentId=dev"
const read=(client:Client,id:string,revision:string)=>client.send(path(id),
  {headers:{...client.pin,"x-norn-revision":revision}})

async function check(client:Client,role:"cashier"|"supervisor"|"none") {
  const profile=await (await client.send("/api/me",{})).json() as {revision:string;operationPages:WorkPage[]}
  const page=profile.operationPages.find(p=>p.id==="cash-count")
  const supervisor=role==="supervisor"
  assert.equal(!!page,role!=="none")
  assert.deepEqual(page?.widgets?.map(row=>row.view),supervisor
    ? ["treasury.tills","treasury.tills","treasury.balances","treasury.shared"]
    : role==="cashier" ? ["treasury.shared"] : undefined)
  for(const name of ["tills","balances","shared"]) {
    const allowed=supervisor || (name==="shared" && role==="cashier")
    const response=await read(client,name,profile.revision)
    assert.equal(response.status,allowed ? 200 : 403,name+" "+role)
    if (allowed) {
      const result=await response.json() as {rows:unknown[];viewId:string}
      assert.equal(result.viewId,"treasury."+name)
      assert.equal(result.rows.length,1)
      if (name!=="balances") assert.deepEqual(result.rows,[{kind:"cash_till",amount:1}])
    } else assert.equal(await response.text(),"")
  }
  const headers={...client.pin,"x-norn-revision":profile.revision}
  assert.equal((await client.send(path("shared").replace("company","other"),{headers})).status,403)
  assert.equal((await client.send(path("shared").replace("=dev","=other"),{headers})).status,403)
  return profile.revision
}

export async function registerTill(client:Client) {
  const pin=(await client.profile()).workPin
  const queue=await client.queue("","cash-count")
  const choice=queue.offers.find(offer=>offer.id==="register-till")?.choices.items[0]
  assert(choice)
  const action="register-till"
  const prepared=await prepareStep(client.send,adapters,"cash-count",pin,"",action,choice.id,queue.stamp)
  assert.equal(prepared.status,"ready",prepared.message)
  const result=await submitStep(client.send,adapters,"cash-count",pin,"",action,choice.id,prepared.proof)
  assert.equal(result.status,"confirmed",result.message)
}

async function exercise(definitions:string) {
  const {start,home}=await studioFixture(true,definitions)
  let host:Awaited<ReturnType<typeof start>>|undefined
  try {
    host=await start()
    const owner=await login(host,"alex")
    await owner.run("apps","+cash-count","create",{title:"Cash count",space:"Finance"})
    await owner.run("access","person:sam","change",{duty:"cashier"},"treasury")
    await owner.run("access","person:kim","change",{duty:"supervisor"},"treasury")
    await owner.release()
    const reviewer=await login(host,"kim")
    await registerTill(reviewer)
    const previous=await check(reviewer,"supervisor")
    await check(await login(host,"sam"),"cashier")
    await check(owner,"none")
    await owner.run("access","person:kim","change",{duty:"supervisor"},"treasury")
    await owner.run("access","person:pat","change",{duty:"supervisor"},"treasury")
    await owner.release()
    assert.equal((await read(reviewer,"tills",previous)).status,409)
    await check(reviewer,"none")
    await check(await login(host,"pat"),"supervisor")
    await host.close()
    host=undefined
    host=await start()
    await check(await login(host,"kim"),"none")
    await check(await login(host,"pat"),"supervisor")
    await check(await login(host,"sam"),"cashier")
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

if(import.meta.main) {
  const dir=await mkdtemp(join(tmpdir(),"studio-view-page-"))
  try {
    await exercise(await installed(dir))
    console.log("Published widgets retain role and marking restrictions after reassignment and restart.")
  } finally { await rm(dir,{recursive:true,force:true}) }
}
