import * as Schema from "effect/Schema"
import { group, type AuthorizedApp } from "./workspace-navigation.ts"
import { choice, navigation } from "./navigation.ts"
import { readsRight } from "./decide.ts"
import { decodeStrict } from "./studio-schema.ts"
import { readRows } from "./work-session.ts"

const Text = Schema.String
const Pin = Schema.Struct({ id: Text, name: Text, name_ar: Text, icon: Text, tone: Text, pages: Schema.Array(Text) })
const Space = Schema.Struct({ code: Text, name: Text, name_ar: Text, fixed: Schema.Boolean, place: Schema.Int, roles: Schema.Array(Text), pins: Schema.Array(Pin) })
export type SharedSpace = typeof Space.Type

export async function readSpaces(get: (path: string) => Promise<string>, scope: string, type: string, roles: readonly string[]): Promise<SharedSpace[]> {
  const { rows } = await readRows(get, scope, type)
  return rows.map(({ values: { code, name, name_ar, fixed, place, roles, pins } }) => decodeStrict(Space, { code, name, name_ar, fixed, place, roles, pins }))
    .filter(space => space.roles.some(role => roles.includes(role))).sort((a, b) => a.place - b.place || a.code.localeCompare(b.code))
}

export function spaceTiles(spaces: readonly SharedSpace[], apps: readonly (AuthorizedApp & { source: string })[], locale: string) {
  const taken = new Set<string>(), word = (en: string, ar: string) => readsRight(locale) && ar ? ar : en
  return spaces.flatMap(space => space.pins.flatMap(pin => {
    const pages = pin.pages.flatMap(page => apps.filter(app => (app.id === page || app.source === page) && !taken.has(app.id)))
    if (!pages.length) return []
    for (const page of pages) taken.add(page.id)
    const id = "space-" + space.code + "-" + pin.id, label = word(pin.name, pin.name_ar)
    return [{ space: choice(label, pin.icon, pin.tone, label, id), workspace: { id, title: label, home: pages[0]!.id,
      ...navigation(...pages.map(app => group("work-" + app.id, app.title, app.icon, pin.tone, [choice(app.title, app.icon, pin.tone, app.title, app.id)]))) } }]
  }))
}
