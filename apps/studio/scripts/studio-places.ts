import { appMark, spaceKey, tileOf, type AppDesign, type AppProjection, type Blueprint, type SharedPage } from "../exact/blueprint.ts"
import { appMarks, type AppMark } from "../exact/navigation.ts"
import { fittingMark } from "../exact/app-marks.ts"
import type { CompanyPlaces } from "../exact/generated-model.ts"
import { choice, fieldValue, type Form, type Values } from "./studio-form.ts"
import { safeName } from "./studio-project.ts"

export const markLabels: Record<AppMark, string> = {
  access: "Access", app: "Generic", approvals: "Approvals", chat: "Chat", collections: "Collections", connections: "Connections", dashboards: "Dashboards", flows: "Automations", history: "History", inventory: "Inventory", lake: "Data", mapper: "Mapping", ontology: "Model", people: "People", plan: "Planning", purchasing: "Purchasing", releases: "Releases", requests: "Requests", rules: "Rules", shifts: "Shifts", stores: "Stores", supply: "Supply", treasury: "Treasury", work: "Tasks"
}
const shown: readonly AppMark[] = ["app", ...appMarks.filter(mark => mark !== "app")]
const fresh = "+new", fitting = "+fitting"

type Placed = AppDesign | AppProjection | SharedPage
type Tile = { id: string; name: string; space: string; mark: AppMark; company: boolean; pages: Placed[] }
type Places = { project: Blueprint; company?: CompanyPlaces | undefined }

const alone: CompanyPlaces = { spaces: [{ id: "work", label: "Work" }], apps: [] }

export function markOf(project: Blueprint, page: Placed): AppMark {
  return "source" in page ? appMark({ ...page, kind: project.objects.find(object => object.source === page.source)?.kind ?? ("kind" in page ? page.kind : "records") }) : page.mark ?? "app"
}

function pagesOf(project: Blueprint, own?: AppDesign): Placed[] {
  return project.apps.map(app => app.id === own?.id ? own : app).flatMap(app => [app, ...app.surfaces ?? []])
}

function tilesOf({ project, company = alone }: Places, own?: AppDesign) {
  const tiles = new Map<string, Tile>(company.apps.map(app => [app.id, { id: app.id, name: app.label, space: app.space, mark: app.icon || "app", company: true, pages: [] }]))
  for (const page of pagesOf(project, own)) {
    const { id, space } = tileOf(page, company), held = tiles.get(id), mark = markOf(project, page)
    if (!held) tiles.set(id, { id, name: page.space, space, mark, company: false, pages: [page] })
    else {
      held.pages.push(page)
      if (!held.company && held.mark === "app") held.mark = mark
    }
  }
  return tiles
}

export function placeName({ company = alone }: { company?: CompanyPlaces | undefined }, page: Placed) {
  const { id, space } = tileOf(page, company)
  return company.spaces.find(item => item.id === space)!.label + " · " + (company.apps.find(app => app.id === id)?.label ?? page.space)
}

const unread = (ctx: Places, page?: Placed) => !ctx.company && (page?.place !== undefined || page?.app !== undefined)

export function placeFields(f: Form, ctx: Places, page?: Placed, own?: AppDesign, editing = false) {
  whereFields(f, ctx, page, own, editing)()
}

export function whereFields(f: Form, ctx: Places, page?: Placed, own?: AppDesign, editing = false) {
  if (unread(ctx, page)) return () => {}
  const { spaces } = ctx.company ?? alone, tiles = tilesOf(ctx, own), at = page && tileOf(page, ctx.company ?? alone), current = at && tiles.get(at.id)
  const moves = (tile: Tile) => editing && !tile.company && tile === current
  for (const tile of tiles.values()) {
    for (const space of moves(tile) ? spaces : spaces.filter(item => item.id === tile.space)) f.panel.terms.push({ id: tile.id, kind: "app@" + space.id, flag: moves(tile) })
    f.panel.terms.push({ id: tile.id, kind: "mark:" + tile.mark, flag: moves(tile) })
  }
  if (spaces.length > 1) f.select("place", "Space", spaces.map(space => choice(space.id, space.label)), at?.space ?? spaces[0]!.id, editing && current && !current.company ? "Another space moves the app with all its pages." : "")
  if (tiles.size) f.select("app", "App", [...[...tiles.values()].map(tile => choice(tile.id, tile.name)), choice(fresh, "New app")], current?.id ?? fresh)
  return () => {
    f.field("space", "App name", current && moves(current) ? current.name : page && !current ? page.space : "", [], "Optional. Leave it empty to use the page’s name.")
    f.select("mark", "App icon", [...editing ? [] : [choice(fitting, "Automatic")], ...shown.map(mark => choice(mark, markLabels[mark]))], current?.mark ?? (editing && page ? markOf(ctx.project, page) : editing ? "app" : fitting), "Shown on the app’s tile, for all its pages.")
  }
}

export function savePlace(ctx: Places, page: Placed, values: Values, own?: AppDesign) {
  if (unread(ctx, page)) return
  const company = ctx.company ?? alone, tiles = tilesOf(ctx, own), first = company.spaces[0]!.id
  const space = values.place ?? first, asked = fieldValue(values, "mark"), picked = shown.find(mark => mark === asked)
  if (!company.spaces.some(item => item.id === space)) throw Error("Choose one of the company’s spaces.")
  if (!picked && asked !== fitting) throw Error("Choose one of the app icons.")
  const chosen = tiles.get(values.app ?? fresh), moving = !!chosen && !chosen.company && chosen.pages.some(mate => mate.id === page.id)
  if (values.app !== undefined && values.app !== fresh && !chosen || chosen && !moving && chosen.space !== space) throw Error("Choose an app in this space, or choose New app.")
  const typed = () => {
    const name = safeName(fieldValue(values, "space") || page.title.slice(0, 32), "app name", 32)
    if (["studio", "my work"].includes(name.toLowerCase())) throw Error("Choose another app name. “" + name + "” is already used by Norn.")
    return name
  }
  const name = chosen && !moving ? chosen.name : typed()
  const target = chosen && !moving ? chosen : [...tiles.values()].find(tile => tile.space === space && spaceKey(tile.name) === spaceKey(name) && tile !== chosen && tile.pages.some(mate => mate.id !== page.id) || tile.company && tile.space === space && spaceKey(tile.name) === spaceKey(name))
  const mark = target?.mark ?? picked ?? fittingMark(name, new Set([...tiles.values()].filter(tile => tile.space === space && tile !== chosen).map(tile => tile.mark)))
  for (const each of moving ? [page, ...chosen.pages.filter(mate => mate.id !== page.id)] : [page]) {
    if (target?.company) each.app = target.id
    else delete each.app
    if (space !== first) each.place = space
    else if (each.place !== first) delete each.place
    each.space = target?.company ? name.slice(0, 32).trim() : target?.name ?? name
    if (markOf(ctx.project, each) !== mark) each.mark = mark
  }
}
