import { readdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { brotliCompressSync, constants } from "node:zlib"

const hashed = /-[A-Za-z0-9_-]{8}\.(?:js|css)$/
const smallest = 10_000

export const packedName = (path: string) => hashed.test(path) ? path + ".br" : ""

export function acceptsBrotli(header: string | null) {
  return (header ?? "").split(",").some(item => {
    const [name, ...rest] = item.split(";").map(part => part.trim().toLowerCase())
    const weight = rest.find(part => part.startsWith("q="))
    return name === "br" && (weight === undefined || Number(weight.slice(2)) > 0)
  })
}

if (import.meta.main) {
  const dist = process.argv[2]
  if (!dist) throw Error("Pass the built client directory")
  const packed = readdirSync(dist).filter(name => hashed.test(name)).flatMap(name => {
    const text = readFileSync(join(dist, name))
    if (text.length < smallest) return []
    const small = brotliCompressSync(text, { params: {
      [constants.BROTLI_PARAM_MODE]: constants.BROTLI_MODE_TEXT, [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY,
      [constants.BROTLI_PARAM_LGWIN]: constants.BROTLI_MAX_WINDOW_BITS, [constants.BROTLI_PARAM_SIZE_HINT]: text.length } })
    writeFileSync(join(dist, packedName(name)), small)
    return [{ name, from: text.length, to: small.length }]
  })
  for (const kind of ["app", "runtime", "style"]) if (!packed.some(item => item.name.startsWith(kind + "-"))) throw Error("Expected a built " + kind + " file")
  for (const { name, from, to } of packed) console.log(name + ": " + from + " B, packed " + to + " B")
}
