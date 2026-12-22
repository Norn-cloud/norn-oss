import { expect, test } from "bun:test"
import { comparison, contested } from "../scripts/sweep-compare.ts"

const metric = (values:number[],limit?:number,band = 0) => {
  const sorted = [...values].sort((a,b) => a-b)
  return {values,median:sorted[1]!,min:sorted[0]!,max:sorted[2]!,...(limit === undefined ? {} : {limit,band})}
}

test("screens over their limit are compared, with any named by hand", () => {
  const timings = {slow:{stable:metric([200,180,190],100,16)},banded:{stable:metric([110,112,111],100,16)},fine:{stable:metric([10,11,12],12)}}
  expect(contested(timings,"fine; journey/work ;")).toEqual(["slow","fine","journey/work"])
})

test("samples from both builds are kept apart and none is dropped", () => {
  const table = comparison(["a","gone"],[
    {side:"base",timings:{a:{stable:metric([1,2,3])}}},{side:"head",timings:{a:{stable:metric([4,5,6])}}},
    {side:"head",timings:{a:{stable:metric([7,8,9])}}},{side:"base",timings:{gone:{stable:metric([5,5,5])}}}])
  expect(table).toContain("| a | stable | 1 2 3 | 4 5 6 7 8 9 | 2 | 6.5 |")
  expect(table).toContain("| gone | stable | 5 5 5 |  | 5 | none |")
})
