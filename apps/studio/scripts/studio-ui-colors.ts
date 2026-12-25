export type ColorUse = { index: number, literal: string, key: string }

const HEX = /(?<![\w&/])(?:#|%23)(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{3,4})(?![\w-])/gi
const FUNCTION = /(?<![\w-])(?:rgba?|hsla?|hwb|oklch|oklab|lch|lab|color)\([^()]*\)?/gi
const byte = (value: number) => Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, "0")

function hexKey(literal: string) {
  const digits = literal.replace(/^(?:#|%23)/i, "").toLowerCase()
  const full = digits.length < 5 ? [...digits].map(digit => digit + digit).join("") : digits
  return full.length === 6 ? full + "ff" : full
}

function functionKey(literal: string) {
  const [, name, body] = /^(\w+)\(([^()]*)\)?$/.exec(literal) ?? []
  const parts = body?.trim().split(/[\s,/]+/) ?? []
  const numbers = parts.map(part => /^[+-]?(?:\d+\.?\d*|\.\d+)(?:%|deg)?$/.test(part) ? Number.parseFloat(part) : NaN)
  if ((parts.length !== 3 && parts.length !== 4) || numbers.some(Number.isNaN)) return literal.toLowerCase()
  const [a, b, c, d = 1] = numbers as [number, number, number, number?]
  const alpha = byte((parts[3]?.endsWith("%") ? d / 100 : d) * 255)
  if (/^rgba?$/i.test(name!))
    return [a, b, c].map((value, i) => byte(parts[i]!.endsWith("%") ? value * 2.55 : value)).join("") + alpha
  if (!/^hsla?$/i.test(name!)) return literal.toLowerCase()
  const chroma = b / 100 * Math.min(c / 100, 1 - c / 100)
  const channel = (n: number) => {
    const k = (n + a / 30 + 12) % 12
    return byte((c / 100 - chroma * Math.max(-1, Math.min(k - 3, 9 - k, 1))) * 255)
  }
  return channel(0) + channel(8) + channel(4) + alpha
}

export function colorKeys(text: string): ColorUse[] {
  return [
    ...[...text.matchAll(HEX)].map(match => ({ index: match.index, literal: match[0], key: hexKey(match[0]) })),
    ...[...text.matchAll(FUNCTION)].map(match => ({ index: match.index, literal: match[0], key: functionKey(match[0]) })),
  ].sort((a, b) => a.index - b.index)
}

export const isFixedColor = (use: ColorUse) => /^[0-9a-f]{8}$/.test(use.key)
