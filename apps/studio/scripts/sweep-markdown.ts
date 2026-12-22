import { execFileSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { overBudget, type Timings } from "./sweep-budget.ts"
import type { Result } from "./sweep.ts"

type Artifact = {name:string,id:number,expired:boolean,created_at:string}
type Media = {run:string,archive:string,work:string,builder:string}

function cell(text:string) {
  return text.replace(/[\r\n]/g," ").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;")
    .replace(/[|\[\]*_\\`]/g,char => "\\"+char)
}

export function markdown(rows:Result[],timings:Timings,media:Media) {
  const groups = new Map<string,Result[]>()
  const counts = new Map<string,number>()
  for (const row of rows) {
    const group = groups.get(row.group) ?? []
    group.push(row)
    groups.set(row.group,group)
    for (const {kind} of row.findings) counts.set(kind,(counts.get(kind) ?? 0)+1)
  }
  const metrics = Object.values(timings).flatMap(group => Object.values(group))
  const failed = metrics.filter(overBudget).length
  const lines = [
    "### Studio screen sweep",
    "",
    `[Run](${media.run}) · [Screenshots and HTML report](${media.archive}) · [Work recording](${media.work}) · [Builder recording](${media.builder})`,
    "",
    `${rows.length} captures · ${rows.filter(row => row.error).length} capture errors · ${rows.reduce((n,r) => n+r.findings.length,0)} findings · ${failed} timing overruns`,
    "",
    [...counts].map(([kind,n]) => cell(kind)+" "+n).join(" · "),
    "",
    "Each timing shows the median of three group peaks (minimum–maximum) / limit + measured noise band. Bold medians exceed that sum. Times are in milliseconds. CLS is unitless with no noise band and a target below 0.1. Findings count the first pass only.",
    "",
    "| Role / screen / state | Captures | Errors | Findings | Latin chrome | First | Stable | CLS | Receipt |",
    "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
  ]
  for (const [name,group] of groups) {
    const findings = group.flatMap(row => row.findings)
    const cells = (["content","stable","cls","receipt"] as const).map(field => {
      const m = timings[name]?.[field]
      if (!m) return "—"
      const format = (n:number) => field === "cls" ? n.toFixed(5) : String(n)
      const value = format(m.median)+" ("+format(m.min)+"–"+format(m.max)+") / "+(m.limit === undefined ? "—" : format(m.limit)+" + "+format(m.band ?? 0))
      return overBudget(m) ? "**"+value+"**" : value
    })
    lines.push("| "+[cell(name),group.length,group.filter(row => row.error).length,findings.length,
      findings.filter(f => f.kind === "untranslated-chrome").length,...cells].join(" | ")+" |")
  }
  return lines.join("\n")
}

if (import.meta.main) {
  const id = process.argv[2]
  if (!id || !/^\d+$/.test(id)) throw Error("Usage: bun scripts/sweep-markdown.ts RUN_ID")
  const gh = (...args:string[]) => execFileSync("gh",args,{encoding:"utf8"}).trim()
  const repo = gh("repo","view","--json","nameWithOwner","--jq",".nameWithOwner")
  const run = "https://github.com/"+repo+"/actions/runs/"+id
  const {artifacts}:{artifacts:Artifact[]} = JSON.parse(gh("api","repos/"+repo+"/actions/runs/"+id+"/artifacts?per_page=100"))
  function link(name:string) {
    const artifact = artifacts.filter(a => a.name === name && !a.expired).sort((a,b) => b.created_at.localeCompare(a.created_at))[0]
    if (!artifact) throw Error("Missing or expired "+name+" artifact")
    return run+"/artifacts/"+artifact.id
  }
  const media = {run,archive:link("studio-sweep"),work:link("work-recording"),builder:link("builder-recording")}
  const dir = mkdtempSync(join(tmpdir(),"studio-report-"))
  try {
    gh("run","download",id,"--repo",repo,"--name","studio-sweep","--dir",dir)
    const read = (file:string) => JSON.parse(readFileSync(join(dir,file),"utf8"))
    console.log(markdown(read("results.json"),read("timings.json"),media))
  } finally { rmSync(dir,{recursive:true,force:true}) }
}
