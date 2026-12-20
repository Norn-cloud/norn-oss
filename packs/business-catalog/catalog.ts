import { E, Norn, T } from "@norn/authoring/v2"

export const catalog = Norn.domain({
  namespace: "catalog",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "catalog.editor",
})

export const Classification = Norn.object(catalog, {
  name: "Classification",
  extends: "core.TaxonomyTerm",
  properties: {
    id: T.text({ maxBytes: 64 }),
    scheme: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    active: T.bool(),
    sort_order: T.option(T.int({ lo: -9007199254740991, hi: 9007199254740991 })),
  },
  invariants: {
    identity_present: (category) => E.len(E.trim(category.code)) > 0 && E.len(E.trim(category.scheme)) > 0,
  },
})

export const CatalogEntry = Norn.object(catalog, {
  name: "CatalogEntry",
  extends: "canon.Item",
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    entry_kind: T.enum(["stock", "service", "digital"]),
    unit_code: T.named("ucum.unit_code", T.text({ maxBytes: 32 })),
    currency: T.currency(),
    unit_price: T.decimal({
      scale: 2,
      lo: "0.01",
      hi: "100000.00",
      currencySource: { property: "currency" },
      additivity: { kind: "non_additive" },
    }),
    track_inventory: T.bool(),
  },
  links: { category: T.link(Classification, "one") },
  invariants: {
    inventory_matches_kind: (entry) => entry.track_inventory === (entry.entry_kind === "stock"),
    code_present: (entry) => E.len(E.trim(entry.code)) > 0,
  },
  unique: [["code"]],
  lifecycle: { states: ["draft", "active"], initial: "draft" },
})

export const BlankCode = Norn.refusal(catalog, { code: "blank_code" })
export const InactiveCategory = Norn.refusal(catalog, { code: "inactive_category" })
export const NotDraft = Norn.refusal(catalog, { code: "not_draft", status: "conflict" })

export const createCategory = Norn.action(catalog, {
  id: "create_category",
  produces: { category: Classification },
  refusal: [BlankCode],
  input: {
    id: Classification.properties.id,
    scheme: Classification.properties.scheme,
    code: Classification.properties.code,
    label: Classification.properties.label,
    active: Classification.properties.active,
    sort_order: Classification.properties.sort_order,
  },
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.scheme)) === 0, BlankCode),
    ],
    write: {
      category: {
        id: ctx.input.id,
        scheme: ctx.input.scheme,
        code: ctx.input.code,
        label: ctx.input.label,
        active: ctx.input.active,
        sort_order: ctx.input.sort_order,
      },
    },
  }),
})

export const setCategoryActive = Norn.action(catalog, {
  id: "set_category_active",
  pins: { category: Classification },
  input: { active: Classification.properties.active },
  decide: (ctx) => ({ write: { category: { active: ctx.input.active } } }),
})

export const createEntry = Norn.action(catalog, {
  id: "create_entry",
  pins: { category: Classification },
  produces: { entry: CatalogEntry },
  refusal: [BlankCode, InactiveCategory],
  input: {
    id: CatalogEntry.properties.id,
    code: CatalogEntry.properties.code,
    label: CatalogEntry.properties.label,
    entry_kind: CatalogEntry.properties.entry_kind,
    unit_code: CatalogEntry.properties.unit_code,
    currency: CatalogEntry.properties.currency,
    unit_price: CatalogEntry.properties.unit_price,
  },
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.unit_code)) === 0, BlankCode),
      Norn.refuseIf(!ctx.category.active, InactiveCategory),
    ],
    write: {
      entry: {
        id: ctx.input.id,
        code: ctx.input.code,
        label: ctx.input.label,
        entry_kind: ctx.input.entry_kind,
        unit_code: ctx.input.unit_code,
        currency: ctx.input.currency,
        unit_price: ctx.input.unit_price,
        track_inventory: ctx.input.entry_kind === "stock",
        category: ctx.category,
        status: "draft",
      },
    },
  }),
})

export const activateEntry = Norn.action(catalog, {
  id: "activate_entry",
  pins: { entry: CatalogEntry, category: Classification },
  refusal: [NotDraft, InactiveCategory],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.entry.status !== "draft", NotDraft),
      Norn.refuseIf(!ctx.category.active, InactiveCategory),
    ],
    write: { entry: { status: "active" } },
  }),
})

export const editor = Norn.access(catalog, {
  id: "editor",
  roles: ["catalog_editor"],
  grants: { catalog_editor: [createCategory, setCategoryActive, createEntry, activateEntry] },
})
