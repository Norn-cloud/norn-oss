import { E, Norn, T } from "@norn/authoring/v2"

export const reserved = Norn.law({ id: "shop.reserved", params: { slice: T.bool() }, holds: E.bool(true) })
export const dotted = Norn.law({ id: "shop.dotted", params: { "bad.path": T.bool() }, holds: E.bool(true) })
export const digit = Norn.law({ id: "shop.digit", params: { "1st": T.bool() }, holds: E.bool(true) })
