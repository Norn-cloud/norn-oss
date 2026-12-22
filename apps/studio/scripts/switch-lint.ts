type Line = { depth: number; text: string; at: number }
export type SwitchFinding = { file: string; line: number; reason: string }

const attribute = /^(@media|:[a-z]|[a-z][\w-]*=)/
const owners = ["PillSwitch","SwatchGroup"]
const roles = /\brole="(tablist|tab|radiogroup|radio)"/
const styles = /"(segment\.(active|inset|desktop|compact)|radius\.segment(Track)?|rail\.current)"/

function children(lines: readonly Line[], at: number) {
  const parent = lines[at]!, found: number[] = []
  let level = -1
  for (let next = at+1; next < lines.length && lines[next]!.depth > parent.depth; next++) {
    const { depth } = lines[next]!
    if (level < 0 || depth < level) level = depth
    if (depth === level) found.push(next)
  }
  return found
}

function buttons(lines: readonly Line[], at: number): number[] | undefined {
  const found: number[] = []
  for (const child of children(lines,at)) {
    const { text } = lines[child]!
    if (attribute.test(text)) continue
    if (/^(if|else)\b/.test(text)) {
      const nested = buttons(lines,child)
      if (!nested) return undefined
      found.push(...nested)
    } else if (text.startsWith("button ")) found.push(child)
    else return undefined
  }
  return found
}

function choices(lines: readonly Line[], at: number): number[] {
  return children(lines,at).flatMap(child => {
    const { text } = lines[child]!
    if (text.startsWith("button ")) return [child]
    return text.startsWith("for ") ? (buttons(lines,child) ?? []).flatMap(found => [found,found]) : []
  })
}

function plain(lines: readonly Line[], at: number): boolean {
  return children(lines,at).every(child => {
    const { text } = lines[child]!
    return /^(for|if|else)\b/.test(text) ? plain(lines,child) : attribute.test(text) || /^(text|image)\b/.test(text)
  })
}

function chosen(lines: readonly Line[], at: number): boolean {
  const own = [lines[at]!,...children(lines,at).map(child => lines[child]!).filter(line => attribute.test(line.text))].map(line => line.text).join(" ")
  return /\baria-(pressed|checked|selected)=(\(.*?(==| \? )|!|[a-z]\w*\.(active|selected)\b)/.test(own) || /\baria-current=\(/.test(own) && /\bbox-shadow=\(/.test(own)
}

function listed(lines: readonly Line[], at: number): boolean {
  for (let index = at, depth = Infinity; index >= 0 && depth > 0; index--) {
    const line = lines[index]!
    if (line.depth >= depth) continue
    depth = line.depth
    if (/\brole="radiogroup"/.test(line.text)) return line.text.startsWith("column ")
  }
  return false
}

export function handBuiltSwitches(file: string, source: string): SwitchFinding[] {
  const lines = source.split("\n").flatMap((raw,index): Line[] => raw.trim() ? [{depth:raw.length-raw.trimStart().length,text:raw.trim(),at:index+1}] : [])
  const found: SwitchFinding[] = []
  let owner = ""
  for (const [index,line] of lines.entries()) {
    if (line.depth === 0) owner = /^(?:component|style)\s+(\w+)/.exec(line.text)?.[1] ?? ""
    if (owners.includes(owner)) continue
    const role = roles.exec(line.text)
    if (role && !listed(lines,index)) found.push({file,line:line.at,reason:`role="${role[1]}" belongs to PillSwitch`})
    if (line.text.startsWith("button ") && /"segment\.active"|"rail\.current"/.test(line.text) && styles.test(line.text) && /\bPillOption\b|segment/.test(line.text))
      found.push({file,line:line.at,reason:"a raised segment belongs to PillSwitch"})
    if (/^style\s/.test(line.text) && !["PillTrack","PillOption"].includes(owner) && lines.slice(index+1,index+12).some(next => next.depth > 0 && /"radius\.segment(Track)?"/.test(next.text)))
      found.push({file,line:line.at,reason:"segment corners belong to PillSwitch"})
    if (!/^row\b/.test(line.text)) continue
    const pressed = choices(lines,index).filter(child => chosen(lines,child) && plain(lines,child))
    if (pressed.length > 1) found.push({file,line:line.at,reason:"a row of buttons that picks one value belongs to PillSwitch"})
  }
  return found
}
