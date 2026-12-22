import assert from "node:assert/strict"
import { rm } from "node:fs/promises"
import { adapters } from "../exact/operations.ts"
import { prepareStep, showProtected, submitStep } from "../exact/work-actions.ts"
import { csvHeader } from "../exact/receivables-import.ts"
import { importData } from "../exact/work-import.ts"
import { preflightAction } from "../exact/installed.ts"
import { identity } from "../exact/work-actions.ts"
import { openWork } from "../exact/work-session.ts"
import { login, studioFixture } from "./check-studio-authoring.ts"

type Client = Awaited<ReturnType<typeof login>>

const objectId = (kind:"receivables"|"cash-count") => kind === "cash-count" ? "treasury" : "receivables"

async function duty(alex:Client,object:string,key:string,label:string) {
  const form=await alex.get("roles","+company",object)
  await alex.submit(form,"create-duty",{key,label})
  return "duty_"+key
}

async function bind(alex:Client,object:string,capability:string,dutyId:string) {
  const form=await alex.get("roles","role:"+capability,object)
  assert(form.fields.some(field=>field.key==="binding"),object+" exposes a binding for "+capability)
  await alex.submit(form,"save",{binding:dutyId})
}

async function grant(alex:Client,user:string,dutyId:string,object:string) {
  await alex.run("people","+","save",{user,duty:dutyId},object)
}

async function assertCatalog(user:Client,expectedApps:string[],expectedDuties:string[]) {
  const response=await user.send("/api/me",{})
  assert.equal(response.status,200)
  const body=await response.json() as {workCatalog:{apps:{id:string}[]};roles:string[];operationPages:{id:string}[]}
  assert.deepEqual(body.workCatalog.apps.map(app=>app.id).sort(),expectedApps.slice().sort())
  assert.deepEqual(body.roles.slice().sort(),expectedDuties.slice().sort())
  assert.deepEqual(body.operationPages.map(page=>page.id).sort(),expectedApps.slice().sort())
}

