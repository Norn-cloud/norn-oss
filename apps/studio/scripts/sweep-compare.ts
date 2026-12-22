import { appendFileSync, copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { overBudget, type Timing, type Timings } from "./sweep-budget.ts"
import { noiseBands } from "./sweep-noise.ts"

type Side = {name:string,app:string,preview:string}
type Runs = {side:string,timings:Timings}[]
type Field = "content"|"stable"|"receipt"
const measuring = [...["sweep.ts","sweep-budget.ts","sweep-noise.ts","sweep-geometry.ts","sweep-record.ts"].map(name => "scripts/"+name),"../../tools/norn-ts/src/owned-process.ts"]

export const paired = ["journey/work"]

const samplesOf = (runs:Runs,side:string,group:string,field:Field) =>
  runs.filter(run => run.side === side).flatMap(run => run.timings[group]?.[field]?.values ?? [])

function median(list:number[]) {
  const sorted = [...list].sort((a,b) => a-b), middle = sorted.length >> 1
  return !sorted.length ? undefined : sorted.length % 2 ? sorted[middle]! : (sorted[middle-1]!+sorted[middle]!)/2
}

export function slower(runs:Runs,noise:(group:string)=>Timing) {
  return paired.flatMap(group => {
    const base = median(samplesOf(runs,"base",group,"receipt")), head = median(samplesOf(runs,"head",group,"receipt"))
    if (base === undefined || head === undefined) return [group+" receipt was not measured on both sides"]
    const band = noise(group).receipt ?? 0
    return head > base+band ? [group+" receipt "+head+" is slower than the base "+base+" + "+band] : []
  })
}

export function contested(timings:Timings,extra:string) {
  const over = Object.entries(timings).filter(([,metrics]) => Object.values(metrics).some(m => overBudget(m))).map(([group]) => group)
  return [...new Set([...paired,...over,...extra.split(";").map(group => group.trim()).filter(Boolean)])]
}

export function comparison(groups:string[],runs:Runs) {
  const lines = ["| Screen | Measure | Base samples | Head samples | Base median | Head median |","|---|---|---|---|---:|---:|"]
  for (const group of groups) for (const field of ["content","stable","receipt"] as const) {
    const base = samplesOf(runs,"base",group,field), head = samplesOf(runs,"head",group,field)
    if (!base.length && !head.length) continue
    lines.push("| "+[group,field,base.join(" "),head.join(" "),median(base) ?? "none",median(head) ?? "none"].join(" | ")+" |")
  }
  return lines.join("\n")+"\n"
}

if (import.meta.main) {
  const [baseApp,basePreview] = process.argv.slice(2)
  const preview = process.env.EXACT_PREVIEW_HOME
  if (!baseApp || !basePreview || !preview) throw Error("Set EXACT_PREVIEW_HOME and pass BASE_APP BASE_PREVIEW")
  const out = resolve(process.env.PROOF_DIR ?? "dist/sweep"), compared = join(out,"compare")
  const file = join(out,"timings.json")
  const groups = contested(existsSync(file) ? JSON.parse(readFileSync(file,"utf8")) : {},process.env.SWEEP_COMPARE ?? "")
  for (const name of measuring) copyFileSync(name,join(baseApp,name))
  const base:Side = {name:"base",app:resolve(baseApp),preview:resolve(basePreview)}
  const head:Side = {name:"head",app:process.cwd(),preview}
  const rounds = Number(process.env.SWEEP_ROUNDS || 2)
  if (!Number.isSafeInteger(rounds) || rounds < 1) throw Error("Set SWEEP_ROUNDS to a whole number")
  const order = Array.from({length:rounds},(_,i) => i % 2 ? [head,base] : [base,head]).flat()
  const runs:Runs = []
  for (const [i,side] of order.entries()) {
    const proof = join(compared,i+"-"+side.name)
    mkdirSync(proof,{recursive:true})
    const run = Bun.spawn([process.execPath,"scripts/check-exact-ui.ts","--sweep"],{cwd:side.app,stdout:"inherit",stderr:"inherit",
      env:{...process.env,PROOF_DIR:proof,EXACT_PREVIEW_HOME:side.preview,SWEEP_BASE:"HEAD",SWEEP_ONLY:groups.join(";"),GITHUB_STEP_SUMMARY:""}})
    await run.exited
    const timings = join(proof,"timings.json")
    if (!existsSync(timings)) throw Error("No timings from "+side.name)
    runs.push({side:side.name,timings:JSON.parse(readFileSync(timings,"utf8"))})
  }
  const table = comparison(groups,runs)
  writeFileSync(join(compared,"comparison.md"),table)
  console.log(table)
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY,"### Base and head on the same machine\n\n"+table)
  const errors = slower(runs,noiseBands("sweep-noise.json"))
  for (const error of errors) console.error(error)
  if (errors.length) process.exitCode = 1
}
