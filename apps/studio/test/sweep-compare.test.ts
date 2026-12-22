import { expect, test } from "bun:test"
import { comparison, contested, slower } from "../scripts/sweep-compare.ts"

const metric = (values:number[],limit?:number,band = 0) => {
  const sorted = [...values].sort((a,b) => a-b)
  return {values,median:sorted[1]!,min:sorted[0]!,max:sorted[2]!,...(limit === undefined ? {} : {limit,band})}
}

test("screens over their limit are compared, with any named by hand", () => {
  const timings = {slow:{stable:metric([200,180,190],100,16)},banded:{stable:metric([110,112,111],100,16)},fine:{stable:metric([10,11,12],12)}}
  expect(contested(timings,"fine; journey/work ;")).toEqual(["journey/work","slow","fine"])
})

test("samples from both builds are kept apart and none is dropped", () => {
  const table = comparison(["a","gone"],[
    {side:"base",timings:{a:{stable:metric([1,2,3])}}},{side:"head",timings:{a:{stable:metric([4,5,6])}}},
    {side:"head",timings:{a:{stable:metric([7,8,9])}}},{side:"base",timings:{gone:{stable:metric([5,5,5])}}}])
  expect(table).toContain("| a | stable | 1 2 3 | 4 5 6 7 8 9 | 2 | 6.5 |")
  expect(table).toContain("| gone | stable | 5 5 5 |  | 5 | none |")
})

test("a work receipt fails only when it is slower than the base beyond noise", () => {
  const run = (side:string,values:number[]) => ({side,timings:{"journey/work":{receipt:metric(values)}}})
  const noise = () => ({receipt:66})
  expect(slower([run("base",[400,410,420]),run("head",[470,476,480])],noise)).toEqual([])
  expect(slower([run("base",[400,410,420]),run("head",[470,477,480])],noise)).toEqual(["journey/work receipt 477 is slower than the base 410 + 66"])
  expect(slower([run("head",[1,2,3])],noise)).toEqual(["journey/work receipt was not measured on both sides"])
})