export async function checkStudioFinanceDuties() {
  const {start,home}=await studioFixture(true)
  let host:Awaited<ReturnType<typeof start>>|undefined
  try {
    host=await start()
    assert(host)
    const alex=await login(host,"alex")
    await alex.run("apps","+cash-count","create",{title:"Cash count",space:"Finance"})
    await alex.run("apps","+receivables","create",{title:"Receivables",space:"Finance"})

    const cash=objectId("cash-count"),receivables=objectId("receivables")
    const counter=await duty(alex,cash,"till_counter","Till counter")
    const cashReviewer=await duty(alex,cash,"cash_reviewer","Supervisor")
    const collector=await duty(alex,receivables,"payment_collector","Payment collector")
    const paymentReviewer=await duty(alex,receivables,"payment_reviewer","Reviewer")
    await bind(alex,cash,"cashier",counter)
    await bind(alex,cash,"supervisor",cashReviewer)
    await bind(alex,receivables,"collector",collector)
    await bind(alex,receivables,"reviewer",paymentReviewer)

    for (const [object,on] of [[cash,"open_shift"],[receivables,"propose_allocation"]] as const) {
      const probe=await alex.run("rules","+","check",{on,operator:"le",value:"100.00"},object)
      assert.match(probe.message,/accepted one amount and refused the other/)
    }
    await grant(alex,"sam",counter,cash)
    await alex.run("groups","+","save",{key:"cash_reviewers",label:"Cash reviewers"})
    await alex.run("groups","cash_reviewers","add-member",{member:"kim"})
    await alex.run("groups","cash_reviewers","add-duty",{duty:cashReviewer})
    await grant(alex,"sam",collector,receivables)
    await grant(alex,"sam",paymentReviewer,receivables)
    await grant(alex,"kim",paymentReviewer,receivables)
    await grant(alex,"pat","cashier",cash)
    await grant(alex,"jo","supervisor",cash)
    await grant(alex,"jo","collector",receivables)
    await grant(alex,"jo","reviewer",receivables)
    const orders=[csvHeader,
      "order,ORD-DUTY,Test Customer,Operating,USD,100.00,,,,,",
      "report,ORD-DUTY,,,USD,60.00,DEP-DUTY,,,,"].join("\n")
    const approvedImport=await alex.run("data","?","run",{csv:orders,testAs:"sam"},"receivables")
    assert.match(approvedImport.message,/2 accepted · 0 held/)
    const unrelatedImport=await alex.run("data","?","run",{csv:orders,testAs:"jo"},"receivables")
    assert.match(unrelatedImport.message,/0 accepted · 2 held/)
    await alex.release()

    const sam=await login(host,"sam"),kim=await login(host,"kim")
    const pat=await login(host,"pat"),jo=await login(host,"jo")
    await assertCatalog(sam,["cash-count","receivables"],[counter,collector,paymentReviewer])
    await assertCatalog(kim,["cash-count","receivables"],[cashReviewer,paymentReviewer])
    await assertCatalog(pat,[],["cashier"])
    await assertCatalog(jo,[],["collector","reviewer","supervisor"])
    assert.equal((await pat.send("/api/host/v1/objects/treasury.CashAccount?orgId=company&environmentId=dev",{headers:{...pat.pin,"x-norn-revision":(await pat.me()).revision}})).status,403)
    assert.equal((await jo.send("/api/host/v1/objects/receivables.Receivable?orgId=company&environmentId=dev",{headers:{...jo.pin,"x-norn-revision":(await jo.me()).revision}})).status,403)

    const orderPreview=await importData(sam.send,adapters,"receivables",(await sam.profile()).workPin,orders,false,"")
    assert.equal(orderPreview.ready,2,JSON.stringify(orderPreview.rows))
    assert.equal((await importData(sam.send,adapters,"receivables",(await sam.profile()).workPin,orders,false,orderPreview.proof)).created,2)
    const credit=[csvHeader,"credit,ORD-DUTY,Test Customer,Operating,USD,60.00,DEP-DUTY,Statement,1,2026-01-06,2026-01-06T09:00:00Z"].join("\n")
    const creditPreview=await importData(kim.send,adapters,"receivables",(await kim.profile()).workPin,credit,false,"")
    assert.equal(creditPreview.ready,1,JSON.stringify(creditPreview.rows))
    assert.equal((await importData(kim.send,adapters,"receivables",(await kim.profile()).workPin,credit,false,creditPreview.proof)).created,1)
    const matchQueue=await kim.queue("ORD-DUTY","receivables")
    const match=matchQueue.offers.find(offer=>offer.id.startsWith("match-credit-"))
    assert(match,"The bound reviewer can match the independent statement credit")
    await kim.act("ORD-DUTY",match.id,{},"","receivables")
    const proposed=await sam.queue("ORD-DUTY","receivables")
    assert(proposed.offers.some(offer=>offer.id==="propose_allocation"),"The custom collector can request allocation review")
    const proposalReceipt=await sam.act("ORD-DUTY","propose_allocation",{},"","receivables")
    assert.match(proposalReceipt,/^sha256:[0-9a-f]{64}$/)
    const samWork=await openWork(sam.send,adapters,"receivables",(await sam.profile()).workPin)
    const proposals=await samWork.context.read("receivables.AllocationProposal")
    const credits=await samWork.context.read("receivables.BankCredit")
    const sources=await samWork.context.read("receivables.CreditSource")
    const proposal=proposals.find(row=>row.values.order_ref==="ORD-DUTY")
    const creditRow=credits.find(row=>row.values.order_ref==="ORD-DUTY")
    const sourceRow=sources.find(row=>row.values.source_ref==="DEP-DUTY")
    assert(proposal&&creditRow&&sourceRow,"The requester’s allocation evidence is readable")
    const reviewIds={proposal:proposal.id,receivable:"ORD-DUTY",credit:creditRow.id,source:sourceRow.id}
    const reviewInput={decision:"approved",reason:"Reviewed statement"}
    const reviewAction="receivables.decide_allocation"
    const selfReview=await preflightAction(samWork.request,reviewAction,reviewIds,reviewInput,
      await identity(samWork,{action:reviewAction,ids:reviewIds,input:reviewInput}))
    assert.equal(selfReview.kind,"refused","Native preflight rejects a requester approving their own allocation")
    const decisionQueue=await kim.queue("ORD-DUTY","receivables")
    assert(decisionQueue.offers.some(offer=>offer.id==="approved"),"The custom reviewer can decide the allocation")
    const kimPin=(await kim.profile()).workPin
    const decision=await prepareStep(kim.send,adapters,"receivables",kimPin,"ORD-DUTY","approved","Statement and order match",decisionQueue.stamp)
    assert.equal(decision.status,"ready",decision.message)
    const allocationReceipt=(await submitStep(kim.send,adapters,"receivables",kimPin,"ORD-DUTY","approved","Statement and order match",decision.proof)).receipt
    assert.match(allocationReceipt,/^sha256:[0-9a-f]{64}$/)
    const applyQueue=await sam.queue("ORD-DUTY","receivables")
    assert(applyQueue.offers.some(offer=>offer.id==="apply_allocation"),"The requester can apply the independently approved allocation")
    const applied=await sam.act("ORD-DUTY","apply_allocation",{},"","receivables")
    assert.match(applied,/^sha256:[0-9a-f]{64}$/)
    const allocated=await sam.queue("ORD-DUTY","receivables")
    assert.equal(allocated.detail[0]?.status,"Part paid")
    assert.equal(allocated.detail[0]?.facts.find(fact=>fact.label==="Recorded received")?.value,"$60.00")
    assert.equal(allocated.detail[0]?.facts.find(fact=>fact.label==="Outstanding")?.value,"$40.00")

    const cashier=(await sam.profile()).workPin
    const reviewer=(await kim.profile()).workPin
    const setup=await kim.queue("","cash-count")
    const choice=setup.offers.find(offer=>offer.id==="register-till")?.choices.items[0]
    assert(choice)
    const member=await sam.me()
    assert.equal(choice.title,member.user.name)
    assert.equal(choice.id,member.principal)
    const register=await prepareStep(kim.send,adapters,"cash-count",reviewer,"","register-till",choice.id,setup.stamp)
    assert.equal(register.status,"ready",register.message)
    assert.equal((await submitStep(kim.send,adapters,"cash-count",reviewer,"","register-till",choice.id,register.proof)).status,"confirmed")
    const till=await kim.queue("main-till","cash-count")
    const opening=await prepareStep(kim.send,adapters,"cash-count",reviewer,"main-till","open-shift","400.00",till.stamp)
    assert.equal(opening.status,"ready",opening.message)
    assert.equal((await submitStep(kim.send,adapters,"cash-count",reviewer,"main-till","open-shift","400.00",opening.proof)).status,"confirmed")
    const blind=await sam.queue("main-till","cash-count")
    assert.equal(blind.detail[0]?.amount,"")
    const count=await prepareStep(sam.send,adapters,"cash-count",cashier,"main-till","submit-count","410.00",blind.stamp)
    assert.equal(count.status,"ready",count.message)
    const counted=await submitStep(sam.send,adapters,"cash-count",cashier,"main-till","submit-count","410.00",count.proof)
    assert.match(counted.receipt,/^sha256:[0-9a-f]{64}$/)
    const hidden=await sam.queue("main-till","cash-count")
    assert.equal(hidden.detail[0]?.amount,"")
    assert.notEqual((await showProtected(sam.send,adapters,"cash-count",cashier,"main-till","reveal-0",hidden.stamp)).status,"confirmed")
    assert(!hidden.offers.some(offer=>offer.id==="reconcile-count"),"the cashier has no review action")
    const awaiting=await kim.queue("main-till","cash-count")
    assert.equal(awaiting.detail[0]?.amount,"")
    assert(awaiting.offers.some(offer=>offer.label==="Reveal opening float"),"the bound reviewer can inspect the opening float")
    assert(awaiting.offers.some(offer=>offer.label==="Reveal submitted count"),"the bound reviewer can inspect the submitted count")
    assert.equal((await showProtected(kim.send,adapters,"cash-count",reviewer,"main-till","reveal-0",awaiting.stamp)).status,"confirmed")
    const afterOpening=await kim.queue("main-till","cash-count")
    assert.equal(afterOpening.detail[0]?.amount,"$400.00")
    assert(afterOpening.offers.some(offer=>offer.label==="Reveal submitted count"),"refresh keeps the count disclosure available")
    assert.equal((await showProtected(kim.send,adapters,"cash-count",reviewer,"main-till","reveal-0",afterOpening.stamp)).status,"confirmed")
    const disclosed=await kim.queue("main-till","cash-count")
    assert.equal(disclosed.detail[0]?.amount,"$400.00")
    assert(disclosed.detail[0]?.facts.some(fact=>fact.label==="Count submitted"&&fact.value==="$410.00"),JSON.stringify({facts:disclosed.detail[0]?.facts,offers:disclosed.offers,roles:(await kim.me()).roles}))
    assert(disclosed.offers.some(offer=>offer.id==="reconcile-count"),"both disclosed values make native count review available · "+JSON.stringify({facts:disclosed.detail[0]?.facts,offers:disclosed.offers,roles:(await kim.me()).roles}))
    const reconciled=await kim.act("main-till","reconcile-count",{},"","cash-count")
    assert.match(reconciled,/^sha256:[0-9a-f]{64}$/)
    assert.equal((await sam.queue("main-till","cash-count")).detail[0]?.status,"Variance")
    for (const [object,action,field] of [
      [cash,"treasury.reconcile_count","the caller is not the person in Assigned Cashier"],
      [receivables,"receivables.decide_allocation","the caller is not the person in Requested By"],
    ] as const) {
      const people=await alex.get("people","@",object)
      const reviewer=people.matrices[0]?.rows.find(row=>row.id==="user:kim")
      const permission=reviewer?.cells.find(cell=>cell.id===action)
      assert.equal(permission?.state,"constrained",action)
      assert(permission?.detail.includes(field),action)
    }
    const grid=await alex.get("grants","@","cash-count")
    assert(grid.matrices.some(matrix=>matrix.actions.some(action=>action.id===cashReviewer)),"cash-count action matrix names company duty IDs")
    const role=await alex.get("roles","role:supervisor",cash)
    assert.equal(role.fields.find(field=>field.key==="binding")?.value,cashReviewer,"cash role editor preserves the independent company binding")
    const receivableGrid=await alex.get("grants","@","receivables")
    assert(receivableGrid.matrices.some(matrix=>matrix.actions.some(action=>action.id===collector))&&
      receivableGrid.matrices.some(matrix=>matrix.actions.some(action=>action.id===paymentReviewer)),
      "receivables action matrix names each company duty")
    const collectorRole=await alex.get("roles","role:collector",receivables)
    const reviewerRole=await alex.get("roles","role:reviewer",receivables)
    assert.equal(collectorRole.fields.find(field=>field.key==="binding")?.value,collector,"collector editor preserves the company duty")
    assert.equal(reviewerRole.fields.find(field=>field.key==="binding")?.value,paymentReviewer,"reviewer editor preserves the company duty")

    await host.close()
    host=undefined
    host=await start()
    assert(host)
    await assertCatalog(await login(host,"sam"),["cash-count","receivables"],[counter,collector,paymentReviewer])
    await assertCatalog(await login(host,"kim"),["cash-count","receivables"],[cashReviewer,paymentReviewer])
    const restoredSam=await login(host,"sam")
    assert.equal((await restoredSam.queue("main-till","cash-count")).detail[0]?.status,"Variance")
    const restoredAllocation=await restoredSam.queue("ORD-DUTY","receivables")
    assert.equal(restoredAllocation.detail[0]?.status,"Part paid")
    assert.equal(restoredAllocation.detail[0]?.facts.find(fact=>fact.label==="Recorded received")?.value,"$60.00")
    await assertCatalog(await login(host,"pat"),[],["cashier"])
    await assertCatalog(await login(host,"jo"),[],["collector","reviewer","supervisor"])
    process.stdout.write("Studio finance duties preserve custom grants, remove legacy-name access and survive restart.\n")
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

if(import.meta.main) await checkStudioFinanceDuties()
