type Scope = ReadonlyMap<string,unknown>
type Expression = (scope:Scope)=>Promise<unknown>
type Invoke = (path:string,input:unknown)=>Promise<unknown>

function invalid():never { throw Error("Unsupported or oversized program") }

export function bounded(value:unknown, bytes = 65536) {
  let remaining = bytes
  const json = JSON.stringify(value,(key,v) => {
    remaining -= 1 + key.length + (typeof v === "string" ? v.length : 0)
    if (remaining < 0 || v === undefined || (typeof v === "number" && !Number.isFinite(v))) invalid()
    return v
  })
  if (new TextEncoder().encode(json).length > bytes) invalid()
  return json
}

function number(value:unknown) {
  return typeof value === "number" && Number.isFinite(value) ? value : invalid()
}

function combine(op:string,a:unknown,b:unknown) {
  switch (op) {
    case "===": return a === b
    case "!==": return a !== b
    case "+": return number(a) + number(b)
    case "-": return number(a) - number(b)
    case "*": return number(a) * number(b)
    case "/": return number(a) / number(b)
    case "%": return number(a) % number(b)
    case "<": return number(a) < number(b)
    case ">": return number(a) > number(b)
    case "<=": return number(a) <= number(b)
    case ">=": return number(a) >= number(b)
    default: return invalid()
  }
}

const precedence = ["||","&&","=== !==","< > <= >=","+ -","* / %"].map(group=>group.split(" "))

export function program(code:string, invoke:Invoke, check:()=>void) {
  if (!code || code.length > 8192) invalid()
  const token = /\s+|[A-Za-z_$][\w$]*|\d+(?:\.\d+)?|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|===|!==|=>|&&|\|\||<=|>=|[.()[\]{},:;!=+*/%<>-]/gy
  const tokens:string[] = []
  for (let at=0; at<code.length;) {
    const next = token.exec(code)?.[0]
    if (!next || tokens.length >= 1024) invalid()
    if (next.trim()) tokens.push(next)
    at = token.lastIndex
  }
  let index = 0, depth = 0, budget = 100000
  function tick(cost=1) {
    check()
    if ((budget -= cost) < 0) invalid()
  }
  const peek = () => tokens[index] ?? ""
  const take = () => tokens[index++] ?? invalid()
  function eat(t:string) {
    if (peek() !== t) return false
    index++
    return true
  }
  function need(t:string) { if (!eat(t)) invalid() }
  function name() {
    const key = take()
    return /^[A-Za-z_$]/.test(key) && !["constructor","prototype","__proto__"].includes(key) ? key : invalid()
  }
  function sequence<T>(end:string,read:()=>T) {
    const entries:T[] = []
    if (!eat(end)) {
      do { entries.push(read()) } while (eat(","))
      need(end)
    }
    return entries
  }
  function method(source:Expression,op:string):Expression {
    if (op === "slice") {
      const args = sequence(")",()=>expression())
      if (args.length > 2) invalid()
      return async scope => {
        const rows = await source(scope)
        if (!Array.isArray(rows)) invalid()
        tick(rows.length)
        const indices:number[] = []
        for (const arg of args) indices.push(number(await arg(scope)))
        return rows.slice(...indices)
      }
    }
    if (!["filter","map","reduce","find"].includes(op)) invalid()
    const params = eat("(") ? sequence(")",name) : [name()]
    if (params.length !== (op === "reduce" ? 2 : 1)) invalid()
    need("=>")
    const body = expression()
    const start = op === "reduce" ? (need(","),expression()) : undefined
    need(")")
    return async scope => {
      const rows = await source(scope)
      if (!Array.isArray(rows)) invalid()
      tick(rows.length)
      let total = await start?.(scope)
      const out:unknown[] = []
      for (const row of rows) {
        const env = new Map(scope)
        env.set(params[0]!,start ? total : row)
        if (start) env.set(params[1]!,row)
        const value = await body(env)
        if (op === "find" && value) return row
        if (op === "filter" && value) out.push(row)
        if (op === "map") out.push(value)
        if (start) total = value
      }
      return start ? total : op === "find" ? null : out
    }
  }
  function variable(key:string):Expression {
    return async scope => scope.has(key) ? scope.get(key) : invalid()
  }
  function primary():Expression {
    if (eat("await")) {
      need("tools")
      need(".")
      let path = "tools."+name()
      if (eat(".")) path += "."+name()
      need("(")
      const input = eat(")") ? undefined : expression()
      if (input) need(")")
      return async scope => invoke(path,input ? await input(scope) : {})
    }
    if (eat("(")) {
      const inner = expression()
      need(")")
      return inner
    }
    if (eat("!")) {
      const inner = expression(6)
      return async scope => !await inner(scope)
    }
    if (eat("[")) {
      const args = sequence("]",()=>expression())
      return async scope => {
        const result = []
        for (const arg of args) result.push(await arg(scope))
        return result
      }
    }
    if (eat("{")) {
      const entries = sequence("}",()=>{
        const key = name()
        return {key,value:eat(":") ? expression() : variable(key)}
      })
      return async scope => {
        const row:Record<string,unknown> = Object.create(null)
        for (const {key,value} of entries) row[key] = await value(scope)
        return row
      }
    }
    if (/^["'\d]/.test(peek()) || ["true","false","null"].includes(peek())) {
      const raw = take()
      const v:unknown = JSON.parse(raw.startsWith("'") ?
        '"' + raw.slice(1,-1).replace(/\\.|"/g,m=>m==="\\'" ? "'" : m==='"' ? '\\"' : m) + '"' : raw)
      return async () => v
    }
    return variable(name())
  }
  function expression(min=0):Expression {
    if (++depth > 48) invalid()
    let left = primary()
    while (peek() === "." || peek() === "[") {
      const source = left
      const bracket = eat("[")
      const key = bracket ? take() : (need("."),name())
      if (bracket && (!/^\d+$/.test(key) || !eat("]"))) invalid()
      left = eat("(") ? method(source,key) : async scope => {
        const value = await source(scope)
        if (typeof value !== "object" || !value || !Object.hasOwn(value,key)) invalid()
        return (value as Record<string,unknown>)[key]
      }
    }
    for (;;) {
      const rank = precedence.findIndex(group=>group.includes(peek()))
      if (rank < min) break
      const op = take(), a = left, b = expression(rank+1)
      left = async scope => {
        const value = await a(scope)
        if (op === "&&") return value && b(scope)
        if (op === "||") return value || b(scope)
        return combine(op,value,await b(scope))
      }
    }
    depth--
    return async scope => { tick(); return left(scope) }
  }
  const steps:{key?:string; value:Expression}[] = []
  while (!eat("return")) {
    if (eat("const")) {
      const key = name()
      need("=")
      steps.push({key,value:expression()})
    } else {
      if (peek() !== "await") invalid()
      steps.push({value:expression()})
    }
    eat(";")
  }
  const result = expression()
  eat(";")
  if (peek()) invalid()
  return async () => {
    const scope = new Map<string,unknown>()
    for (const {key,value} of steps) {
      const item = await value(scope)
      if (key) scope.set(key,item)
    }
    return result(scope)
  }
}
