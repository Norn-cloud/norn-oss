import { Norn, T, marking } from "@norn/authoring/v2"

export const drive = Norn.domain({
  namespace: "drive",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "drive.review",
})

export const Rename = Norn.object(drive, {
  name: "Rename",
  implements: ["core.Process"],
  properties: {
    item: T.text({ maxBytes: 256 }),
    original: marking("drive.restricted", T.text({ maxBytes: 1024 })),
    revision: T.text({ maxBytes: 512 }),
    requested: T.text({ maxBytes: 128 }),
    requester: T.text({ maxBytes: 128 }),
    reviewer: T.text({ maxBytes: 128 }),
    approval: T.text({ maxBytes: 128 }),
  },
  lifecycle: { states: ["proposed", "approved", "released"], initial: "proposed" },
})

export const WrongStage = Norn.refusal(drive, { code: "wrong_stage", status: "conflict" })
export const WrongRequest = Norn.refusal(drive, { code: "wrong_request", status: "conflict" })
export const WrongReviewer = Norn.refusal(drive, { code: "wrong_reviewer", status: "permission" })

export const propose = Norn.action(drive, {
  id: "propose",
  produces: { change: Rename },
  input: {
    item: Rename.properties.item,
    original: T.text({ maxBytes: 1024 }),
    revision: Rename.properties.revision,
    requested: Rename.properties.requested,
  },
  decide: (ctx) => ({
    write: {
      change: {
        item: ctx.input.item,
        original: ctx.input.original,
        revision: ctx.input.revision,
        requested: ctx.input.requested,
        requester: ctx.actor.id,
        reviewer: "",
        approval: "",
        status: "proposed",
      },
    },
  }),
})

export const approve = Norn.action(drive, {
  id: "approve",
  pins: { change: Rename },
  input: {
    item: Rename.properties.item,
    revision: Rename.properties.revision,
    requested: Rename.properties.requested,
    approval: Rename.properties.approval,
  },
  refusal: [WrongStage, WrongRequest],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.change.status !== "proposed", WrongStage),
      Norn.refuseIf(ctx.input.item !== ctx.change.item, WrongRequest),
      Norn.refuseIf(ctx.input.revision !== ctx.change.revision, WrongRequest),
      Norn.refuseIf(ctx.input.requested !== ctx.change.requested, WrongRequest),
    ],
    write: { change: { reviewer: ctx.actor.id, approval: ctx.input.approval, status: "approved" } },
  }),
})

export const release = Norn.action(drive, {
  id: "release",
  pins: { change: Rename },
  input: {
    approval: Rename.properties.approval,
    item: Rename.properties.item,
    requested: Rename.properties.requested,
    revision: Rename.properties.revision,
  },
  refusal: [WrongStage, WrongRequest, WrongReviewer],
  commands: [{
    connector: "drive",
    operation: "update",
    doctype: "DriveItem",
    name: "input.item",
    fields: { name: "input.requested", revision: "input.revision" },
  }],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.change.status !== "approved", WrongStage),
      Norn.refuseIf(ctx.input.item !== ctx.change.item, WrongRequest),
      Norn.refuseIf(ctx.input.revision !== ctx.change.revision, WrongRequest),
      Norn.refuseIf(ctx.input.requested !== ctx.change.requested, WrongRequest),
      Norn.refuseIf(ctx.input.approval !== ctx.change.approval, WrongRequest),
      Norn.refuseIf(ctx.actor.id !== ctx.change.reviewer, WrongReviewer),
    ],
    write: { change: { status: "released" } },
  }),
})

export const pending = Norn.view(drive, {
  id: "pending",
  from: Rename,
  where: (r) => r.status !== "released",
  select: { item: (r) => r.item, requested: (r) => r.requested, status: (r) => r.status },
  orderBy: [{ column: "item" }],
  limit: { default: 1, max: 1 },
})

export const review = Norn.access(drive, {
  id: "review",
  grants: { drive_requester: [propose], drive_reviewer: [approve, release] },
  reveal: { drive_cleared: ["drive.restricted"] },
  abac: { makerChecker: [{ action: approve, requesterField: "requester" }] },
})
