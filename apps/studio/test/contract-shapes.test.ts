import { expect, test } from "bun:test"
import { join } from "node:path"
import { unavailableQueue } from "../exact/work-actions.ts"
import { shown } from "../exact/kept-reads.ts"
import { readContracts } from "../scripts/check-shapes.ts"
import { contractShapes, shapeProblems } from "../scripts/contract-shapes.ts"

const shapes = contractShapes(readContracts(join(import.meta.dir, "..")))

test("an unavailable queue still carries every field its page reads", () => {
  expect(shapeProblems(shapes, "WorkQueue", shown(unavailableQueue(), false, false, 0), "work.contract")).toEqual([])
})

test("a result with a missing or wrong nested field is named", () => {
  const queue = shown(unavailableQueue(), false, false, 0)
  expect(shapeProblems(shapes, "WorkQueue", { ...queue, views: { items: [{ id: "table", label: "Table" }], pills: true } }, "work.contract"))
    .toEqual(["owner", "short", "tone", "icon"].map(key => `WorkQueue.views.items[0].${key} is missing`))
  expect(shapeProblems(shapes, "WorkQueue", { ...queue, size: "8" }, "work.contract")).toEqual(["WorkQueue.size is not number"])
  expect(shapeProblems(shapes, "WorkQueue", { ...queue, lane: "" }, "work.contract")).toEqual(["WorkQueue.lane is not declared"])
})
