import { expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import { handBuiltSwitches } from "../scripts/switch-lint.ts"

const root = join(import.meta.dir,"../exact")
const refused = (source: string) => handBuiltSwitches("sample.contract",source).length > 0

test("every choose-one control in Studio is the shared pill switch", () => {
  const found = readdirSync(root).filter(file => file.endsWith(".contract")).flatMap(file => handBuiltSwitches(file,readFileSync(join(root,file),"utf8")))
  expect(found).toEqual([])
})

test("a hand-built switch is refused in each form Studio used to draw", () => {
  expect(refused(`component Tabs
  view
    row role="tablist"
      for tab in tabs key=tab.id
        button role="tab" aria-selected=(tab.id == page) press=pick(tab.id)
          text tab.label`)).toBe(true)
  expect(refused(`component Filter
  view
    row gap=4
      button press=pick("a") aria-pressed=(filter == "a")
        text "A"
      button press=pick("b") aria-pressed=(filter == "b")
        text "B"`)).toBe(true)
  expect(refused(`component Views
  view
    row gap=4
      for view in views key=view.id
        button press=pick(view.id)
          aria-pressed=(view.id == chosen)
          text view.label`)).toBe(true)
  expect(refused(`component Apps
  view
    row gap=2
      for page in pages key=page.id
        button press=pick(page.id) aria-current=(page.id == section ? "page" : "false")
          box-shadow=(page.id == section ? "shadow.control" : "none")
          text page.label`)).toBe(true)
  expect(refused(`style Track
  padding="segment.inset" border-radius="radius.segmentTrack"`)).toBe(true)
})

test("toggles, navigation lists and described lists are not switches", () => {
  expect(refused(`component Toggle
  view
    row
      text "Alerts"
      button press=flip aria-pressed=(alerts == "on")
        text "On"`)).toBe(false)
  expect(refused(`component Rail
  view
    column
      for page in pages key=page.id
        button press=pick(page.id) aria-current=(page.id == section ? "page" : "false")
          text page.label`)).toBe(false)
  expect(refused(`component Kinds
  view
    column role="radiogroup"
      for kind in kinds key=kind.id
        button role="radio" aria-checked=(kind.id == chosen)
          text kind.name
          text kind.help`)).toBe(false)
})
