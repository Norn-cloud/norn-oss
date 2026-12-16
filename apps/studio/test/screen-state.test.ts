import { expect, test } from "bun:test"
import { exploreScreens } from "../scripts/explore-screens.ts"
import { draftStep, revisionStep } from "../scripts/screen-state.ts"

test("the finite lifecycle reaches every recorded state with no depth cutoff", () => {
  const result = exploreScreens()
  expect(result).toEqual({
    trackedIds:3,capacity:24,states:3008,events:21,transitions:63168,refused:37800,saves:2988,
    revisions:{invalid:18372,conflict:29814,full:4,exhausted:99,retry:2175,write:2084},layouts:4422,presentations:58752,
  })
})

test("a stale-ticket mutation returns a trace from the empty catalog", () => {
  expect(() => exploreScreens((saved,pending,event) => {
    if (event.kind === "save") {
      const current = pending.find(d => d.id === event.id)
      if (current) return draftStep(saved,pending,{...event,ticket:current.ticket})
    }
    return draftStep(saved,pending,event)
  })).toThrow(/Preview counterexample.*preview.*save.*expired-/)
})

test("accepting one extra historical base produces a concrete revision witness", () => {
  expect(() => exploreScreens(draftStep,(current,base,merge,available,size,same) =>
    current-base === 32 && base > 0 && available && merge && !same ? "write" :
      revisionStep(current,base,merge,available,size,same)
  )).toThrow(/Revision counterexample.*"current":33,"base":"1".*conflict.*write/)
})
