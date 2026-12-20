import { E, Norn, T } from "@norn/authoring/v2"

export const lab = Norn.domain({ namespace: "lab", version: "1.0.0", scope: ["org","environment"], access: "lab.ops", timezone: "UTC" })
const Slot = T.int({ lo: 1, hi: 10 })
const Rows = T.list(T.record({ group: Slot, pos: Slot }),{ maxLen: 10 })
const threshold = 1
const eligible = threshold === 1
const label = { when: true, value: threshold }
export const Batch = Norn.object(lab,{
  name: "Batch", implements: ["core.Process"],
  properties: { rows: Rows, active: T.bool() },
  invariants: { enabled: row => row.active },
})
export const bad = Norn.refusal(lab,{ code: "inconsistent" })
export const take = Norn.action(lab,{
  id: "take", produces: { batch: Batch },
  input: { rows: Batch.properties.rows, include: T.bool() }, refusal: [bad],
  decide: ctx => {
    const threshold = 2
    const included = ctx.input.include
    return {
      refuse: [Norn.refuseIf(!eligible || !E.agreeBy(ctx.input.rows, ["group"], _item => label), bad)],
      write: { batch: { active: threshold === 2 && included, rows: ctx.input.rows } },
    }
  },
})
export const ops = Norn.access(lab,{ id: "ops", roles: ["clerk"] })
