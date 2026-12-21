import type { DraftInterface, DraftObject, Blueprint } from "../exact/studio-schema.ts"
import { fieldValue, type Form } from "./studio-form.ts"

type Owner = DraftObject | DraftInterface
const text = (value: string) => value.trim()
const validKey = (value: string) => /^[a-z][a-z0-9_]*$/.test(value)
const qualified = (value: string) => /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*\.[A-Z][A-Za-z0-9]*$/.test(value)

export function memberEditor(f: Form, project: Blueprint, owner: Owner, base: string, parts: string[]) {
  const [kind, rawIndex] = parts
  const index = rawIndex === "+" ? -1 : Number(rawIndex)
  const names = owner.fields.map((item) => item.name)
  const links = owner.links.map((item) => item.name)
  const declarations = [...(project.domains ?? [])].flatMap((domain) =>
    domain.objects.map((item) => domain.namespace + "." + item.name),
  )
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
      "Norn assigns a stable sequence using this prefix and reset period.",
    )
    const series = owner.namingSeries
    f.field("prefix", "Prefix", series?.prefix ?? "")
    f.field("pad", "Number width", String(series?.pad ?? ""))
    f.select(
      "reset",
      "Reset period",
      [{ id: "", label: "Not set" }, ...["none", "yearly", "monthly"].map((value) => ({ id: value, label: value }))],
      series?.reset ?? "",
    )
    f.field("property", "Number field", series?.property ?? "", [], "A new name creates a text field automatically.")
    f.action(series ? "save" : "create", series ? "Save series" : "Add numbering series", (values) => {
      const pad = values.pad ? Number(values.pad) : undefined,
        reset = fieldValue(values, "reset") as "" | "none" | "yearly" | "monthly",
        prefix = text(fieldValue(values, "prefix")),
        property = fieldValue(values, "property")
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
    f.field("name", "Relationship name", current?.name ?? "")
    f.select("object", "Target object", [
      { id: "", label: "Enter another type" },
      ...declarations.map((id) => ({ id, label: id })),
    ], current && declarations.includes(current.target) ? current.target : "")
    f.field("target", "Other target", current && !declarations.includes(current.target) ? current.target : "", [],
      "Use a qualified name for types outside this draft.")
    f.select(
      "cardinality",
      "Cardinality",
      ["one", "optional", "many", "oneOrMore"].map((value) => ({ id: value, label: value })),
      current?.cardinality ?? "one",
    )
    f.action(current ? "save" : "create", current ? "Save relationship" : "Add relationship", (values) => {
      const name = text(fieldValue(values, "name")),
        target = fieldValue(values, "object") || text(fieldValue(values, "target")),
        cardinality = fieldValue(values, "cardinality")
      if (!validKey(name) || !qualified(target)) throw Error("Enter a valid relationship name and qualified target.")
      if (
        owner.links.some((item, i) => i !== index && item.name === name) ||
        (links.includes(name) && current?.name !== name)
      )
        throw Error("Relationship names must be unique.")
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
      "Child rows share the owner’s transactional write boundary.",
    )
    f.field("name", "Collection name", current?.name ?? "")
    f.select(
      "of",
      "Child object type",
      [...new Set([...declarations, ...(current ? [current.of] : [])])].map((value) => ({ id: value, label: value })),
      current?.of,
    )
    f.field(
      "max",
      "Maximum rows",
      current?.max === undefined ? "" : String(current.max),
      [],
      "Leave blank when the collection has no declared limit.",
    )
    f.field("rowId", "Row identifier field", current?.rowId ?? "")
    f.field("order", "Ordering field", current?.order ?? "")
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
    f.action(current ? "save" : "create", current ? "Save collection" : "Add collection", (values) => {
      const name = text(fieldValue(values, "name")),
        of = text(fieldValue(values, "of")),
        rawMax = text(fieldValue(values, "max")),
        max = rawMax ? Number(rawMax) : undefined
      if (!validKey(name) || !qualified(of) || (max !== undefined && (!Number.isInteger(max) || max < 1)))
        throw Error("Enter valid collection details and a positive row limit.")
      if (owner.ownedRows.some((item, i) => i !== index && item.name === name))
        throw Error("Collection names must be unique.")
      const value = {
        name,
        of,
        ...(max === undefined ? {} : { max }),
        ...(text(fieldValue(values, "rowId")) ? { rowId: text(fieldValue(values, "rowId")) } : {}),
        ...(text(fieldValue(values, "order")) ? { order: text(fieldValue(values, "order")) } : {}),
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
    const interfaces = (project.domains ?? []).flatMap((domain) =>
      domain.interfaces.map((item) => domain.namespace + "." + item.name))
    f.select("contract", "Interface", [
      { id: "", label: "Enter another interface" },
      ...interfaces.map((id) => ({ id, label: id })),
    ], current && interfaces.includes(current) ? current : "")
    f.field("interface", "Other interface", current && !interfaces.includes(current) ? current : "", [],
      "Use a qualified name for a foundation interface such as core.Process.")
    f.action(current ? "save" : "create", current ? "Save interface" : "Implement interface", (values) => {
      const selected = fieldValue(values, "contract") || fieldValue(values, "interface")
      if (!qualified(selected)) throw Error("Enter a qualified interface name.")
      if (owner.implements.some((name, i) => name === selected && i !== index))
        throw Error("That interface is already implemented.")
      if (current) owner.implements[index] = selected
      else owner.implements.push(selected)
      return { item: base + "/implements/" + (current ? index : owner.implements.length - 1) }
    })
    if (current)
      f.action(
        "remove",
        "Remove interface",
        () => {
          owner.implements.splice(index, 1)
          return { item: base }
        },
        "danger",
      )
  } else f.heading("Member unavailable", "Choose a key, relationship, collection, numbering series or interface to edit.")
}
