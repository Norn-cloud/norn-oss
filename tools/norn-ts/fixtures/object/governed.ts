import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { defineTrait } from "@norn/traits"
import { Money } from "@norn/units"

const Pii = Norn.marking("demo.pii")
const Audited = defineTrait("demo.Audited", {
  version: "1.0.0",
  fields: { createdBy: Norn.string() },
})
const Anchor = Norn.interfaceType({
  name: "demo.Anchor",
  title: "Anchor",
  version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String }),
})
const Parent = Norn.object("demo.Parent", {
  title: "Parent",
  version: "1.0.0",
  fields: { id: Norn.string() },
})
const Target = Norn.type({
  name: "demo.Target",
  title: "Target",
  version: "1.0.0",
  fields: {
    id: Norn.string(),
    amount: Money.marked(Pii).additive().default(0),
    currency: Norn.string(),
  },
  identity: ["id"],
})
const Child = Norn.object("demo.Child", {
  title: "Child",
  version: "1.0.0",
  extends: Parent,
  implements: [Anchor, Audited],
  consumption: "affine",
  immutable: true,
  protected: ["createdBy"],
  immutableAfterCreate: ["code"],
  origins: { createdBy: "caller" },
  identity: [{ name: "code_once", properties: ["code"] }],
  links: [
    {
      id: "target",
      target: Target,
      cardinality: { to: "one", from: "many", required: true },
      acyclic: true,
    },
  ],
  fields: {
    id: Norn.string(),
    code: Norn.string(),
    createdBy: Norn.string(),
    status: Schema.Literals(["draft", "done"]),
    reviewer: Norn.string().optional(),
  },
  states: {
    property: "status",
    initial: ["draft"],
    terminal: ["done"],
    transitions: [{ id: "finish", from: ["draft"], to: "done" }],
  },
  actions: {
    open: Norn.create({
      input: Schema.Struct({
        id: Schema.String,
        code: Schema.String,
        createdBy: Schema.String,
        status: Schema.Literals(["draft", "done"]),
        targetId: Schema.String,
      }),
      fromCaller: ["createdBy"],
      preconditions: [ctx => ctx.input.code !== ""],
      createLinks: [{ link: "target", targetType: Target, targetIdField: "targetId" }],
    }),
    finish: Norn.transition({
      lifecycle: "status",
      transition: "finish",
      setFields: { reviewer: "input.reviewer" },
      input: Schema.Struct({ id: Schema.String, reviewer: Schema.String }),
      fromCaller: ["reviewer"],
      independentOf: ["createdBy"],
    }),
  },
})
const Sub = Norn.object("demo.Sub", {
  title: "Sub",
  version: "1.0.0",
  extends: Parent,
})

export { Anchor, Parent, Target, Child, Sub }
