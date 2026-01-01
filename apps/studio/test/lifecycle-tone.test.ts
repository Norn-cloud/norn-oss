import { expect, test } from "bun:test"
import type { Concept, Field } from "../src/lib/catalog.ts"
import { stateWord, toneOf } from "../src/lib/lifecycle-tone.ts"

const LIFECYCLE = { property: "status", initial: ["draft"], endings: [{ state: "open", outcome: "resting" }, { state: "closed", outcome: "completed" }, { state: "cancelled", outcome: "cancelled" }] } as unknown as Concept["lifecycles"][number]

test("a state's dot follows what its lifecycle declares, and its word is its label", () => {
  expect(toneOf(LIFECYCLE, "open")).toBe("live")
  expect(toneOf(LIFECYCLE, "closed")).toBe("quiet")
  expect(toneOf(LIFECYCLE, "cancelled")).toBe("bad")
  expect(toneOf(LIFECYCLE, "draft")).toBe("quiet")
  expect(toneOf(LIFECYCLE, "in_review")).toBe("held")
  expect(toneOf(undefined, undefined)).toBe("accent")
  const status = { id: "status", type: "enum", optional: false, decimal: undefined, scalar: { kind: "enum", values: ["in_review"] }, valueLabels: new Map([["in_review", "Being checked"]]) } as Field
  const concept = { name: "x.Site", title: "Site", fields: [status], lifecycles: [LIFECYCLE] } as unknown as Concept
  expect(stateWord(concept, LIFECYCLE, "in_review")).toBe("Being checked")
  expect(stateWord(concept, LIFECYCLE, "open")).toBe("open")
})
