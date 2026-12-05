export const humanize = (id: string): string => {
  const last = id.slice(id.lastIndexOf(".") + 1).replace(/([a-z])([A-Z])/g, "$1 $2").replaceAll(/[_-]+/g, " ").trim()
  return last.length === 0 ? id : last.charAt(0).toUpperCase() + last.slice(1).toLowerCase()
}

export const dateTime = (ms: number): string => new Date(ms).toLocaleString("en-US", { dateStyle: "medium", timeStyle: "short" })

export const timeOfDay = (ms: number): string => new Date(ms).toLocaleTimeString("en-US", { hour: "2-digit", minute: "2-digit" })
