import { Norn } from "@norn/authoring"
import { now } from "../support/bad.ts"
import "../support/bad.ts"

let count = 0
export const badNum = -1e400
export const refNow = now
export const fnHandle = Norn.fn<{ readonly x: number }, { readonly y: number }>({
  id: "demo.fn",
  version: "1",
})
