import { Norn, T } from "@norn/authoring/v2"

export const shop = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org"], access: "shop.desk" })

export const desk = Norn.access(shop, { id: "desk", roles: ["clerk"] })

export const Line = Norn.object(shop, { name: "Line", implements: ["shop.Line"], properties: { row_id: T.text({ maxBytes: 64 }), position: T.int({ lo: 1, hi: 10 }) } })

export const TooMany = Norn.object(shop, { name: "TooMany", implements: ["shop.Doc"], properties: { memo: T.bool() }, ownedRows: { lines: { of: Line, max: 20 } } })

export const BadPrefix = Norn.object(shop, { name: "BadPrefix", implements: ["shop.Doc"], properties: { memo: T.bool() }, namingSeries: { prefix: "{X}", reset: "daily" } })

export const NumberClash = Norn.object(shop, { name: "NumberClash", implements: ["shop.Doc"], properties: { number: T.int({ lo: 0, hi: 9 }) }, namingSeries: { prefix: "N-" } })

export const Doc = Norn.object(shop, { name: "Doc", implements: ["shop.Doc"], properties: { memo: T.bool() }, ownedRows: { lines: { of: Line, max: 10 } } })

export const fill = Norn.action(shop, { id: "fill", pins: { doc: Doc }, ownedRows: { doc: { rows: "lines" } }, decide: (ctx) => ({}) })

export const Detail = Norn.object(shop, {
  name: "Detail", implements: ["shop.Line"],
  properties: { row_id: T.text({ maxBytes: 64 }), position: T.int({ lo: 1, hi: 10 }) },
  links: { document: T.link("shop.Detachable", "one") },
})
export const Detachable = Norn.object(shop, { name: "Detachable", implements: ["shop.Doc"], properties: { memo: T.bool() }, ownedRows: { lines: { of: Detail, max: 10, cascade: false } } })
export const WrongOwner = Norn.object(shop, { name: "WrongOwner", implements: ["shop.Doc"], properties: { memo: T.bool() }, ownedRows: { lines: { of: Detail, max: 10 } } })

export const bad = Norn.domain({ namespace: "bad", version: "1.0.0", scope: ["org", "galaxy"], access: "bad.none" })
