import type { Blueprint, DraftDomain, DraftInterface, DraftObject, DraftSetting, DraftType } from "../exact/studio-schema.ts"
import { plainName } from "../exact/model-graph.ts"
import { foundationValues } from "./foundation-values.ts"
import { keyFor, type Form, type Result } from "./studio-form.ts"
import { FormRefusal } from "./studio-form-errors.ts"

type Owner = DraftObject | DraftInterface
const choices = (values: readonly string[]) => values.map((value) => ({ id: value, label: value }))
const optionLabels:Record<string,string> = {
  "additive": "Sum all values",
  "semi_additive": "Sum across some dimensions",
  "non_additive": "Do not sum",
  "refuse": "Reject extra digits",
  "toward_zero": "Round toward zero",
  "half_even": "Round ties to even",
  "half_away_from_zero": "Round ties away from zero",
  "floor": "Round down"
}
const unset = { id: "", label: "Not set" }
const kindLabels:Record<string,string> = {
  "text": "Text",
  "int": "Whole number",
  "bool": "Yes or no",
  "date": "Date",
  "enum": "Choice",
  "decimal": "Decimal number",
  "currency": "Currency",
  "instant": "Date and time",
  "duration": "Duration",
  "option": "Optional value",
  "named": "Named type",
  "list": "List",
  "record": "Group of fields"
}
const kinds = Object.entries(kindLabels).map(([id,label])=>({id,label}))
const scalar = (kind: string): DraftType => {
  if (kind === "text") return { kind, maxBytes: 120 }
  if (kind === "int") return { kind, lo: 0, hi: 100 }
  if (kind === "enum") return { kind, values: ["draft"] }
  if (kind === "decimal")
    return { kind, scale: 2, lo: "0", hi: "100" }
  if (kind === "option") return { kind, inner: { kind: "text", maxBytes: 120 } }
  if (kind === "named") return { kind, name: "core.value", inner: { kind: "text", maxBytes: 120 } }
  if (kind === "list") return { kind, maxLen: 20, inner: { kind: "text", maxBytes: 120 } }
  if (kind === "record") return { kind, members: [] }
  return { kind } as DraftType
}
const int = (v: string, label: string) => {
  const n = Number(v)
  if (!/^-?\d+$/.test(v) || !Number.isSafeInteger(n)) throw Error("Enter a whole number for " + label + ".")
  return n
}
const loc = (base: string, index: number, path: string[]) =>
  base + "/field/" + index + "/type" + (path.length ? "/" + path.join("/") : "")
