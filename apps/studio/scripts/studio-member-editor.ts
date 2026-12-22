import { installedObjects } from "./studio-declarations.ts"
import type { DraftInterface, DraftObject, Blueprint } from "../exact/studio-schema.ts"
import { domainTitle, objectTitle } from "../exact/model-graph.ts"
import { choice, fieldValue, keyFor, type Form, type Result } from "./studio-form.ts"
import { FormRefusal } from "./studio-form-errors.ts"
import { kindName } from "./studio-refusal.ts"

type Owner = DraftObject | DraftInterface
const text = (value: string) => value.trim()
const validKey = (value: string) => /^[a-z][a-z0-9_]*$/.test(value)
function namedKey(value: string) {
  if (!value) throw new FormRefusal("Write a name.", "name")
  const key = validKey(value) ? value : keyFor(value, 48)
  if (validKey(key)) return key
  throw new FormRefusal("Start the name with a letter from A to Z, such as Delivery site.", "name")
}
const qualified = (value: string) => /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*\.[A-Z][A-Za-z0-9]*$/.test(value)
export const simpleKinds = ["core.Process","core.Exchange","core.Conversion"]
const foundationInterfaces = ["canon.Catalog","canon.ItemizedDocument","canon.LineItem","canon.Settlement","canon.StockValuation","core.Agent","core.AgentRole","core.BalancedConversion","core.Change","core.Claim","core.Commitment","core.Conversion","core.DualityExchange","core.EconomicEvent","core.Evidence","core.Exchange","core.Hold","core.HoldableResource","core.LedgerEffect","core.Measure","core.Observation","core.Occurrence","core.Principal","core.Process","core.Resource","core.ReversibleEvent","core.TimeInterval","core.ValuedEvent","core.ValuedLedgerEffect","core.analytics.RestatementEvidence","data.Activity","data.Dataset","data.DatasetSnapshot","data.Derivation","data.Observation","data.QualityFinding","identity.Directory","location.GeoLocated","norn.SourceDocument","norn.SourceEvidence","source.Synced"]

export const kindOptions = (project: Blueprint, current: readonly string[] = []) =>
  [...new Set([...simpleKinds,...foundationInterfaces,...(project.domains ?? []).flatMap(domain => domain.interfaces.map(item => domain.namespace + "." + item.name)),...current])].map(id => choice(id, kindName(id)))

