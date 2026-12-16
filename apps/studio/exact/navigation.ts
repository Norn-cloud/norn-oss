export const choice = (label: string, icon: string, tone: string, short = label, id = label) =>
  ({ id, label, icon: "symbol:" + icon, tone, short, owner: "" })
export type View = ReturnType<typeof choice>
export type Applet = {
  id: string
  label: string
  icon: string
  tone: string
  pages: [View, ...View[]]
  preview?: { caption: string; values: number[] }
  badge?: string
}

export function navigation(...applets: Applet[]) {
  const ids = new Set<string>()
  const pageIds = new Set<string>()
  const pages: View[] = []
  const pins = applets.map(app => {
    if (ids.has(app.id)) throw Error("Duplicate applet")
    ids.add(app.id)
    const destinations = app.pages.map(page => {
      if (pageIds.has(page.id)) throw Error("Ambiguous page owner")
      pageIds.add(page.id)
      return { ...page, owner: app.id }
    })
    pages.push(...destinations)
    const values = app.preview?.values ?? []
    const maximum = Math.max(1, ...values)
    return { caption: app.preview?.caption ?? "", marks: values.map((value, i) => ({
      id: String(i), height: Math.round(34 * value / maximum),
    })), id: app.id, label: app.label, icon: "symbol:" + app.icon, tone: app.tone,
      home: app.pages[0].id, pages:destinations, pageIds:destinations.map(page => page.id), badge: app.badge ?? "" }
  })
  return { pins, pages }
}
