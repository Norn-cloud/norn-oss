import { isDeepStrictEqual } from "node:util"
import { admitDefinition } from "./screen-admission.ts"

export const panelFacts = {
  groups: [
    { id: "appearance", title: "Appearance", options: [
      { id: "light", label: "Light" }, { id: "dark", label: "Dark" }, { id: "system", label: "System" },
    ] },
    { id: "tint", title: "Sidebar color", options: [
      { id: "auto", label: "Auto" }, { id: "sky", label: "Sky" }, { id: "iris", label: "Iris" },
      { id: "mint", label: "Mint" }, { id: "honey", label: "Honey" },
    ] },
    { id: "language", title: "Language", options: [
      { id: "en", label: "English" }, { id: "ar", label: "العربية" },
    ] },
  ],
} as const

type Facts = typeof panelFacts
type PanelGroup = Facts["groups"][number]

function group(value: unknown, id: PanelGroup["id"]): PanelGroup {
  const values = value as { groups?: PanelGroup[] }
  const matches = values.groups?.filter(item => item.id === id) ?? []
  if (matches.length !== 1) throw Error("Panel group unavailable")
  return matches[0]!
}

function replaceOnce(source: string, before: string, after: string) {
  const index = source.indexOf(before)
  if (index < 0 || source.indexOf(before,index + before.length) >= 0) throw Error("Panel template changed")
  return source.slice(0,index) + after + source.slice(index + before.length)
}

export function renderPanels(contract:string, projection:unknown) {
  if (!isDeepStrictEqual(projection,panelFacts)) throw Error("Panel projection changed")
  const controls = {appearance:"mode", tint:"color", language:"tag"} as const
  for (const id of Object.keys(controls) as PanelGroup["id"][]) {
    const {title,options} = group(projection,id)
    const marker = "@panel." + id
    const values = options.map(option => JSON.stringify(option.id))
    const ordered = id === "language" ? [...options].reverse() : options
    const labels = ordered.map(({id:key,label},i) => {
      const literal = JSON.stringify(label)
      const value = id === "language" ? literal : "t(" + literal + ")"
      return i === ordered.length-1 ? value : controls[id] + " == " + JSON.stringify(key) + " ? " + value
    })
    contract = replaceOnce(contract,JSON.stringify(marker+".title"),JSON.stringify(title))
    contract = replaceOnce(contract,JSON.stringify(marker+".options"),values.join(", "))
    contract = replaceOnce(contract,JSON.stringify(marker+".label"),"(" + labels.join(" : ") + ")")
  }
  if (contract.includes("@panel.")) throw Error("Unknown panel slot")
  return contract
}

export function admitPanels(dir:string) {
  const result = admitDefinition(dir,"panels","studio","configure_panels","Panels",panelFacts)
  if (!isDeepStrictEqual(result.facts,panelFacts)) throw Error("Panel admission changed")
  return {...result,projection:result.facts}
}
