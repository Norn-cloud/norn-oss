export type ColorUse = { index: number, literal: string, key: string }

const HEX = /(?<![\w&/])(?:#|%23)(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{3,4})(?![\w-])/gi
const FUNCTION = /(?<![\w-])(?:rgba?|hsla?|hwb|oklch|oklab|lch|lab|color|color-mix)\(/gi
const byte = (value: number) => Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, "0")

function hexKey(literal: string) {
  const digits = literal.replace(/^(?:#|%23)/i, "").toLowerCase()
  const full = digits.length < 5 ? [...digits].map(digit => digit + digit).join("") : digits
  return full.length === 6 ? full + "ff" : full
}

function closed(text: string, start: number) {
  let depth = 0
  for (let at = text.indexOf("(", start); at < text.length && text[at] !== "\n"; at++) {
    if (text[at] === "(") depth++
    else if (text[at] === ")" && --depth === 0) return text.slice(start, at + 1)
  }
  return text.slice(start).split("\n", 1)[0]!
}

const functionText = (literal: string) => literal.toLowerCase().replace(/\s+/g, " ").replace(/ ?([(),/*]) ?/g, "$1").replace(/(?<![\d.])0(?=\.\d)/g, "")

function functionKey(literal: string) {
  const [, name, body] = /^([\w-]+)\(([^()]*)\)?$/.exec(literal) ?? []
  const parts = body?.trim().split(/[\s,/]+/) ?? []
  const numbers = parts.map(part => /^[+-]?(?:\d+\.?\d*|\.\d+)(?:%|deg)?$/.test(part) ? Number.parseFloat(part) : NaN)
  if ((parts.length !== 3 && parts.length !== 4) || numbers.some(Number.isNaN)) return functionText(literal)
  const [a, b, c, d = 1] = numbers as [number, number, number, number?]
  const alpha = byte((parts[3]?.endsWith("%") ? d / 100 : d) * 255)
  if (/^rgba?$/i.test(name!))
    return [a, b, c].map((value, i) => byte(parts[i]!.endsWith("%") ? value * 2.55 : value)).join("") + alpha
  if (!/^hsla?$/i.test(name!)) return functionText(literal)
  const chroma = b / 100 * Math.min(c / 100, 1 - c / 100)
  const channel = (n: number) => {
    const k = ((n + a / 30) % 12 + 12) % 12
    return byte((c / 100 - chroma * Math.max(-1, Math.min(k - 3, 9 - k, 1))) * 255)
  }
  return channel(0) + channel(8) + channel(4) + alpha
}

export function colorKeys(text: string): ColorUse[] {
  return [
    ...[...text.matchAll(HEX)].map(match => ({ index: match.index, literal: match[0], key: hexKey(match[0]) })),
    ...[...text.matchAll(FUNCTION)].map(match => {
      const literal = closed(text, match.index)
      return { index: match.index, literal, key: functionKey(literal) }
    }),
  ].sort((a, b) => a.index - b.index)
}

export const isFixedColor = (use: ColorUse) => /^[0-9a-f]{8}$/.test(use.key)

export const namedColors: ReadonlySet<string> = new Set("aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue blueviolet brown burlywood cadetblue chartreuse chocolate coral cornflowerblue cornsilk crimson cyan darkblue darkcyan darkgoldenrod darkgray darkgreen darkgrey darkkhaki darkmagenta darkolivegreen darkorange darkorchid darkred darksalmon darkseagreen darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue dimgray dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray green greenyellow grey honeydew hotpink indianred indigo ivory khaki lavender lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan lightgoldenrodyellow lightgray lightgreen lightgrey lightpink lightsalmon lightseagreen lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen linen magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen mediumslateblue mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream mistyrose moccasin navajowhite navy oldlace olive olivedrab orange orangered orchid palegoldenrod palegreen paleturquoise palevioletred papayawhip peachpuff peru pink plum powderblue purple rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown seagreen seashell sienna silver skyblue slateblue slategray slategrey snow springgreen steelblue tan teal thistle tomato turquoise violet wheat white whitesmoke yellow yellowgreen".split(" "))

export function outermost(uses: readonly ColorUse[]) {
  let end = -1
  return uses.filter(use => {
    if (use.index < end) return false
    end = use.index + use.literal.length
    return true
  })
}
