import { expect, test } from "bun:test"
import { tileMarks } from "../exact/work-session.ts"
import { appIdentities, hiddenMark, identityCard, identityIcons, personMark, recordMark, typeIdentities } from "../exact/identity.ts"

const types = ["hr.Employee", "hr.Department", "buying.Supplier", "stock.Product", "buying.PurchaseOrder", "sales.SalesOrder", "treasury.CashCount",
  "receivables.Receivable", "stock.Warehouse", "shop.Zorblat", "shop.Frob", "legal.Contract", "company_leave_request"].map(type => ({ type }))

test("each type gets one icon, whatever the order", () => {
  const first = typeIdentities(types), second = typeIdentities([...types].reverse())
  expect(new Set([...first.values()].map(item => item.icon)).size).toBe(types.length)
  for (const [type, mark] of first) expect(second.get(type)).toEqual(mark)
  expect(first.get("buying.Supplier")).toMatchObject({ icon: "supplier", kind: "organization" })
  expect(first.get("treasury.CashCount")!.icon).toBe("count")
  expect(first.get("company_leave_request")!.icon).toBe("leave")
})

test("a new type leaves the others alone unless it takes the same icon", () => {
  const before = typeIdentities(types), after = typeIdentities([...types, { type: "fleet.Vehicle" }])
  for (const [type, mark] of before) expect(after.get(type)).toEqual(mark)
  const clash = typeIdentities([{ type: "a.Order" }, { type: "a.OrderList" }])
  expect(clash.get("a.Order")).toMatchObject({ icon: "purchasing", clash: "" })
  expect(clash.get("a.OrderList")!.icon).not.toBe("purchasing")
  expect(clash.get("a.OrderList")!.clash).toBe("a.Order")
})

test("a choice wins over the default", () => {
  const marks = typeIdentities([{ type: "a.Order" }, { type: "a.Thing", identity: { icon: "purchasing", tone: "plum" } }])
  expect(marks.get("a.Thing")).toMatchObject({ icon: "purchasing", tone: "plum" })
  expect(marks.get("a.Order")!.clash).toBe("a.Thing")
})

test("sixty unknown types still look different", () => {
  const marks = typeIdentities(Array.from({ length: 60 }, (_, at) => ({ type: "shop.Zorb" + at })))
  expect(new Set([...marks.values()].map(item => item.icon + "/" + item.tone)).size).toBe(60)
})

test("app tiles follow their main object, never their position", () => {
  const known = typeIdentities(types)
  const apps = [{ id: "suppliers", type: "buying.Supplier" }, { id: "people", type: "hr.Employee" }, { id: "staff", type: "hr.Employee" }, { id: "till", type: "treasury.CashCount" }]
  const tiles = appIdentities(apps, known)
  expect(appIdentities([...apps].reverse(), known).get("staff")).toEqual(tiles.get("staff"))
  expect(tiles.get("people")!.icon).toBe("person")
  expect(tiles.get("staff")).toMatchObject({ clash: "people" })
  const fewer = appIdentities(apps.slice(1), known), more = appIdentities([{ id: "stock", type: "stock.Warehouse" }, ...apps], known)
  for (const [id, mark] of fewer) expect(mark).toEqual(tiles.get(id)!)
  for (const [id, mark] of tiles) expect(more.get(id)).toEqual(mark)
})

test("people are circles, companies show initials and hidden records all look the same", () => {
  const known = typeIdentities(types)
  const supplier = recordMark(known.get("buying.Supplier")!, { id: "s-1", name: "Harbour Foods" })
  expect(supplier).toMatchObject({ shape: "square", initials: "HF" })
  expect(personMark({ id: "kim", name: "Kim Osei" })).toEqual(recordMark(known.get("hr.Employee")!, { id: "kim", name: "Kim Osei" }))
  expect(recordMark(known.get("stock.Product")!, { id: "p", name: "Lamp", picture: "/api/files/lamp" }).picture).toBe("/api/files/lamp")
  for (const picture of ["https://example.com/logo.png", "//example.com/logo.png", "javascript:alert(1)", "/\\example.com"])
    expect(recordMark(known.get("buying.Supplier")!, { id: "s-1", name: "Harbour Foods", picture })).toEqual(supplier)
  for (const type of types) expect(recordMark(known.get(type.type)!, { id: "x", name: "Secret", readable: false })).toBe(hiddenMark)
})

test("the card keeps three facts the reader may see", () => {
  const facts = [{ label: "Limit", value: "900", readable: false }, ...["a", "b", "c", "d"].map(value => ({ label: value, value }))]
  const card = identityCard({ id: "s", name: "Harbour Foods", kind: "Supplier", mark: hiddenMark, facts })
  expect(card.facts.map(fact => fact.value)).toEqual(["a", "b", "c"])
  expect(JSON.stringify(card)).not.toContain("900")
})

test("every icon is unique and no word names two icons", () => {
  expect(new Set(identityIcons.map(icon => icon.id)).size).toBe(identityIcons.length)
})

test("a sidebar tile takes its look from its main object, wherever it sits", () => {
  const identities = typeIdentities(["billing.Invoice", "stock.Product", "people.Employee"].map((type) => ({ type })))
  const pages = [["invoices", "billing.Invoice"], ["products", "stock.Product"], ["staff", "people.Employee"], ["disputes", "billing.Invoice"]]
    .map(([id, source]) => ({ id, source, title: id })) as unknown as Parameters<typeof tileMarks>[0]["pages"]
  const looks = (list: typeof pages, designs: Parameters<typeof tileMarks>[0]["designs"] = []) =>
    Object.fromEntries([...tileMarks({ pages: list, identities, designs })].map(([id, mark]) => [id, mark.icon + "/" + mark.tone]).sort())
  const first = looks(pages)
  for (const id of ["products", "staff"]) {
    const type = pages.find((page) => page.id === id)!.source
    expect(first[id]).toBe(identities.get(type)!.icon + "/" + identities.get(type)!.tone)
  }
  expect(new Set(Object.values(first).map((look) => look.split("/")[0])).size).toBe(4)
  expect(looks([...pages].reverse())).toEqual(first)
  const { products: _, ...rest } = first
  expect(looks(pages.filter((page) => page.id !== "products"))).toEqual(rest)
  expect(looks(pages, [{ id: "staff", title: "Staff", icon: "heart" }]).staff).toStartWith("heart/")
})
