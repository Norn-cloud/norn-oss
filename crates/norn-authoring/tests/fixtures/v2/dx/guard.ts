import { Norn, type ObjectId, T } from "@norn/authoring/v2"

export class Till extends Object {}

export const replay = Norn.story({ given: [], when: "open_till" })

export const forged = "T1" as ObjectId<"shop.Till">

export const flag = Norn.rule({ id: "shop.flag", params: {}, output: T.bool(), body: true })
