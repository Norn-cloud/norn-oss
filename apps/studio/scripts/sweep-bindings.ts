import assert from "node:assert/strict"
import { readFileSync, readdirSync, writeFileSync } from "node:fs"

function expression(line:string) {
  let quote = "", depth = 0
  for (let i=0;i<line.length;i++) {
    const ch = line[i]!
    if (quote) {
      if (ch === "\\") i++
      else if (ch === quote) quote = ""
    } else if (ch === '"' || ch === "`") quote = ch
    else if ("([{".includes(ch)) depth++
    else if (")]}".includes(ch)) depth--
    else if (/\s/.test(ch) && depth === 0) return line.slice(0,i)
  }
  if (quote || depth) throw Error("Incomplete text binding "+line)
  return line
}

function origin(value:string):string {
  if (/^"(?:[^"\\]|\\.)*"$/.test(value)) return "literal"
  if (/^t\(/.test(value)) return "key"
  if (!value.startsWith("(") || !value.endsWith(")")) return "data"
  let depth = 0, quote = "", start = -1, nested = 0
  for (let i=1;i<value.length-1;i++) {
    const ch = value[i]!
    if (quote) {
      if (ch === "\\") i++
      else if (ch === quote) quote = ""
    } else if (ch === '"' || ch === "`") quote = ch
    else if ("([{".includes(ch)) depth++
    else if (")]}".includes(ch)) depth--
    else if (!depth && ch === "?") {
      if (start < 0) start = i
      else nested++
    } else if (!depth && ch === ":" && start >= 0 && nested-- === 0) {
      const yes = origin("("+value.slice(start+1,i).trim()+")")
      const no = origin("("+value.slice(i+1,-1).trim()+")")
      return yes === no ? yes : yes === "data" || no === "data" ? "data" : "literal"
    }
  }
  return origin(value.slice(1,-1).trim())
}

export function markText(file:string,source:string) {
  let component = ""
  let languageDepth = Infinity
  return source.split("\n").map((line,i) => {
    if (/^\S/.test(line)) component = /^component\s+(\w+)/.exec(line)?.[1] ?? ""
    const depth = line.search(/\S/)
    if (depth >= 0 && depth <= languageDepth) languageDepth = Infinity
    if (/^\s*button\b.*\bpress=(?:useLanguage|language)\(/.test(line)) languageDepth = depth
    const text = /^\s+text\s+(.+)$/.exec(line)?.[1]
    if (!component || !text || /^\w+=/.test(text)) return line
    const kind = depth > languageDepth ? "identifier" : origin(expression(text))
    return line+' data-sweep-text="'+kind+':'+file+':'+component+':'+(i+1)+'"'
  }).join("\n")
}

if (import.meta.main) {
  assert.equal(origin(expression('field.name font="type.row"')),"data")
  assert.equal(origin(expression('t("Open file") color="ink.primary"')),"key")
  assert.equal(origin(expression('(busy ? "Working" : empty ? t("Start") : "Retry")')),"literal")
  assert.equal(origin(expression('(busy ? t("Working") : session.name)')),"data")
  const app = JSON.parse(readFileSync("app.json","utf8"))
  app.data = [...new Set([...(app.data ?? []),"sweep-text"])]
  writeFileSync("app.json",JSON.stringify(app))
  for (const file of readdirSync(".").filter(f => f.endsWith(".contract") && !f.endsWith(".test.contract"))) {
    const source = readFileSync(file,"utf8")
    const marked = markText(file,source)
    if (marked !== source) writeFileSync(file,marked)
  }
}
