import type { Command, WorkAdapter } from "./work-items.ts"

import { ViewLayoutSchema, ViewPageSchema, type ViewPage, WorkPageSchema, boundCommandSchema, type WorkPage, type WorkScope, type WorkDestination } from "./studio-boundary.ts"
import { decodeStrict } from "./studio-schema.ts"
export type { WorkPage, WorkScope, WorkDestination, WorkBinding } from "./studio-boundary.ts"

export const pageTitleBytes = 256

export function workQueue(size: number) {
  if (!Number.isInteger(size) || size < 1 || size > 24) throw Error("Invalid queue size")
  return { kind: "queue", size } as const
}

export function interaction(action: string, scope: WorkScope, after: WorkDestination) {
  if (!/^[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$/.test(action) ||
      !["record","setup","import"].includes(scope) || !["record","queue"].includes(after) ||
      (scope !== "record" && after !== "queue")) throw Error("Invalid work action")
  return { kind: "interaction", action, scope, after } as const
}

type PageOwner=Pick<WorkAdapter,"id"|"namespace">

function validateIdentity(page: Omit<WorkPage,"definition"> | Omit<ViewPage,"definition">, expected: PageOwner) {
  if (page.id !== expected.id || !/^[a-z][a-z0-9-]{0,39}$/.test(page.id) ||
      !page.title.trim() || new TextEncoder().encode(page.title).length > pageTitleBytes ||
      /[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(page.title) ||
      !page.source.startsWith(expected.namespace + ".") || !/^[a-zA-Z][a-zA-Z0-9_]*$/.test(page.source.slice(expected.namespace.length+1)))
    throw Error("Invalid app page")
  if (page.widgets?.some(widget => !widget.view.startsWith(expected.namespace+".")))
    throw Error("Widget outside the installed domain")
}

export function validateViewLayout(raw: unknown, expected: PageOwner) {
  const page=decodeStrict(ViewLayoutSchema,raw)
  validateIdentity(page,expected)
  return page
}

export function validateViewPage(raw: unknown, expected?: PageOwner): ViewPage {
  const page=decodeStrict(ViewPageSchema,raw)
  if (!/^[a-z][a-z0-9_]{0,63}\.[A-Z][A-Za-z0-9_]{0,63}$/.test(page.source)) throw Error("Invalid report source")
  validateIdentity(page,expected ?? {id:page.id,namespace:page.source.split(".")[0]!})
  return page
}

export function validatePage(raw: unknown, adapter: WorkAdapter): WorkPage {
  const page=decodeStrict(WorkPageSchema,raw)
  validateIdentity(page,adapter)
  const actions = new Set<string>()
  for (const binding of page.bindings) {
    interaction(binding.action, binding.scope, binding.after)
    if (!adapter.actions.includes(binding.action) || actions.has(binding.action) ||
        !binding.roles.every(r => adapter.roles.includes(r)) ||
        new Set(binding.ids).size !== binding.ids.length ||
        new Set(binding.inputs.map(i => i.name)).size !== binding.inputs.length)
      throw Error("Unregistered action binding")
    actions.add(binding.action)
  }
  return page
}

export function bindCommand(page: WorkPage, scope: WorkScope, command: Command) {
  const binding = page.bindings.find(b => b.action === command.action && (b.scope === scope ||
    (scope === "import" && b.scope === "setup" && b.action.endsWith(".create") && page.source.endsWith(".Record"))))
  if (!binding) throw Error("Unknown action or target")
  try { decodeStrict(boundCommandSchema(binding),command) }
  catch { throw Error("The action targets or inputs do not match the admitted page.") }
  return binding
}
