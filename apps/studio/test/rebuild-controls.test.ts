import { beforeAll, expect, test } from "bun:test"
import { publicTarget, rebuild } from "../scripts/check-studio-rebuild.ts"
import { controls, drive, type Controls, type Kind } from "../scripts/rebuild/controls.ts"
import { describe, extension } from "../scripts/rebuild/describe.ts"
import { scoreTrial } from "../scripts/rebuild/cold-trial.ts"

const {expected,scenarios}=await publicTarget()
const brief=describe(expected,scenarios)
let report:Extract<Awaited<ReturnType<typeof rebuild>>,{summary:object}>

beforeAll(async ()=>{
  const result=await rebuild(expected,scenarios,true)
  if (!("summary" in result)) throw Error("No published result")
  report=result
},120_000)

for (const kind of Object.keys(controls) as Kind[]) {
  test("control coverage and pack exclusion · "+kind,async ()=>{
    const targets=brief.filter(c=>c.kind===kind)
    expect(targets.length).toBeGreaterThan(0)
    const row=report.summary[kind]!
    expect(row.total).toBe(targets.length)
    expect(row.created).toBeLessThanOrEqual(row.saved)
    if (["object","field","numbering","key","link","marking"].includes(kind)) {
      expect(row.saved).toBe(targets.length)
      expect(row.created).toBe(targets.length)
    }
    const failures=report.gaps.filter(([reason])=>reason.startsWith(kind+" · "))
    expect(failures.some(([reason])=>reason.includes("unmapped control"))).toBe(false)
    expect(failures.reduce((n,[,count])=>n+count,0)+row.created).toBe(row.total)
    const imported={
      view:async (app:string,section:string,item:string)=>({
        app,section,item,release:"Unpublished",apps:[],fields:[],controls:[{id:"import"},{id:"install"}],
      }),
      submit:async ()=>{throw Error("Pack reuse cannot supply a creation witness")},
    } as unknown as Controls
    const attempts=await drive(imported,targets,true)
    expect(attempts.every(a=>!a.saved && !!a.gap)).toBe(true)
  })
}

test("the published actions survive recovery, pass strict admission and replay the full scenario",()=>{
  expect(report).toMatchObject({published:true,restarted:true,restored:true,control:[{passed:true}],admitted:true,equal:false,unattempted:0,
    created:87,total:87,gaps:[],missing:{entity:2},extra:{},changed:{},replay:[{passed:true,executed:scenarios[0]!.steps.length,failed:0}]})
  expect(report.summary).toMatchObject({
    action:{created:6,saved:6,total:6},binding:{created:7,total:7},write:{created:15,total:15},
    guard:{created:6,total:6},invariant:{created:1,total:1},lifecycle:{created:1,saved:1,total:1},
    law:{created:1,total:1},expression:{created:1,total:1},view:{created:1,saved:1,total:1},aggregate:{created:2,saved:2,total:2},
    scenario:{created:1,total:1},seed:{created:2,total:2},connector:{created:1,total:1},observation:{created:1,total:1},
  })
  expect(report.summary).toMatchObject({policy:{created:1,saved:1,total:1},grant:{created:6,saved:6,total:6},refusal:{created:5}})
  expect(report.summary.object!.created).toBe(report.summary.object!.total)
  expect(report.summary.field!.created).toBe(report.summary.field!.total)
  expect(report.first).toBeUndefined()
  expect(expected.filter(a=>extension(a)?.synthesizedStub).map(a=>a.artifactId).sort()).toEqual(["canon.Catalog.entity","source.Synced.entity"])
})

test("replay may not load a separate definition set",()=>{
  expect(()=>describe(expected,[{name:"replacement",steps:[],pack:{source:"other"}}])).toThrow()
  expect(()=>describe(expected,[{name:"replacement",steps:[{op:"apply"}]}])).toThrow()
})

test("an intervention caps unaided time and disqualifies a completed cold trial",()=>{
  expect(scoreTrial(100,5100,[{at:1100,screen:"Fields",help:"Hint"}],"",1,1,true,true))
    .toMatchObject({seconds:5,unaidedSeconds:1,passed:false})
})
