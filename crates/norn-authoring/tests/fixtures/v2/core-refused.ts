import { E, Norn, T } from "@norn/authoring/v2"

export const badBool = Norn.law({ id: "shop.invalid_bool", params: {}, holds: E.bool(1) })
export const badInt = Norn.rule({ id: "shop.invalid_int", params: {}, output: T.bool(), body: E.int(true) })
export const badPath = Norn.law({
  id: "shop.invalid_path",
  params: {},
  slice: { row: { objectType: "shop.Order", key: "trigger" } },
  holds: E.exists("row", "amount.invalid"),
})
export const badRelease = Norn.law({
  id: "shop.constant",
  params: {},
  holds: Norn.declassify(E.eq(1, 1), "shop.price", "audit"),
})
export const badType = Norn.law({ id: "shop.invalid_result", params: {}, holds: E.int(1) })
