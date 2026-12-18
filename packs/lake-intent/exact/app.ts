export const grants = "net.fetch http://127.0.0.1:8793"
export async function answer(name: string, args: readonly unknown[]) {
  if (name === "hint") {
    const text = String(args[0]).toLowerCase().trim().slice(-750)
    const records = args[1] as { phrase: string; title: string }[]
    if (text.length < 3) return { label: "", completion: "" }
    const matches = records.flatMap((r) => {
      if ((" " + text + " ").includes(" " + r.phrase + " ")) return [{ label: r.title, completion: "" }]
      for (let i = Math.max(0, text.length - r.phrase.length); i <= text.length - 3; i++) {
        if (i > 0 && text.charAt(i - 1) !== " ") continue
        const end = text.slice(i)
        if (r.phrase.startsWith(end)) return [{ label: r.title, completion: r.phrase.slice(end.length) }]
      }
      return []
    })
    const best = matches[0]
    if (!best || matches.some((v) => v.label !== best.label)) return { label: "", completion: "" }
    return best
  }
  if (name !== "desk" && name !== "change") throw Error("Unknown request")
  return fetch("http://127.0.0.1:8793/" + name, {
    method: "POST",
    headers: { "content-type": "application/json" },
    redirect: "error",
    body: JSON.stringify(name === "desk" ? [args[0]] : args),
  }).then(async (response) => {
    if (!response.ok) throw Error("Unavailable")
    return await response.json()
  })
}
