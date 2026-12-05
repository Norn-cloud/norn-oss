import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const TaxonomyTerm = Norn.type({
  name: "core.TaxonomyTerm",
  role: "thing",
  title: "Taxonomy term",
  version: "0.1.0",
  description:
    "Domain-neutral runtime-editable classification term keyed by (scheme, code) with an optional acyclic parent link.",
  properties: Schema.Struct({
    id: Schema.String,
    scheme: Schema.String,
    code: Schema.String,
    label: Schema.String,
    active: Schema.Boolean,
    sort_order: Schema.NullOr(Schema.Int),
  }),
  defaults: { active: true },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "scheme_code", properties: ["scheme", "code"] },
  ],
  links: [
    {
      id: "parent",
      description: "Optional enclosing parent term within the taxonomy hierarchy (strictly acyclic).",
      target: "core.TaxonomyTerm",
      cardinality: { to: "one", from: "many" },
      acyclic: true,
    },
  ],
})