export function memberEditor(f: Form, project: Blueprint, owner: Owner, base: string, parts: string[], missing: () => Result) {
  const [kind, rawIndex] = parts
  const index = rawIndex!.startsWith("+") ? -1 : Number(rawIndex)
  const names = owner.fields.map((item) => item.name)
  const links = owner.links.map((item) => item.name)
  const declared = (project.domains ?? []).flatMap((domain) => domain.objects.map((item) =>
    ({ id: domain.namespace + "." + item.name, title: objectTitle(item), domain: domainTitle(domain) })))
  const linkable = [...declared, ...installedObjects(project).filter((item) => !declared.some((known) => known.id === item.name))
    .map((item) => ({ id: item.name, title: objectTitle(item), domain: "Installed" }))]
  const objectChoices = (chosen?: string, from = declared) => {
    const known = from.map((item) => choice(item.id, from.some((other) => other.id !== item.id && other.title === item.title) ? item.title + " · " + item.domain : item.title))
    return chosen && !from.some((item) => item.id === chosen) ? [...known, choice(chosen)] : known
  }
  if (kind === "key" && "unique" in owner) {
    const key = rawIndex === "+" ? undefined : owner.unique[index]
    f.heading(
      key ? "Unique key" : "Add unique key",
      "Select one or more fields. Every selected field must identify a record within its scope.",
    )
    if (!names.length && !key) {
      f.note("Add a property before defining a key.")
      return
    }
    if (key) {
      key.forEach((value, i) =>
        f.select(
          "member/" + i,
          i === 0 ? "Key field" : "Additional key field",
          [...new Set([...names, value])].map((name) => ({ id: name, label: name })),
          value,
        ),
      )
      if (key.length > 1)
        f.action(
          "shorten",
          "Remove last field",
          () => {
            key.pop()
            return { item: base + "/key/" + index }
          },
          "quiet",
        )
      f.action("save", "Save key", (values) => {
        const next = key.map((_, i) => fieldValue(values, "member/" + i))
        if (new Set(next).size !== next.length) throw Error("Choose each key field once.")
        owner.unique[index] = next
        return { item: base + "/key/" + index }
      })
      f.action(
        "member",
        "Add key field",
        (values) => {
          const next = key.map((_, i) => fieldValue(values, "member/" + i))
          const available = names.find((name) => !next.includes(name))
          if (!available) throw Error("Every property is already part of this key.")
          next.push(available)
          owner.unique[index] = next
          return { item: base + "/key/" + index }
        },
        "quiet",
      )
      f.action(
        "remove",
        "Remove key",
        () => {
          owner.unique.splice(index, 1)
          return { item: base }
        },
        "danger",
      )
    } else {
      f.select(
        "field",
        "Key field",
        names.map((value) => ({ id: value, label: value })),
      )
      f.action("create", "Add unique key", (values) => {
        const selected = fieldValue(values, "field")
        if (owner.unique.some((item) => item.length === 1 && item[0] === selected))
          throw Error("That unique key already exists.")
        owner.unique.push([selected])
        return { item: base + "/key/" + (owner.unique.length - 1) }
      })
    }
  } else if (kind === "series" && "unique" in owner) {
    f.heading(
      owner.namingSeries ? "Numbering series" : "Add numbering series",
      "Number each new record in order, for example INV-0001.",
    )
    const series = owner.namingSeries
    f.field("prefix", "Prefix", series?.prefix ?? "")
    f.field("pad", "Number width", String(series?.pad ?? ""))
    f.select(
      "reset",
      "Reset period",
      [{ id: "", label: "Not set" }, {id:"none",label:"Never"},{id:"yearly",label:"Every year"},{id:"monthly",label:"Every month"}],
      series?.reset ?? "",
    )
    const numberFields=new Set(owner.fields.filter(f=>f.type.kind==="text").map(f=>f.name))
    if (series?.property) numberFields.add(series.property)
    f.select("property","Number field",[{id:"",label:"Automatic"},...[...numberFields].map(name=>({id:name,label:name})),{id:"__new__",label:"Create a text field"}],series?.property ?? "","Store each number in a text field. Automatic uses the standard number field.")
    f.field("newProperty", "New number field name", "")
    if (!series) f.rest("pad", "property", "newProperty")
    f.action(series ? "save" : "create", series ? "Save series" : "Add numbering series", (values) => {
      const pad = values.pad ? Number(values.pad) : undefined,
        reset = fieldValue(values, "reset") as "" | "none" | "yearly" | "monthly",
        prefix = text(fieldValue(values, "prefix")),
        selected = fieldValue(values, "property"),
        property = selected === "__new__" ? text(fieldValue(values, "newProperty")) : selected
      if (selected === "__new__" && !property) throw Error("Enter a name for the new number field.")
      if (
        (property && !validKey(property)) ||
        new TextEncoder().encode(prefix).length > 32 ||
        /[{}]/.test(prefix) ||
        (pad !== undefined && (!Number.isInteger(pad) || pad < 1 || pad > 18))
      )
        throw Error("Use a literal prefix up to 32 bytes and a number width from 1 to 18.")
      owner.namingSeries = { prefix, ...(pad !== undefined ? {pad} : {}), ...(reset ? {reset} : {}), ...(property ? {property} : {}) }
      return { item: base + "/series/0" }
    })
    if (series)
      f.action(
        "remove",
        "Remove numbering series",
        () => {
          delete owner.namingSeries
          return { item: base }
        },
        "danger",
      )
  } else if (kind === "link") {
    const current = index < 0 ? undefined : owner.links[index]
    f.heading(
      current ? "Relationship" : "Add relationship",
      "Links point to a qualified object type and set the permitted number of targets.",
    )
    f.field("name", "Relationship name", current?.name ?? rawIndex!.slice(1))
    f.select("target", "Target object", objectChoices(current?.target, linkable), current?.target)
    f.select(
      "cardinality",
      "How many records can be linked",
      [{id:"one",label:"Exactly one"},{id:"optional",label:"Zero or one"},{id:"many",label:"Any number"},{id:"oneOrMore",label:"One or more"}],
      current?.cardinality ?? "one",
    )
    f.action(current ? "save" : "create", current ? "Save relationship" : "Add relationship", (values) => {
      const name = namedKey(text(fieldValue(values, "name"))),
        target = fieldValue(values, "target"),
        cardinality = fieldValue(values, "cardinality")
      if (!qualified(target)) throw new FormRefusal("Choose what this links to.", "target")
      if (
        owner.links.some((item, i) => i !== index && item.name === name) ||
        (links.includes(name) && current?.name !== name)
      )
        throw new FormRefusal("This name is already in use.", "name")
      const value = { name, target, cardinality: cardinality as "one" | "optional" | "many" | "oneOrMore" }
      if (current) owner.links[index] = value
      else owner.links.push(value)
      return { item: base + "/link/" + (current ? index : owner.links.length - 1) }
    })
    if (current)
      f.action(
        "remove",
        "Remove relationship",
        () => {
          owner.links.splice(index, 1)
          return { item: base }
        },
        "danger",
      )
  } else if (kind === "owned" && "ownedRows" in owner) {
    const current = index < 0 ? undefined : owner.ownedRows[index]
    f.heading(
      current ? "Owned collection" : "Add owned collection",
      "Rows that belong to one record and are saved with it.",
    )
    f.field("name", "Collection name", current?.name ?? "")
    f.select(
      "of",
      "What each row is",
      objectChoices(current?.of),
      current?.of,
    )
    f.field(
      "max",
      "Maximum rows",
      current?.max === undefined ? "" : String(current.max),
      [],
      "Leave blank when the collection has no declared limit.",
    )
    const children=new Map((project.domains ?? []).flatMap(domain=>domain.objects.map(item=>
      [domain.namespace+"."+item.name,item.fields.map(field=>field.name)] as const)))
    for (const [name,fields] of children) for (const id of fields)
      f.panel.terms.push({kind:"child/"+name,id,flag:false})
    const childFields=[...new Set([...children.values()].flat())]
    f.select("rowId", "Row identifier field", [{id:"",label:"Not set"},...childFields.map(name=>({id:name,label:name}))], current?.rowId ?? "", "The child field used to identify each row.")
    f.select("order", "Ordering field", [{id:"",label:"Not set"},...childFields.map(name=>({id:name,label:name}))], current?.order ?? "", "The child field used to keep rows in order.")
    f.select(
      "cascade",
      "Delete child rows with owner",
      [
        { id: "", label: "Not set" },
        { id: "yes", label: "Yes" },
        { id: "no", label: "No" },
      ],
      current?.cascade === undefined ? "" : current.cascade ? "yes" : "no",
    )
    if (!current) f.rest("max", "rowId", "order", "cascade")
    f.action(current ? "save" : "create", current ? "Save collection" : "Add collection", (values) => {
      const name = namedKey(text(fieldValue(values, "name"))),
        of = text(fieldValue(values, "of")),
        rawMax = text(fieldValue(values, "max")),
        max = rawMax ? Number(rawMax) : undefined
      if ([values.order,values.rowId].some(key=>key && !children.get(of)?.includes(key)))
        throw Error("Choose fields from the selected child object.")
      if (!qualified(of)) throw new FormRefusal("Choose what this collection holds.", "of")
      if (max !== undefined && (!Number.isInteger(max) || max < 1)) throw new FormRefusal("Enter a whole number of 1 or more, or leave it empty.", "max")
      if (owner.ownedRows.some((item, i) => i !== index && item.name === name))
        throw new FormRefusal("This name is already in use.", "name")
      const value = {
        name,
        of,
        ...(max === undefined ? {} : { max }),
        ...(fieldValue(values, "rowId") ? { rowId: fieldValue(values, "rowId") } : {}),
        ...(fieldValue(values, "order") ? { order: fieldValue(values, "order") } : {}),
        ...(values.cascade ? {cascade: values.cascade === "yes"} : {}),
      }
      if (current) owner.ownedRows[index] = value
      else owner.ownedRows.push(value)
      return { item: base + "/owned/" + (current ? index : owner.ownedRows.length - 1) }
    })
    if (current)
      f.action(
        "remove",
        "Remove collection",
        () => {
          owner.ownedRows.splice(index, 1)
          return { item: base }
        },
        "danger",
      )
  } else if (kind === "implements" && "unique" in owner) {
    const current = owner.implements[index]
    f.heading(
      current ? "Implemented interface" : "Implement interface",
      "Objects inherit the required properties and links declared by each interface.",
    )
    f.select("interface", "Interface", [choice("", "Choose an interface"), ...kindOptions(project, current ? [current] : [])], current, "Foundation interfaces supply shared contracts. Draft interfaces supply contracts authored in this workspace.")
    f.action(current ? "save" : "create", current ? "Save interface" : "Implement interface", (values) => {
      const selected = fieldValue(values, "interface")
      if (!qualified(selected)) throw new FormRefusal("Choose an interface.", "interface")
      if (owner.implements.some((name, i) => name === selected && i !== index))
        throw Error("That interface is already implemented.")
      if (current) owner.implements[index] = selected
      else owner.implements.push(selected)
      return { item: base + "/implements/" + (current ? index : owner.implements.length - 1), ...missing() }
    })
    if (current)
      f.action(
        "remove",
        "Remove interface",
        () => {
          if (owner.implements.length === 1) throw Error("Every object needs a kind. Choose a different one instead of removing it.")
          owner.implements.splice(index, 1)
          return { item: base }
        },
        "danger",
      )
  } else f.heading("Member unavailable", "Choose a key, relationship, collection, numbering series or interface to edit.")
}
