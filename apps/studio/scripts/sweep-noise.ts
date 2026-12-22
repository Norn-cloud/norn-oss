import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import type { Timing, Timings } from "./sweep-budget.ts"

type Sample = {band:number,differences:number[]}
type Calibration = {
  revision:string
  run:string
  method:string
  content:Sample
  stable:Sample
  receipt:Record<string,Sample>
  cls:0
}

function percentile(differences:number[]):Sample {
  assert(differences.length && differences.every(v => Number.isSafeInteger(v) && v >= 0))
  const sorted = [...differences].sort((a,b) => a-b)
  return {band:sorted[Math.ceil(0.95*sorted.length)-1]!,differences:sorted}
}

export function calibrate(first:Timings,second:Timings,revision:string,run:string):Calibration {
  assert.match(revision,/^[a-f0-9]{40}$/)
  assert.deepEqual(Object.keys(first).sort(),Object.keys(second).sort())
  const content:number[] = [], stable:number[] = []
  const receipt:Record<string,Sample> = Object.create(null)
  for (const [group,metrics] of Object.entries(first)) {
    assert.deepEqual(Object.keys(metrics).sort(),Object.keys(second[group]!).sort())
    for (const name of Object.keys(metrics) as (keyof Timing)[]) {
      const pair = [metrics[name]!,second[group]![name]!]
      for (const m of pair) {
        assert.equal(m.values.length,3)
        assert.equal(m.median,[...m.values].sort((a,b) => a-b)[1])
        assert.equal(m.limit,pair[0]!.limit)
      }
      const delta = Math.abs(pair[0]!.median-pair[1]!.median)
      if (name === "content") content.push(delta)
      if (name === "stable") stable.push(delta)
      if (name === "receipt") receipt[group] = percentile([delta])
    }
  }
  return {revision,run,method:"Nearest-rank p95 of absolute differences between paired three-pass medians. Receipts use each journey’s own difference.",
    content:percentile(content),stable:percentile(stable),receipt,cls:0}
}

export function noiseBands(file?:string) {
  if (!file) return (_group:string):Timing => ({})
  const data:Calibration = JSON.parse(readFileSync(file,"utf8"))
  assert.equal(data.cls,0)
  for (const sample of [data.content,data.stable,...Object.values(data.receipt)])
    assert.deepEqual(sample,percentile(sample.differences))
  return (group:string):Timing => ({content:data.content.band,stable:data.stable.band,cls:0,receipt:data.receipt[group]?.band ?? 0})
}

if (import.meta.main) {
  const [revision,run,first,second] = process.argv.slice(2)
  assert(revision && run && first && second,"Usage: bun scripts/sweep-noise.ts SHA RUN FIRST_TIMINGS SECOND_TIMINGS")
  const load = (file:string) => JSON.parse(readFileSync(file,"utf8"))
  console.log(JSON.stringify(calibrate(load(first),load(second),revision,run),null,2))
}
