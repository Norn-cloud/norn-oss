import { Array as Arr } from "effect"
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
  return Arr.reduce(allowed, { flag: undefined as string | undefined, score: 4 }, (best, flag) => {
    const score = distance(name, flag)
    return score < best.score ? { flag, score } : best
  }).flag
}

export function flagOption(args: readonly string[], name: string): string | undefined {
  const index = args.indexOf(name)
  const value = index < 0 ? undefined : args[index + 1]
  return value === undefined || value.startsWith("--") ? undefined : value
}