function at(root: DraftType, path: string[]): DraftType {
  let value = root
  for (let i = 0; i < path.length; i++) {
    const part = path[i]!
    if (part === "inner" && (value.kind === "option" || value.kind === "named" || value.kind === "list")) {
      value = value.inner
      continue
    }
    if (part === "member" && value.kind === "record") {
      const member = value.members[int(path[++i]!, "member index")]
      if (!member) throw Error("The member changed. Reload the draft.")
      value = member.type
      continue
    }
    throw Error("The nested type path changed. Reload the draft.")
  }
  return value
}
function replace(root: DraftType, path: string[], next: DraftType): DraftType {
  if (!path.length) return next
  const [part, ...tail] = path
  if (part === "inner" && (root.kind === "option" || root.kind === "named" || root.kind === "list"))
    return { ...root, inner: replace(root.inner, tail, next) }
  if (part === "member" && root.kind === "record") {
    const index = int(tail.shift()!, "member index")
    return {
      ...root,
      members: root.members.map((member, i) =>
        i === index ? { ...member, type: replace(member.type, tail, next) } : member,
      ),
    }
  }
  return root
}
const parseDecimal = (s: string, label: string) => {
  if (!/^-?(?:0|[1-9]\d*)(?:\.\d+)?$/.test(s)) throw Error("Enter a decimal number for " + label + ".")
  return s
}
function valueKind(type: DraftType): string {
  return type.kind === "option" || type.kind === "named" ? valueKind(type.inner) : type.kind
}
function enumType(type:DraftType):Extract<DraftType,{kind:"enum"}>|undefined {
  if(type.kind==="enum")return type
  if(type.kind==="named"||type.kind==="option")return enumType(type.inner)
  return undefined
}
function currencySources(owner:Owner|undefined, project?:Blueprint) {
  const sources=new Map<string,Set<string>>()
  const objects=new Map((project?.domains ?? []).flatMap(domain =>
    domain.objects.map(object => [domain.namespace+"."+object.name,object] as const)))
  function visit(item:Owner,path:string[],seen:Set<Owner>) {
    if (seen.has(item)) return
    const names=item.fields.filter(f=>["currency","enum"].includes(valueKind(f.type))).map(f=>f.name)
    if (names.length) sources.set(path.join(","),new Set(names))
    seen.add(item)
    for (const link of item.links) {
      const target=objects.get(link.target)
      if (target && (link.cardinality==="one" || link.cardinality==="optional"))
        visit(target,[...path,link.name],seen)
    }
    seen.delete(item)
  }
  if (owner) visit(owner,[],new Set())
  return sources
}
function closedOptions(values: readonly string[], current:string) {
  const items=choices(values)
  if(current&&!values.includes(current))items.unshift({id:current,label:current+" · currently selected"})
  return items
}
function typedValue(type: DraftType, value: string): string | number | boolean {
  if (type.kind === "bool") {
    if (value !== "true" && value !== "false") throw Error("Enter true or false.")
    return value === "true"
  }
  if (type.kind === "int") return int(value, "setting value")
  if (type.kind === "decimal") return parseDecimal(value, "setting value")
  if (type.kind === "enum") {
    if (!type.values.includes(value)) throw Error("Choose one of the declared values.")
    return value
  }
  if (type.kind === "named" || type.kind === "option") return typedValue(type.inner, value)
  return value
}
const defaultValue=(type:DraftType):string|number|boolean=>type.kind==="bool"?false:type.kind==="int"?0:type.kind==="decimal"?"0":type.kind==="enum"?type.values[0]??"":type.kind==="named"||type.kind==="option"?defaultValue(type.inner):""

