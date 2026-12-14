import { E, Norn, T } from "@norn/authoring/v2"

const quantity = T.int({ lo: 0, hi: 9 })
const row = T.record({ amount: quantity, active: T.bool() })
const lines = T.list(row, { maxLen: 2 })

export const build = Norn.rule({
  id: "shop.build_rows",
  params: { count: quantity },
  output: lines,
  body: E.list(lines, [E.record(row, { amount: E.param<number>("count"), active: true })]),
})

export const empty = Norn.rule({
  id: "shop.empty_rows",
  params: {},
  output: lines,
  body: E.list(lines, []),
})
