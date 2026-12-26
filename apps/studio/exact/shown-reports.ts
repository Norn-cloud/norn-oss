const shown = new Map<string, { until: number; text: string }>()
const shownFor = 120_000
let epoch = 0

export function hideReports() {
  epoch++
  shown.clear()
}

export function reportKeeper() {
  const started = epoch
  return (key: string, text: string) => {
    if (started !== epoch) throw Error("Session changed")
    shown.set(key, { until: Date.now() + shownFor, text })
  }
}

export function shownReport(key: string) {
  for (const [held, { until }] of shown) if (until <= Date.now()) shown.delete(held)
  return shown.get(key)
}
