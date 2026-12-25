export function planStrings(plan: Buffer): string[] {
  const found: string[] = []
  for (let at = 0; at + 4 < plan.length;) {
    const size = plan.readUInt32LE(at), end = at + 4 + size
    let next = at + 4
    if (size > 0 && end <= plan.length) while (next < end && (plan[next]! >= 32 || plan[next] === 10 || plan[next] === 9)) next++
    if (size > 0 && next === end) {
      found.push(plan.toString("utf8", at + 4, end))
      at = end
    } else at++
  }
  return found
}

export function encodePlan(strings: readonly string[]): Buffer {
  return Buffer.concat(strings.flatMap(text => {
    const body = Buffer.from(text), size = Buffer.alloc(4)
    size.writeUInt32LE(body.length)
    return [size, body]
  }))
}