export function typeEditor(f: Form, domain: DraftDomain, owner: Owner | undefined, base: string, parts: string[], project?: Blueprint, missing: () => Result = () => ({})): void {
  const [section, indexText, sub, ...rest] = parts
  const fields = owner?.fields ?? []
  if (section === "field") {
    if (indexText?.startsWith("+")) {
      const [given = "", required = ""] = indexText.slice(1).split(":")
      const known = given ? fields.findIndex(item => item.name === given) : -1
      const allowed = given && owner && "implements" in owner ? foundationValues(owner.implements, given) : []
      const basic = allowed.length > 100 ? "currency" : allowed.length ? "enum" : /timestamp|instant/.test(required) ? "instant" : /date$/.test(required) ? "date" : /quantity|amount/.test(required) ? "decimal" : "text"
      f.heading(known < 0 ? "New field" : "Change field type", known < 0 ? "Add a typed field to this declaration." : given)
      if (known < 0) f.field("label", "Field name", given && plainName(given))
      f.select("kind", "Field type", kinds, basic)
      if (known < 0) {
        f.field("name", "Permanent ID", given)
        f.permanent("name", "name", "label")
      }
      if (allowed.length && allowed.length <= 100) f.note("Allowed values: " + allowed.map(plainName).join(", ") + ".")
      f.action("add", known < 0 ? "Add field" : "Save type", (v) => {
        const type: DraftType = v.kind === "enum" && allowed.length ? { kind: "enum", values: [...allowed] } : scalar(v.kind!), next: DraftType = required ? { kind: "named", name: required, inner: type } : type
        if (known < 0) {
          const name = v.name!
          if (!name) throw new FormRefusal("Write the field name.", "label")
          if (fields.some(item => item.name === name)) throw new FormRefusal("This name is already in use.", "label")
          fields.push({ name, type: next })
          if (owner && "unique" in owner && v.label && v.label !== plainName(name)) (owner.presentation ??= {})[name] = { label: v.label }
        }
        else fields[known]!.type = next
        return { item: base + "/field/" + (known < 0 ? fields.length - 1 : known), message: known < 0 ? "Field added." : "Saved to your draft.", ...missing() }
      })
      return
    }
    const index = int(indexText ?? "-1", "field index"),
      field = fields[index]
    if (!field) return
    if (sub === "type") return typeForm(f, field, field.name, loc(base, index, []), rest, owner, project)
    f.heading("Field", field.name)
    f.field("name", "Field name", field.name)
    f.note(field.type.kind)
    f.action("type", "Edit type", () => ({ item: loc(base, index, []), readOnly: true }), "quiet")
    const object = owner && "unique" in owner ? owner : undefined
    const actions=[...new Set((project?.domains??[]).flatMap(d=>d.declarations.filter(declaration=>declaration.kind==="action").map(declaration=>declaration.id)))]
    const display = object?.presentation?.[field.name]
    f.field("label", "Display label", display?.label ?? "")
    const flags = [{id:"", label:"Default"}, ...choices(["yes", "no"])]
    for (const key of ["hidden", "technical"] as const) {
      f.select(key, key === "hidden" ? "Hide field" : "Technical field", flags,
        display?.[key] === undefined ? "" : display[key] ? "yes" : "no")
    }
    const names = field.type.kind === "enum" ? field.type.values : []
    for (const [i, name] of names.entries()) {
      const item = display?.values?.[name]
      f.field("label/" + i, "Label · " + name, item?.label ?? "")
      f.select("tone/" + i, "Tone · " + name, [{id:"", label:"Default"},
        ...choices(["neutral","info","positive","warning","critical"])], item?.tone ?? "")
    }
    const labels = new Set((project?.domains ?? []).flatMap(domain => [
      ...domain.declarations.filter(item => item.kind === "marking").map(item => item.id),
      ...domain.objects.flatMap(item => [...item.markings ?? [], ...item.fields.flatMap(f => f.marking ? [f.marking] : [])]),
    ]))
    if (field.marking) labels.add(field.marking)
    f.select("marking", "Information label", [unset, ...choices([...labels]), {id:"__new__",label:"Add label"}], field.marking ?? "")
    f.field("newMarking", "New label", "")
    f.select("collaborative", "Collaborative editing", choices(["no", "yes"]), field.collaborative ? "yes" : "no")
    if (field.collaborative) {
      f.select("driver", "Collaboration driver", [unset, ...choices(["loro", "yrs"])], field.collaborative.driver ?? "")
      f.select("checkpointAction", "Checkpoint action", [{id:"",label:"Not set"},...closedOptions(actions,field.collaborative.checkpointAction??"")], field.collaborative.checkpointAction ?? "")
      f.select("presence", "Show presence", [unset, ...choices(["no", "yes"])], field.collaborative.presence === undefined ? "" : field.collaborative.presence ? "yes" : "no")
    }
    f.action("save", "Save field", (v) => {
      if (owner && "unique" in owner && field.name !== v.name) {
        owner.unique = owner.unique.map((key) => key.map((name) => (name === field.name ? v.name! : name)))
        if (owner.namingSeries?.property === field.name) owner.namingSeries.property = v.name!
      }
      if (object) {
        const next: NonNullable<typeof display> = {}
        if (v.label) next.label = v.label
        for (const key of ["hidden", "technical"] as const) if (v[key]) next[key] = v[key] === "yes"
        const labels: NonNullable<typeof next.values> = Object.create(null)
        for (const [i, name] of names.entries()) {
          const label = v["label/" + i], tone = v["tone/" + i]
          if (tone && !label) throw Error("Enter a label for " + name + " before choosing a tone.")
          if (label) labels[name] = {label, ...(tone ? {tone: tone as typeof labels[string]["tone"]} : {})}
        }
        if (Object.keys(labels).length) next.values = labels
        if (object.presentation) delete object.presentation[field.name]
        if (Object.keys(next).length) (object.presentation ??= {})[v.name!] = next
        else if (object.presentation && !Object.keys(object.presentation).length) delete object.presentation
        if (object.titleProperty === field.name) object.titleProperty = v.name!
        if (object.summaryColumns) object.summaryColumns = object.summaryColumns.map(name => name === field.name ? v.name! : name)
      }
      field.name = v.name!
      if (v.marking === "__new__" && !v.newMarking) throw Error("Enter a label name.")
      field.marking = v.marking === "__new__" ? v.newMarking : v.marking || undefined
      field.collaborative =
        v.collaborative === "yes"
          ? {
              ...(v.driver ? {driver: v.driver as "loro" | "yrs"} : {}),
              ...(v.checkpointAction ? {checkpointAction: v.checkpointAction} : {}),
              ...(v.presence ? {presence: v.presence === "yes"} : {}),
            }
          : undefined
      return { item: base + "/field/" + index, message: "Field saved." }
    })
    f.action(
      "delete",
      "Delete field",
      () => {
        if (owner && "unique" in owner && owner.unique.some((key) => key.includes(field.name)))
          throw Error("Remove this field from its unique keys first.")
        if (object?.presentation) {
          delete object.presentation[field.name]
          if (!Object.keys(object.presentation).length) delete object.presentation
        }
        fields.splice(index, 1)
        return { item: base, message: "Field deleted." }
      },
      "danger",
    )
    return
  }
  if (section === "setting") {
    if (indexText === "+") {
      f.heading("New setting", "Add an effective dated domain setting.")
      f.field("key", "Setting name", "")
      f.select("kind", "Value type", kinds, "text")
      f.field("effectiveFrom", "Effective from", new Date().toISOString().slice(0, 10))
      f.field("effectiveTo", "Effective to", "")
      f.rest("effectiveFrom", "effectiveTo")
      f.action("add", "Add setting", (v) => {
        const type = scalar(v.kind!), value = defaultValue(type), key = keyFor(v.key!, 48)
        if (!v.key!.trim()) throw new FormRefusal("Write the setting name.", "key")
        if (!/^[a-z]/.test(key)) throw new FormRefusal("Start the name with a letter from A to Z, such as Delivery site.", "key")
        domain.settings.push({
          key,
          type,
          value,
          effectiveFrom: v.effectiveFrom!,
          ...(v.effectiveTo ? { effectiveTo: v.effectiveTo } : {}),
        })
        return { item: base + "/setting/" + (domain.settings.length - 1), message: "Setting added." }
      })
      return
    }
    const index = indexText && /^\d+$/.test(indexText) ? Number(indexText) : domain.settings.findIndex(item=>item.key===indexText),
      setting = domain.settings[index] as DraftSetting | undefined
    if (!setting) return
    const typePath = base + "/setting/" + index + "/type"
    if (sub === "type") return typeForm(f, setting, setting.key, typePath, rest, undefined, project)
    f.action("type", "Edit type", () => ({ item: typePath, readOnly: true }), "quiet")
    f.heading("Effective dated setting", setting.key)
    f.field("key", "Setting key", setting.key)
    f.select("kind", "Value type", kinds, setting.type.kind)
    const settingKind=valueKind(setting.type)
    if(settingKind==="bool")f.select("value","Value",choices(["true","false"]),String(setting.value))
    else if(enumType(setting.type))f.select("value","Value",closedOptions(enumType(setting.type)!.values,String(setting.value)),String(setting.value))
    else f.field("value", settingKind==="int"?"Whole number value":settingKind==="decimal"?"Decimal value":"Value", String(setting.value ?? ""))
    f.field("effectiveFrom", "Effective from", setting.effectiveFrom)
    f.field("effectiveTo", "Effective to", setting.effectiveTo ?? "")
    f.action("save", "Save setting", (v) => {
      const type = setting.type.kind === v.kind ? setting.type : scalar(v.kind!)
      setting.key = v.key!
      setting.type = type
      setting.effectiveFrom = v.effectiveFrom!
      setting.effectiveTo = v.effectiveTo || undefined
      setting.value = typedValue(type, v.value!)
      return { item: base + "/setting/" + index, message: "Setting saved." }
    })
    f.action(
      "delete",
      "Delete setting",
      () => {
        domain.settings.splice(index, 1)
        return { item: base, message: "Setting deleted." }
      },
      "danger",
    )
  }
}

