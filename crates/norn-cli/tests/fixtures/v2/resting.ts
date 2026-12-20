import { Norn, T } from "@norn/authoring/v2"

export const device = Norn.domain({
  namespace: "device", version: "1.0.0", scope: ["org", "environment"], access: "device.desk", timezone: "UTC",
})
export const Switch = Norn.object(device, {
  name: "Switch", implements: ["core.Process"],
  properties: { owner: T.text({ maxBytes: 256 }) },
  lifecycle: { states: ["active", "locked"], initial: "active", endings: { active: "resting" } },
})
export const Err = Norn.refusal(device, { code: "refused" })
export const lock = Norn.action(device, {
  id: "lock", pins: { item: Switch }, refusal: [Err],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.item.status !== "active", Err)],
    write: { item: { status: "locked" } },
  }),
})
export const unlock = Norn.action(device, {
  id: "unlock", pins: { item: Switch }, refusal: [Err],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.item.status !== "locked", Err), Norn.refuseIf(ctx.actor.id === ctx.item.owner, Err)],
    write: { item: { status: "active" } },
  }),
})
export const desk = Norn.access(device, { id: "desk", roles: ["operator"] })
