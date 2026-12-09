import { Norn, T } from "@norn/authoring/v2"

export const stock = Norn.domain({
  namespace: "stock",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "stock.floor",
})

export const Bin = Norn.object(stock, {
  name: "Bin",
  implements: ["inventory.Location"],
  properties: {
    on_hand: T.int({ lo: 0, hi: 1000000 }),
    reserved: T.int({ lo: 0, hi: 1000000 }),
    blocked: T.bool(),
  },
  invariants: {
    reserved_within_on_hand: (bin) => bin.reserved <= bin.on_hand,
  },
})

export const BinBlocked = Norn.refusal(stock, { code: "bin_blocked", status: "conflict" })

export const ShortPick = Norn.refusal(stock, { code: "short_pick" })

export const pick = Norn.action(stock, {
  id: "pick",
  pins: { bin: Bin },
  input: { qty: T.int({ lo: 1, hi: 1000 }) },
  refusal: [BinBlocked, ShortPick],
  decide: (ctx) => {
    const free = ctx.bin.on_hand - ctx.bin.reserved
    return {
      refuse: [
        Norn.refuseIf(ctx.bin.blocked === true || !(ctx.bin.on_hand > 0), BinBlocked),
        Norn.refuseIf(ctx.input.qty > free, ShortPick),
      ],
      write: {
        bin: {
          on_hand: ctx.bin.on_hand - ctx.input.qty,
          reserved: ctx.input.qty > ctx.bin.reserved ? 0 : ctx.bin.reserved - ctx.input.qty,
        },
      },
    }
  },
})

export const floor = Norn.access(stock, { id: "floor", roles: ["picker"] })

export const pickLimit = Norn.setting(stock, {
  key: "pick_limit",
  type: T.int({ lo: 1, hi: 1000 }),
  value: 50,
  effectiveFrom: "2026-12-01",
  effectiveTo: "2027-01-01T00:00:00Z",
})

export const onHand = Norn.ledger(stock, { id: "on_hand", on: Bin, quantity: "on_hand", unit: "each" })
