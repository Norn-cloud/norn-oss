import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { admitDefinition } from "../scripts/screen-admission.ts"
import { admitPanels, renderPanels } from "../scripts/panel-admission.ts"
import { panelFacts } from "../scripts/panel-admission.ts"

const dir = new URL("../exact", import.meta.url).pathname

test("the native panel object admits the ordered settings groups and returns their Exact composition", () => {
  const admission = admitPanels(dir)
  expect(admission.laws.total).toBe(5)
  expect(admission.laws.byEnforcement.enforced).toBe(5)
  expect(admission.projection).toEqual(panelFacts)
  const contract = renderPanels(readFileSync(new URL("../exact/app.contract", import.meta.url),"utf8"), admission.projection)
  expect(contract).not.toContain("@panel.")
  expect(contract).toContain('for mode in ["light", "dark", "system"] key=mode')
  expect(contract).toContain('for color in ["auto", "sky", "iris", "mint", "honey"] key=color')
  expect(contract).toContain('for tag in ["en", "ar"] key=tag')
  expect(contract).toContain('text (tag == "ar" ? "العربية" : "English")')
  expect(contract).toContain('text t("Sidebar color") font="type.strong"')
  expect(() => renderPanels(contract,{groups:[{id:"appearance",title:"Injected",options:[]}]})).toThrow("Panel projection changed")
})

test("the native ontology refuses missing, duplicated, reordered, and relabeled controls", () => {
  const cases = [
    { groups: panelFacts.groups.slice(1) },
    { groups: [panelFacts.groups[1]!,panelFacts.groups[0]!,panelFacts.groups[2]!] },
    { groups: [panelFacts.groups[0]!,{...panelFacts.groups[1]!,options:panelFacts.groups[1]!.options.slice(1)},panelFacts.groups[2]!] },
    { groups: [panelFacts.groups[0]!,{...panelFacts.groups[1]!,options:[...panelFacts.groups[1]!.options,{id:"auto",label:"Auto"}]},panelFacts.groups[2]!] },
    { groups: [panelFacts.groups[0]!,{...panelFacts.groups[1]!,options:panelFacts.groups[1]!.options.map(option=>option.id==="mint"?{...option,label:"Honey"}:option)},panelFacts.groups[2]!] },
  ]
  for (const facts of cases) expect(() => admitDefinition(dir,"panels","studio","configure_panels","Panels",facts)).toThrow()
})

test("the contract template fails closed if a panel anchor is renamed", () => {
  const source = readFileSync(new URL("../exact/app.contract", import.meta.url),"utf8")
  const changed = source.replace('text t("@panel.appearance.title") font="type.strong"', 'text t("Theme") font="type.strong"')
  expect(() => renderPanels(changed,panelFacts)).toThrow("Panel template changed")
})
