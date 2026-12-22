import { copyFileSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { appMarks } from "../exact/navigation.ts"

const assets = process.argv[2]
if (!assets) throw Error("Pass an Exact asset directory")
const root = join(import.meta.dir, "..")
const drawn = join(root, "exact/tile-marks")
if (readdirSync(drawn).sort().join() !== appMarks.map(name => name + ".svg").sort().join()) throw Error("exact/tile-marks and the app icon names in navigation.ts differ")
for (const name of appMarks) copyFileSync(join(drawn, name + ".svg"), join(assets, `app-${name}.svg`))
const lucide = join(root, "node_modules/lucide-static")
const theme = readFileSync(join(root, "exact/app.forma"), "utf8")
const names = new Set(Array.from(theme.matchAll(/icon\(svg "lucide-([a-z0-9-]+)\.svg"\)/g), match => match[1]!))
if (!names.size) throw Error("No Lucide marks declared")
const symbols = readFileSync(join(lucide, "font/lucide.symbol.svg"), "utf8")
const outline = /<symbol viewBox="0 0 24 24" id="icon-([a-z0-9-]+)"><path d="([MLC0-9 .,]+)" stroke="none" (?:fill-rule="evenodd" fill="black"|fill="black" fill-rule="evenodd")><\/path><\/symbol>/g
for (const [, name, path] of symbols.matchAll(outline)) {
  if (!names.delete(name!)) continue
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="${path}" fill-rule="evenodd"/></svg>\n`
  writeFileSync(join(assets, `lucide-${name}.svg`), svg)
}
if (names.size) throw Error(`Missing Lucide outlines: ${[...names].join(", ")}`)
copyFileSync(join(lucide, "LICENSE"), join(assets, "lucide-LICENSE.txt"))
