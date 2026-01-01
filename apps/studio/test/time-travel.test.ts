import { expect, test } from "bun:test"
import { versionValue, type ObjectHistory } from "../src/evidence/review.ts"
import { resolveAsOf, type ListedVersion } from "../src/evidence/time-travel.tsx"
import { readDocument } from "../src/lib/exact.ts"

const version = (commit: number, values: Record<string, unknown>) => ({ version: commit, commit, logicalTime: commit * 1000, values, writer: { kind: "other" } })

test("a version's values keep the server's exact text at every depth, never a float's", () => {
  const source = '{"objectType":"x.Lot","id":"lot/1","truncated":false,"versions":[{"version":1,"commit":4,"logicalTime":4000,"writer":{"kind":"other"},"values":{"quantity":9007199254740993,"line":{"quantity":9007199254740993,"price":12.50},"lines":[{"n":0.10}],"note":"as typed"}}]}'
  const read = readDocument<ObjectHistory>(source, "live")
  expect(versionValue(read, 0, "quantity")).toBe("9007199254740993")
  expect(versionValue(read, 0, "line")).toBe('{"quantity":9007199254740993,"price":12.50}')
  expect(versionValue(read, 0, "lines")).toBe('[{"n":0.10}]')
  expect(versionValue(read, 0, "note")).toBe("as typed")
  expect(versionValue(read, 0, "missing")).toBe("—")
})

test("the scrubber and the panel show one resolved version; a commit the cell no longer lists says so and shows the latest", () => {
  const versions: ListedVersion[] = [version(4, { s: "a" }), version(9, { s: "b" }), version(12, { s: "c" })].map((v, index) => ({ version: v as ListedVersion["version"], index }))
  expect(resolveAsOf([], null)).toBeNull()
  expect(resolveAsOf(versions, null)).toEqual({ chosen: versions[2]!, latest: true, dropped: null })
  expect(resolveAsOf(versions, 9)).toEqual({ chosen: versions[1]!, latest: false, dropped: null })
  expect(resolveAsOf(versions, 12)).toEqual({ chosen: versions[2]!, latest: true, dropped: null })
  expect(resolveAsOf(versions, 3)).toEqual({ chosen: versions[2]!, latest: true, dropped: 3 })
})
