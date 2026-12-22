import { readContracts } from "./check-shapes.ts"

type Fields = Readonly<Record<string, string>>
export type Shapes = ReadonlyMap<string, readonly { file: string; fields: Fields }[]>

export function contractShapes(files: Readonly<Record<string, string>>): Shapes {
  const shapes = new Map<string, { file: string; fields: Fields }[]>()
  for (const [file, source] of Object.entries(files))
    for (const [, name, body] of source.matchAll(/^shape (\w+)\n((?:  \w+: [^\n]+\n?)+)/gm))
      shapes.set(name!, [...shapes.get(name!) ?? [], { file, fields: Object.fromEntries([...body!.matchAll(/^  (\w+): (\S+)/gm)].map(([, key, type]) => [key!, type!])) }])
  return shapes
}

export function shapeProblems(shapes: Shapes, type: string, value: unknown, file: string, at = type): string[] {
  if (type.endsWith("[]")) return Array.isArray(value)
    ? value.flatMap((item, index) => shapeProblems(shapes, type.slice(0, -2), item, file, `${at}[${index}]`)) : [`${at} is not a list`]
  const plain = ({ string: "string", number: "number", bool: "boolean" } as Record<string, string>)[type]
  if (plain) return typeof value === plain ? [] : [`${at} is not ${type}`]
  const found = shapes.get(type) ?? [], shape = found.find(item => item.file === file) ?? found[0]
  if (!shape) return [`${at} uses unknown shape ${type}`]
  if (!value || typeof value !== "object") return [`${at} is not ${type}`]
  return [...Object.keys(value).filter(key => !Object.hasOwn(shape.fields, key)).map(key => `${at}.${key} is not declared`), ...Object.entries(shape.fields).flatMap(([key, field]) => Object.hasOwn(value, key)
    ? shapeProblems(shapes, field, (value as Record<string, unknown>)[key], shape.file, `${at}.${key}`) : [`${at}.${key} is missing`])]
}

export function assertShape(root: string, type: string, value: unknown, file: string) {
  const problems = shapeProblems(contractShapes(readContracts(root)), type, value, file)
  if (problems.length) throw Error("The page cannot read this result: " + problems.slice(0, 5).join("; "))
}
