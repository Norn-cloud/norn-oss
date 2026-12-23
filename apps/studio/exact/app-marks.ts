import type { AppMark } from "./navigation.ts"

const meanings: readonly (readonly [AppMark, readonly string[]])[] = [
  ["shifts", ["shift", "roster", "rota", "schedul", "attendance", "timesheet"]],
  ["people", ["people", "person", "staff", "team", "employee", "member", "volunteer", "helper", "contact", "personnel", "hr", "hiring", "recruit"]],
  ["plan", ["plan", "plans", "planning", "planner", "season", "budget", "forecast", "calendar", "project", "goal"]],
  ["inventory", ["inventory", "stock", "warehouse", "item", "parts", "asset", "equipment"]],
  ["purchasing", ["purchas", "order", "procure", "buying", "lunch", "shopping"]],
  ["supply", ["supply", "supplies", "supplier", "deliver", "shipment", "shipping", "transport", "logistic"]],
  ["stores", ["store", "shop", "branch", "site", "location", "restaurant"]],
  ["treasury", ["treasury", "cash", "bank", "finance", "expense", "payment", "money", "payroll", "payout"]],
  ["collections", ["collection", "receivable", "invoice", "billing", "debt"]],
  ["approvals", ["approval", "review", "inspection", "quality", "audit"]],
  ["requests", ["request", "leave", "ticket", "claim", "application", "issue"]],
  ["rules", ["rule", "policy", "policies", "compliance", "legal", "contract"]],
  ["history", ["history", "log", "logs", "archive", "journal"]],
  ["dashboards", ["dashboard", "report", "analytic", "metric", "survey"]],
  ["chat", ["chat", "message", "comment", "feedback", "support"]],
  ["connections", ["connection", "integration", "partner"]],
  ["flows", ["flow", "workflow", "automation", "process", "production"]],
]
const spare: readonly AppMark[] = ["app", "flows", "dashboards", "plan", "inventory", "stores", "requests", "connections", "history", "collections", "approvals", "purchasing", "supply", "people", "shifts", "treasury", "rules", "chat"]

export function fittingMark(name: string, used: ReadonlySet<AppMark>): AppMark {
  const words = name.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean)
  const meant = meanings.filter(([, stems]) => words.some(word => stems.some(stem => stem.length < 5 ? word === stem || word === stem + "s" : word.startsWith(stem)))).map(([mark]) => mark)
  return [...meant, ...spare].find(mark => !used.has(mark)) ?? meant[0] ?? "app"
}

export function markedApps<App extends { id: string; label: string; icon: AppMark | ""; space: string }>(apps: readonly App[]): App[] {
  const used = new Map<string, Set<AppMark>>()
  const taken = (space: string) => used.get(space) ?? used.set(space, new Set()).get(space)!
  for (const { icon, space } of apps) if (icon) taken(space).add(icon)
  return apps.map(app => {
    if (app.icon) return app
    const icon = fittingMark(app.label + " " + app.id, taken(app.space))
    taken(app.space).add(icon)
    return { ...app, icon }
  })
}
