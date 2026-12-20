import assert from "node:assert/strict"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { csvHeader, sampleControl, sampleCredit, sampleOrder, sampleReport } from "../exact/receivables-import.ts"
import { loadInbox, loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import { importData } from "../exact/work-import.ts"
import type { Send } from "../exact/work-session.ts"

export async function checkWorkRecovery(collector: Send, reviewer: Send) {
  const page = "receivables", order = "ORD-2045"
  const pin = (await studioIdentity(collector)).workPin
  const reviewPin = (await studioIdentity(reviewer)).workPin
  const csv = (...rows: string[]) => [csvHeader,...rows].join("\n").replaceAll("ORD-1045",order).replaceAll("ORD-1046","ORD-2046")
  const read = (send: Send, key: string) => loadQueue(send,adapters,page,key,order,"",0,"all")
  async function record(send: Send, key: string, file: string) {
    const plan = await importData(send,adapters,page,key,file,false,"")
    assert(plan.ready && plan.proof)
    return importData(send,adapters,page,key,file,false,plan.proof)
  }
  async function execute(send: Send, key: string, label: string, input = "") {
    const detail = await read(send,key)
    const next = detail.offers.find(o => o.label.startsWith(label))
    assert(next, "Missing step " + label)
    const args = [page,key,order,next.id,input] as const
    const before = await prepareStep(send,adapters,...args,detail.stamp)
    assert.equal(before.status,"ready")
    return submitStep(send,adapters,...args,before.proof)
  }
  const split = csv('order,X,"Unfinished',sampleOrder,'name",Operating,USD,300,,,,,')
  const broken = await importData(collector,adapters,page,pin,split,false,"")
  assert.equal(broken.ready,0)
  assert.equal(broken.proof,"")
  const orders = csv(sampleOrder,sampleReport,sampleControl)
  let attempts = 0
  const interrupted: Send = (path,init) => {
    if (path.includes("/actions/") && !path.includes("/preflight") && ++attempts === 2) throw Error("Delivery interrupted")
    return collector(path,init)
  }
  const partial = await record(interrupted,pin,orders)
  assert.deepEqual(partial.rows.map(r => r.status),["Recorded","Unconfirmed","Held"])
  assert.match(partial.rows[0]!.reason,/^Receipt /)
  assert.equal(partial.created,1)
  assert.deepEqual((await record(collector,pin,orders)).rows.map(r => r.status),["Unchanged","Recorded","Recorded"])
  let committed = false
  const loseRefresh: Send = async (path,init) => {
    if (committed && path.includes("/objects/")) throw Error("Read interrupted")
    const response = await collector(path,init)
    if (path.includes("/actions/receivables.request_evidence?") && response.ok) committed = true
    return response
  }
  const result = await execute(loseRefresh,pin,"Request evidence")
  assert.equal(result.status,"updating")
  assert.match(result.receipt,/^sha256:[0-9a-f]{64}$/)
  const inbox = async (send:Send, key:string) => (await loadInbox(send,adapters,key)).find(group => group.id === page)
  const requested = await read(reviewer,reviewPin)
  assert.equal(requested.detail[0]?.intake,"Import statement")
  assert.equal(requested.detail[0]?.initials,"BF")
  assert.deepEqual(requested.detail[0]?.progress.map(p => p.state),["done","done","current","upcoming","upcoming"])
  assert.deepEqual(requested.detail[0]?.highlights.map(h => h.value),["$48,200.00","$0.00"])
  assert(requested.rows.every(row => !("history" in row || "highlights" in row || "progress" in row)))
  assert((await inbox(reviewer,reviewPin))?.rows.some(row => row.id === order && row.next === "Import statement"))
  const large = sampleCredit.replace("DEP-8841","ENTRY-2045").replace("20000.00","20001.00")
  const corrected = large.replace("Statement,1","Statement,2").replace("20001.00","20000.00")
  assert.equal((await record(reviewer,reviewPin,csv(large))).created,1)
  assert.equal((await execute(reviewer,reviewPin,"Confirm evidence")).status,"confirmed")
  assert(!(await read(reviewer,reviewPin)).offers.some(o => o.label.startsWith("Match ")))
  const correction = await record(reviewer,reviewPin,csv(large,corrected))
  assert.deepEqual(correction.rows.map(r => r.status),["Unchanged","Recorded"])
  const confirmation = (await read(reviewer,reviewPin)).detail[0]?.history.find(f => f.label === "Evidence confirmed")
  assert(confirmation?.value.includes("ENTRY-2045 · v1"))
  assert.equal((await execute(reviewer,reviewPin,"Match ")).status,"confirmed")
  const collectorView = await read(collector,pin)
  assert.deepEqual(collectorView.offers.filter(o => o.primary).map(o => o.label),["Request approval"])
  assert.equal((await execute(collector,pin,"Request approval")).status,"confirmed")
  const review = await read(reviewer,reviewPin)
  assert.equal(review.detail[0]?.progress.find(p => p.state === "current")?.id,"approval")
  assert(!review.offers.some(o => o.primary))
  assert(!(await inbox(collector,pin))?.rows.some(row => row.id === order))
  assert((await inbox(reviewer,reviewPin))?.rows.some(row => row.id === order && row.next === "Approve allocation · Decline"))
  assert.equal((await execute(reviewer,reviewPin,"Decline","Check the other credit")).status,"confirmed")
  assert.equal((await record(reviewer,reviewPin,csv(sampleCredit.replace("DEP-8841","OTHER-2045")))).created,1)
  assert.equal((await execute(reviewer,reviewPin,"Match ")).status,"confirmed")
  const current = (await read(collector,pin)).detail[0]
  assert.equal(current?.facts.find(f => f.label === "Matched credit")?.value,"$20,000.00")
  assert.equal(current?.facts.find(f => f.label === "Statement reference")?.value,"OTHER-2045")
  const summary = current?.evidence[0]
  assert.equal(summary?.kind,"summary")
  assert.equal(summary.original,"")
  assert(!summary.fields.some(f => f.linked))
  const selected = summary.readings.find(f => f.label === "Matched credit")
  assert.equal(selected?.record,"Statement · v1")
  assert.equal(selected?.value,"$20,000.00")
  process.stdout.write("Signed import recovery passed for partial delivery, confirmed receipt after read loss, versioned evidence, correction and rematching after a decline.\n")
}
