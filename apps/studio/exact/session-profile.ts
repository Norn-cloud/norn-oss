const methods = ["password","magic_link","oauth"] as const

export function sessionBinding(profile:Record<string,unknown>) {
  if (!Object.hasOwn(profile,"sessionBinding")) return undefined
  const binding = profile.sessionBinding
  if (typeof binding === "object" && binding && Object.keys(binding).length === 2 && "revision" in binding && "authMethod" in binding) {
    const {revision} = binding
    const authMethod = methods.find(method => method === binding.authMethod)
    if (typeof revision === "string" && /^[a-f0-9]{64}$/.test(revision) && authMethod) return {revision,authMethod}
  }
  throw Error("Invalid account session revision")
}

export function memberDuties(profile:unknown, requested:readonly string[]) {
  if (!requested.length || typeof profile !== "object" || !profile || !Object.hasOwn(profile,"memberDuties") || !("memberDuties" in profile)) return []
  const held:unknown = profile.memberDuties
  if (!Array.isArray(held) || held.length > 64) throw Error("Invalid membership duties")
  const duties = Array.from(held,(duty:unknown) => {
    if (typeof duty !== "string") throw Error("Invalid membership duties")
    return duty
  })
  if (new Set(duties).size !== duties.length || duties.some(duty => !requested.includes(duty)))
    throw Error("Unexpected membership duties")
  return duties.sort()
}