function typeForm(f: Form, field: { type: DraftType }, name: string, base: string, path: string[], owner:Owner|undefined, project?:Blueprint) {
  const value = at(field.type, path),
    typePath = base + (path.length ? "/" + path.join("/") : "")
  f.heading("Value type", name)
  f.select("kind", "Field type", kinds, value.kind)
  if (value.kind === "text") f.field("maxBytes", "Maximum bytes", String(value.maxBytes))
  if (value.kind === "int") {
    f.field("lo", "Minimum", String(value.lo))
    f.field("hi", "Maximum", String(value.hi))
  }
  if (value.kind === "enum") f.field("values", "Allowed values", value.values.join("\n"), [], "Each line becomes an allowed value.", true)
  if (value.kind === "decimal") {
    f.field("scale", "Scale", String(value.scale))
    f.field("lo", "Minimum", value.lo)
    f.field("hi", "Maximum", value.hi)
    f.select(
      "rounding",
      "Rounding",
      [unset, ...choices(["refuse", "toward_zero", "half_even", "half_away_from_zero", "floor"]).map(o=>({...o,label:optionLabels[o.id]!}))],
      value.rounding ?? "",
    )
    f.select(
      "additivity",
      "Additivity",
      [unset, ...choices(["additive", "semi_additive", "non_additive"]).map(o=>({...o,label:optionLabels[o.id]!}))],
      value.additivity?.kind ?? "",
    )
    f.select("unitSystem", "Unit system", [{id:"",label:"None"},...choices(["ucum","qudt"])], value.unit?.system ?? "")
    f.field("unitCode", "Unit code", value.unit?.code ?? "")
    const sources=currencySources(owner,project)
    const currentLinks=value.currencySource?.links?.join(",") ?? ""
    const property=value.currencySource?.property ?? ""
    for (const [path,names] of sources)
      for (const id of names) f.panel.terms.push({kind:"currency/"+path,id,flag:false})
    f.select("currencyLinks","Find the currency on",[{id:"",label:"This record"},
      ...closedOptions([...sources.keys()].filter(Boolean),currentLinks).map(o=>({id:o.id,label:o.id.split(",").join(" › ")}))],currentLinks)
    f.select("currencyProperty","Currency field",[{id:"",label:"Not set"},
      ...closedOptions([...new Set([...sources.values()].flatMap(names=>[...names]))],property)],property,
      "Use the currency stored in another field to interpret this amount.")
  }
  if (value.kind === "named") f.field("typeName", "Registry type", value.name)
  if (value.kind === "list") f.field("maxLen", "Maximum items", String(value.maxLen))
  if (value.kind === "option" || value.kind === "named" || value.kind === "list")
    f.action("nested", "Edit nested type", () => ({ item: typePath + "/inner", readOnly: true }), "quiet")
  if (path.length)
    f.action(
      "parent",
      "Parent type",
      () => ({
        item:
          base +
          (path.length > 1 ? "/" + path.slice(0, path.at(-1) === "inner" ? -1 : -2).join("/") : "").replace(/\/$/, ""),
        readOnly: true,
      }),
      "quiet",
    )
  if (value.kind === "record") {
    for (const [memberIndex, member] of value.members.entries()) {
      f.field("memberName/" + memberIndex, "Member name", member.name)
      f.action(
        "member/" + memberIndex,
        "Edit " + member.name,
        () => ({ item: typePath + "/member/" + memberIndex, readOnly: true }),
        "quiet",
      )
      f.action(
        "remove/" + memberIndex,
        "Remove " + member.name,
        () => {
          value.members.splice(memberIndex, 1)
          field.type = replace(field.type, path, value)
          return { item: typePath, message: "Member removed." }
        },
        "danger",
      )
    }
    f.field("newMember", "New member name", "")
    f.action(
      "memberAdd",
      "Add member",
      (v) => {
        const name = v.newMember!.trim()
        if (!name) throw Error("Enter a member name.")
        value.members.push({ name, type: scalar("text") })
        field.type = replace(field.type, path, value)
        return { item: typePath, message: "Member added." }
      },
      "quiet",
    )
  }
  f.action("save", "Save type", (v) => {
    let next = scalar(v.kind!)
    if (next.kind !== value.kind) {
      field.type = replace(field.type, path, next)
      return { item: typePath, message: "Type changed. Review its properties." }
    }
    if (next.kind === "text") next = { ...next, maxBytes: int(v.maxBytes ?? "120", "maximum bytes") }
    else if (next.kind === "int") next = { ...next, lo: int(v.lo ?? "0", "minimum"), hi: int(v.hi ?? "100", "maximum") }
    else if (next.kind === "enum")
      next = {
        ...next,
        values: (v.values ?? "")
          .split("\n")
          .map((x) => x.trim())
          .filter(Boolean),
      }
    else if (next.kind === "decimal") {
      const links = v.currencyLinks ? v.currencyLinks.split(",") : []
      if (owner && v.currencyProperty && !currencySources(owner,project).get(v.currencyLinks ?? "")?.has(v.currencyProperty))
        throw Error("Choose a currency field on the selected record.")
      if (links.length && !v.currencyProperty) throw Error("Choose a currency property for this link path.")
      if (Boolean(v.unitSystem) !== Boolean(v.unitCode)) throw Error("Provide both a unit system and a unit code.")
      const retainEmpty = value.kind === "decimal" && value.currencySource?.links?.length === 0
      next = {
        ...next,
        scale: int(v.scale ?? "2", "scale"),
        lo: parseDecimal(v.lo ?? "0", "minimum"),
        hi: parseDecimal(v.hi ?? "100", "maximum"),
        ...(v.rounding ? { rounding: v.rounding as NonNullable<typeof next.rounding> } : {}),
        ...(v.additivity ? {additivity: {kind:v.additivity as "additive" | "semi_additive" | "non_additive"}} : {}),
        ...(v.unitSystem ? { unit: { system: v.unitSystem as "ucum" | "qudt", code: v.unitCode ?? "" } } : {}),
        ...(v.currencyProperty
          ? {
              currencySource: {
                property: v.currencyProperty,
                ...(links.length || retainEmpty ? {links} : {}),
              },
            }
          : {}),
      }
    } else if (next.kind === "named")
      next = { ...next, name: v.typeName ?? next.name, inner: value.kind === "named" ? value.inner : next.inner }
    else if (next.kind === "list")
      next = {
        ...next,
        maxLen: int(v.maxLen ?? "20", "maximum items"),
        inner: value.kind === "list" ? value.inner : next.inner,
      }
    else if (next.kind === "option") next = { ...next, inner: value.kind === "option" ? value.inner : next.inner }
    else if (next.kind === "record")
      next = {
        ...next,
        members:
          value.kind === "record" ? value.members.map((member, i) => ({ ...member, name: v["memberName/" + i]! })) : [],
      }
    field.type = replace(field.type, path, next)
    if ("value" in field) {
      try { field.value = typedValue(next, String(field.value)) }
      catch { field.value = defaultValue(next) }
    }
    return { item: typePath, message: "Field type saved." }
  })
}
