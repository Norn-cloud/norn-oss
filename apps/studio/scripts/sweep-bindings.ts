import { readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { lintLocale, type LocalePolicy, type TextBinding, type UiPolicy } from "./check-ui-lint.ts"

const studio = join(import.meta.dir,"..")

export function textBindings(directory:string) {
  const policy = JSON.parse(readFileSync(join(studio,"ui-policy.json"),"utf8")) as UiPolicy & {locale:LocalePolicy}
  return lintLocale({...policy,contracts:directory,
    locale:{...policy.locale,messages:join(studio,policy.locale.messages),typescript:[]}},studio).bindings
}

export function markText(source:string,bindings:TextBinding[]) {
  const lines = source.split("\n")
  for (const {kind,file,component,line,literals} of bindings) {
    lines[line-1] += " data-sweep-text="+JSON.stringify([kind,file,component,line].join(":"))
    if (literals.length) lines[line-1] += " data-sweep-literals="+JSON.stringify(literals.join("|"))
  }
  return lines.join("\n")
}

if (import.meta.main) {
  const app = JSON.parse(readFileSync("app.json","utf8"))
  app.data = [...new Set([...(app.data ?? []),"sweep-text","sweep-literals"])]
  writeFileSync("app.json",JSON.stringify(app))
  const files = Map.groupBy(textBindings(process.cwd()),item => item.file)
  for (const [file,bindings] of files) {
    if (file.endsWith(".test.contract")) continue
    writeFileSync(file,markText(readFileSync(file,"utf8"),bindings))
  }
}
