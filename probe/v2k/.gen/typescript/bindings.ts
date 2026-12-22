export type ArgumentType = "text" | "number" | "boolean" | "unknown"
export type Surface = "preview" | "web" | "native"
export type BindingEffect = "read" | "action" | "local"
export type HostBinding = {
  id:string
  name:string
  effect:BindingEffect
  arity:number
  min_arity:number
  arguments:ArgumentType[]
  surfaces:Surface[]
}

export type HostBindingProjection = readonly HostBinding[]

function validValue(value:unknown, type:ArgumentType) {
  if (type === "unknown") return true
  if (type === "text") return typeof value === "string"
  if (type === "number") return typeof value === "number" && Number.isFinite(value)
  return typeof value === "boolean"
}

export function assertHostBinding(
  projection:HostBindingProjection,
  name:string,
  args:readonly unknown[],
  previewMode:boolean,
  host:"web"|"native",
) {
  if (!Array.isArray(projection) || !Array.isArray(args)) throw Error("Invalid Norn host binding")
  const surface:Surface = previewMode ? "preview" : host
  const matches = projection.filter(binding => binding.name === name && binding.arity === args.length &&
    binding.min_arity <= args.length && binding.surfaces.includes(surface))
  if (matches.length !== 1) throw Error("Norn denied host binding")
  const match = matches[0]!
  if (match.arguments.length !== args.length || !args.every((value,i)=>validValue(value,match.arguments[i]!)))
    throw Error("Norn denied host binding")
  return match
}
