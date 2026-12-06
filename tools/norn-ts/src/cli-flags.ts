function distance(left: string, right: string): number {
  let previous = Array.from({ length: right.length + 1 }, (_, index) => index)
  for (let i = 0; i < left.length; i++) {
    const next = [i + 1]
    for (let j = 0; j < right.length; j++) {
      next.push(Math.min(next[j]! + 1, previous[j + 1]! + 1, previous[j]! + Number(left[i] !== right[j])))
    }
    previous = next
  }
  return previous[right.length]!
}

export function closestFlag(unknown: string, allowed: readonly string[]): string | undefined {
  const name = unknown.split("=", 1)[0]!
  let best: string | undefined
  let limit = 3
  for (const flag of allowed) {
    const score = distance(name, flag)
    if (score <= limit && (best === undefined || score < limit)) {
      limit = score
      best = flag
    }
  }
  return best
}
