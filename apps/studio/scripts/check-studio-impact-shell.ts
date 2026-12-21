import assert from "node:assert/strict"
import { rm } from "node:fs/promises"
import { login, studioFixture, confirmWidening } from "./check-studio-authoring.ts"
import type { StudioPanel } from "../exact/studio-view.ts"

const app="hours"
const duty="company_hours_editor"
const csv="reference,regular,holiday\nnorth,09:00-17:00,10:00-14:00\neast,08:00-17:00,09:00-12:00\neast,08:00-17:00,09:00-13:00"
const group=(panel:StudioPanel,label:string)=>panel.releaseGroups?.find(item=>item.label===label)?.rows.map(row=>row.label).join("\n") ?? ""

async function check() {
  const {start,home}=await studioFixture(false)
  let host:Awaited<ReturnType<typeof start>>|undefined
  try {
    host=await start()
    const alex=await login(host,"alex")
    const review=async (author:typeof alex)=>{
      await author.run("releases","@","review",{},app)
      const panel=await author.get("releases","@",app)
      assert.match(panel.review,/^[a-f0-9]{64}$/)
      assert.match(group(panel,"Review scope"),/Cell snapshot.*[a-f0-9]{64}/)
      return panel
    }
    await alex.run("apps","+records","create",{title:"Holiday hours",id:app,objectKey:app,workflow:"simple",firstField:"Special hours",space:"Stores"})
    await alex.run("roles","+","save",{label:"Reviewer",key:"reviewer"},app)
    await alex.run("people","+","save",{user:"alex",duty},app)
    await alex.run("data","field/name","save",{column:"regular"},app)
    await alex.run("data","?","save-sample",{csv},app)
    await alex.run("data","outbound","save",{destination:"locations",out_name:"specialHours"},app)
    const transferEdit=async (author:typeof alex)=>{
      await author.run("roles","role:reviewer","save",{edit:"yes"},app)
      await author.run("roles","role:editor","save",{edit:"no"},app)
    }
    if (Bun.argv.includes("--expect-unsupported")) {
      await transferEdit(alex)
      await assert.rejects(review(alex),/snapshot-bound/)
      const panel=await alex.get("releases","@",app)
      assert.equal(panel.review,"")
      assert.equal(group(panel,"If run again"),"")
      console.log("Unsupported runtime refused review without disclosing replay evidence")
      return
    }
    const first=await review(alex)
    assert.match(group(first,"If run again"),/2 added/)
    await alex.submit(first,"publish",confirmWidening(first))
    const jo=await login(host,"jo")
    await jo.run("people","+","save",{user:"jo",duty},app)
    await jo.run("data","field/name","save",{column:"holiday"},app)
    const denied=await review(jo)
    assert.match(group(denied,"Replay inputs"),/Unavailable/)
    for (const label of ["If run again","Replay totals","Creation checks"]) assert.equal(group(denied,label),"")
    assert.doesNotMatch(JSON.stringify(denied.releaseGroups),/north|east|10:00-14:00/)
    await assert.rejects(jo.submit(denied,"publish"))
    await alex.run("data","field/name","save",{column:"holiday"},app)
    const mapping=await review(alex)
    assert.match(group(mapping,"Definitions"),/unchanged/)
    assert.match(group(mapping,"If run again"),/09:00-17:00.*10:00-14:00/)
    assert.match(group(mapping,"If run again"),/east.*Key collision/)
    assert.match(group(mapping,"Outbound proposals"),/PATCH locations\/north.*updateMask=specialHours/)
    assert.equal((await alex.queue("",app)).all,0)
    await alex.act("","create-record",{reference:"other",name:"Unrelated"},"",app)
    await assert.rejects(alex.submit(mapping,"publish"),/review/i)
    const fresh=await review(alex)
    assert.notEqual(fresh.review,mapping.review)
    await alex.submit(fresh,"publish",confirmWidening(fresh))
    await host.close()
    host=undefined
    host=await start()
    const returned=await login(host,"alex")
    assert.equal((await returned.get("releases","@",app)).release,"Release 2")
    assert.equal((await returned.get("data","field/name",app)).fields.find(field=>field.key==="column")?.value,"holiday")
    await transferEdit(returned)
    const policy=await review(returned)
    assert.match(group(policy,"Roles losing capabilities"),/company_hours_editor.*edit/)
    assert.match(group(policy,"Roles gaining capabilities"),/company_hours_reviewer.*edit/)
    await returned.submit(policy,"publish",confirmWidening(policy))
    assert.equal((await returned.queue("",app)).all,1)
    console.log("Signed release review covered a new mapping, withheld inputs, stale data, restart and policy-only publication")
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

await check()
