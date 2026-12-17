import { expect, test } from "bun:test"
import { checkSheet, examples, sample } from "../exact/samples.ts"

test("oversized mapping cells stay editable and preserve other sample changes", () => {
  const values: string[] = examples[0]!.rows.flat()
  values[0] = "x".repeat(257)
  values[1] = "edited-other-cell"
  const held = checkSheet("Time entries",[0,1,2,4],values)
  expect(held.values).toEqual(values)
  expect(held.rows[0]!.cells[0]!.value).toBe("x".repeat(257))
  expect(held.rows[0]!.cells[1]!.value).toBe("edited-other-cell")
  expect(held.fields[0]!.held).toBe(1)
  expect(held.failed).toBeGreaterThan(0)

  values[0] = "Recovered"
  const recovered = checkSheet("Time entries",[0,1,2,4],values)
  expect(recovered.values).toEqual(values)
  expect(recovered.failed).toBe(0)
})

test("sample values enforce the limit as a held result instead of rejecting the draft", () => {
  expect(sample("a".repeat(256),0,"MS").valid).toBe(true)
  expect(sample("a".repeat(257),0,"MS").valid).toBe(false)
})
