import { readFileSync } from "node:fs"
import { join } from "node:path"
import { admitDefinition, hash } from "./screen-admission.ts"

export function admitSegments(dir: string, theme = readFileSync(join(dir,"app.forma"),"utf8")) {
  const values = new Map<string, number>()
  for (const line of theme.split("\n")) {
    const match = /^\s*([\w.]+):\s*length\s*=\s*(\d+)px\s*$/.exec(line)
    if (!match) continue
    if (values.has(match[1]!)) throw Error("Duplicate length token")
    values.set(match[1]!, Number(match[2]))
  }
  function px(name: string) {
    const value = values.get(name)
    if (value === undefined) throw Error("Expected an integer px token for " + name)
    return value
  }
  return admitDefinition(dir,"controls","studio","configure_segments","SegmentStyle",{
    outer:px("radius.segmentTrack"), inner:px("radius.segment"), inset:px("segment.inset"),
    desktop:px("segment.desktop"), compact:px("segment.compact"),
  })
}

export function measureControl(group: Element) {
  const prefix = group.getAttribute("data-testid") + "-"
  const buttons = Array.from(group.querySelectorAll("button"))
  const active = buttons.filter(el => el.matches('[aria-selected="true"],[aria-checked="true"]'))
  const rects = buttons.map(button => button.getBoundingClientRect())
  const groupStyle = getComputedStyle(group)
  const target = active[0]
  if (!target || !target.getAttribute("data-testid")?.startsWith(prefix)) throw Error("Missing selected control")
  const px = (value:string) => Number(value.replace(/px$/, ""))
  return {
    selected:target.getAttribute("data-testid")!.slice(prefix.length),
    role:target.getAttribute("role"), selected_count:active.length, targets:buttons.length,
    reachable:rects.filter((r,i) => buttons[i]!.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)) && !buttons[i]!.disabled).length,
    rows:new Set(rects.map(r => r.y)).size, viewport:window.innerWidth, min_height:Math.floor(Math.min(...rects.map(r => r.height))),
    outer:px(groupStyle.borderTopLeftRadius), inner:px(getComputedStyle(target).borderTopLeftRadius), inset:px(groupStyle.paddingTop),
  }
}

export function admitInteraction(dir: string, observation: ReturnType<typeof measureControl> & {
  purpose:"choice"|"panel"; requested:string; displayed:string; subject:string; displayed_subject:string; before:string; after:string
}) {
  return admitDefinition(dir,"controls","studio","observe_control","ControlObservation",{
    ...observation, before:hash(observation.before), after:hash(observation.after),
  })
}
