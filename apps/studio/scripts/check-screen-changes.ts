import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { uiPack } from "./screen-admission.ts"

export function validateScreenRun(exitCode:number | null, report:unknown) {
  if (!report || typeof report !== "object") throw Error("Screen scenario returned no native report")
  const result = report as { ok?:boolean; scenarios?:{startupError?:string;passed?:boolean;steps?:{passed:boolean}[]}[] }
  const scenario = result.scenarios?.[0]
  if (scenario?.startupError !== undefined) throw Error("Screen scenario native startupError")
  if (!Array.isArray(scenario?.steps) || scenario.steps.length === 0)
    throw Error("Screen scenario returned no steps")
  if (exitCode !== 0 || !result.ok || !scenario.passed ||
      !scenario.steps.every(step => step.passed === true)) {
    const failed = scenario.steps.findIndex(step => step.passed !== true)
    throw Error("Screen scenario failed at step " + (failed < 0 ? "unknown" : failed))
  }
  return scenario.steps.length
}

export function checkScreenChanges(dir: string) {
  const note = {kind:"note",place:"single",label:"Note",filter:"none",keys:[] as string[]}
  const table = {...note,kind:"orders",label:"",filter:"open"}
  const metrics = {...note,kind:"row",label:"",keys:["total"]}
  const drawer = {...note,kind:"drawer",label:""}
  const valid = { screen:"test",title:"Test",accent:"norn",layout:[metrics],content:"a".repeat(64),bindings:"b".repeat(64),base:0,parent:0,revision:1,mode:"apply",
    bands:1,width:1,card_limit:4,tables:0,metrics:1,tiles:1,drawer_position:0,collections:0,charts:0,drawers:0,reviews:0 }
  const steps:unknown[] = []
  let accepted = 0
  function add(change:Partial<typeof valid>, code:string, role="designer") {
    const id = "change-" + steps.length
    const input = {id,...valid,...change}
    if (!change.layout) {
      input.layout = []
      if (input.drawers) input.layout.push(drawer)
      if (input.metrics) input.layout.push({...metrics,keys:["total","received","due","unpaid"].slice(0,input.metrics)})
      if (input.collections) input.layout.push(table)
      if (change.bands === undefined) input.bands = Math.max(input.layout.length,1)
      while (input.layout.length < input.bands) input.layout.push(note)
    }
    if (!code) accepted++
    steps.push({op:"action",actor:{userId:"author",roles:[role]},actionId:"studio.admit",idempotencyKey:id,
      input:{ids:{change:id},input},
      expect:code ? code === "both" ? {ok:false} : {ok:false,refusalCode:code} : {ok:true,assertReceipt:true}})
  }
  for (const mode of ["apply","merge"]) for (let parent=0;parent<=3;parent++) {
    for (let base=0;base<=3;base++) for (let revision=1;revision<=5;revision++) {
      const current = base === parent || (mode === "merge" && base >= 1 && base < parent)
      const next = revision === parent + 1
      add({mode,parent,base,revision}, next ? current ? "" : "studio.screen_change.current_or_merged" :
        current ? "studio.screen_change.one_revision" : "both")
    }
  }
  for (let card_limit=1;card_limit<=6;card_limit++) for (let width=0;width<=6;width++)
    add({width,card_limit}, width > card_limit ? "studio.screen_change.bounded_metrics" : "")
  for (const invalid of [{bands:0},{bands:13},{collections:2},{charts:2},{drawers:2},{reviews:2},
    {mode:"replace"},{card_limit:0},{card_limit:7},{base:-1},{width:7},{revision:0}])
    add(invalid,"action.invalid_input")
  add({parent:2147483646,base:2147483646,revision:2147483647,bands:12},"")
  for (let age=0;age<=33;age++)
    add({parent:34,base:34-age,revision:35,mode:"merge"}, age<32 ? "" : "studio.screen_change.retained_base")
  for (let collections=0;collections<=1;collections++) for (let tables=0;tables<=1;tables++)
    add({collections,tables}, collections===tables ? "" : "studio.screen_change.collection_tables")
  for (let metrics=0;metrics<=4;metrics++) for (let tiles=0;tiles<=4;tiles++)
    add({metrics,tiles,width:tiles}, metrics===tiles ? "" : "studio.screen_change.metric_count")
  for (let drawers=0;drawers<=1;drawers++) for (let drawer_position=0;drawer_position<=24;drawer_position++)
    add({drawers,drawer_position}, drawers===drawer_position ? "" : "studio.screen_change.drawer_first")
  for (const invalid of [{tables:2},{metrics:5},{tiles:5},{drawer_position:25},{parent:2147483647},{revision:2147483648}])
    add(invalid,"action.invalid_input")
  add({},"action.permission_denied","viewer")
  add({title:""},"studio.screen_change.named_screen")
  add({layout:[metrics],bands:2},"studio.screen_change.band_count")
  add({layout:[{...metrics,place:"left"}]},"studio.screen_change.paired_columns")
  add({layout:[{...metrics,filter:"all"}]},"studio.screen_change.table_filter")
  add({layout:[{...metrics,label:"unexpected"}]},"studio.screen_change.labels")
  add({layout:[metrics],metrics:2,tiles:2},"studio.screen_change.metric_binding")
  add({layout:[{...note,keys:["due"]}]},"studio.screen_change.metric_source")
  add({layout:[metrics],charts:1},"studio.screen_change.chart_count")
  add({layout:[metrics],reviews:1},"studio.screen_change.review_count")
  add({layout:[metrics],drawers:1,drawer_position:1},"studio.screen_change.drawer_count")
  add({layout:[metrics,drawer],bands:2,drawers:1,drawer_position:1},"studio.screen_change.drawer_slot")
  add({layout:[metrics],collections:1,tables:1},"studio.screen_change.table_binding")
  for (const key of ["total","due","received","unpaid"]) {
    const repeated = {...metrics,keys:[key]}
    add({layout:[repeated,repeated],bands:2,metrics:2,tiles:2},"studio.screen_change.unique_"+key)
  }
  add({layout:[{...metrics,keys:["orders"]}]},"action.invalid_input")
  add({layout:[{...metrics,kind:"script"}]},"action.invalid_input")
  add({layout:[{...metrics,place:"left"},{...table,place:"right"}],collections:1,tables:1},"")
  const temp = mkdtempSync(join(tmpdir(),"screen-changes-"))
  try {
    const file = join(temp,"screen.json")
    writeFileSync(file, JSON.stringify({name:"screen-change",steps}),{mode:0o600})
    const run = Bun.spawnSync(["norn","test","--no-cache",file,"--source",join(uiPack(dir),"exact"),
      "--org","local","--env","dev","--json"],{timeout:30000})
    let report:unknown
    try { report = JSON.parse(run.stdout.toString()) }
    catch {
      const detail = run.stderr.toString().replaceAll(temp,"scratch").trim().slice(0,1000)
      throw Error("Screen scenario returned invalid native JSON" + (detail ? ": " + detail : ""))
    }
    const checked = validateScreenRun(run.exitCode,report)
    if (checked !== steps.length) throw Error("Screen scenario returned an incomplete step set")
    return {checked:steps.length,accepted,refused:steps.length-accepted}
  } finally { rmSync(temp,{recursive:true,force:true}) }
}
