import type { ExactJson } from "./exact-json.ts"

export type { ExactJson }

export type Json<N> = null | boolean | string | N | readonly Json<N>[] | { readonly [key: string]: Json<N> }

const MAX_DEPTH = 1_000
const EMPTY_PATH: readonly string[] = []

function isHex(c: number): boolean {
  return (c >= 0x30 && c <= 0x39) || (c >= 0x41 && c <= 0x46) || (c >= 0x61 && c <= 0x66)
}

export class JsonScanner<N> {
  readonly text: string
  readonly len: number
  readonly onNumber: ((token: string, path: readonly string[]) => N) | null
  readonly trackPath: boolean
  readonly path: string[]
  at = 0
  lastPlain: unknown = undefined

  constructor(text: string, onNumber: ((token: string, path: readonly string[]) => N) | null) {
    this.text = text
    this.len = text.length
    this.onNumber = onNumber
    this.trackPath = onNumber !== null
    this.path = this.trackPath ? [] : (EMPTY_PATH as string[])
  }

  skipSpace(): void {
    const text = this.text
    const len = this.len
    let i = this.at
    while (i < len) {
      const c = text.charCodeAt(i)
      if (c > 0x20) break
      if (c !== 0x20 && c !== 0x09 && c !== 0x0a && c !== 0x0d) break
      i++
    }
    this.at = i
  }

  readString(): string | undefined {
    const text = this.text
    const len = this.len
    const start = this.at
    if (start >= len || text.charCodeAt(start) !== 0x22) return undefined
    let i = start + 1
    let escaped = false
    while (i < len) {
      const c = text.charCodeAt(i)
      if (c > 0x22 && c !== 0x5c) {
        i++
        continue
      }
      if (c === 0x22) {
        this.at = i + 1
        return escaped ? JSON.parse(text.slice(start, i + 1)) as string : text.slice(start + 1, i)
      }
      if (c < 0x20) return undefined
      if (c === 0x5c) {
        escaped = true
        i++
        if (i >= len) return undefined
        const esc = text.charCodeAt(i)
        if (esc === 0x75) {
          if (i + 4 >= len) return undefined
          if (
            !isHex(text.charCodeAt(i + 1)) ||
            !isHex(text.charCodeAt(i + 2)) ||
            !isHex(text.charCodeAt(i + 3)) ||
            !isHex(text.charCodeAt(i + 4))
          ) return undefined
          i += 5
          continue
        }
        if (
          esc === 0x22 || esc === 0x5c || esc === 0x2f ||
          esc === 0x62 || esc === 0x66 || esc === 0x6e || esc === 0x72 || esc === 0x74
        ) {
          i++
          continue
        }
        return undefined
      }
      i++
    }
    return undefined
  }

  readNumberToken(): string | undefined {
    const text = this.text
    const len = this.len
    const start = this.at
    let i = start
    let c = text.charCodeAt(i)
    if (c === 0x2d) {
      i++
      if (i >= len) return undefined
      c = text.charCodeAt(i)
    }
    if (c === 0x30) {
      i++
    } else if (c >= 0x31 && c <= 0x39) {
      i++
      while (i < len) {
        c = text.charCodeAt(i)
        if (c < 0x30 || c > 0x39) break
        i++
      }
    } else {
      return undefined
    }
    if (i < len && text.charCodeAt(i) === 0x2e) {
      i++
      if (i >= len) return undefined
      c = text.charCodeAt(i)
      if (c < 0x30 || c > 0x39) return undefined
      i++
      while (i < len) {
        c = text.charCodeAt(i)
        if (c < 0x30 || c > 0x39) break
        i++
      }
    }
    if (i < len) {
      c = text.charCodeAt(i)
      if (c === 0x65 || c === 0x45) {
        i++
        if (i < len) {
          c = text.charCodeAt(i)
          if (c === 0x2b || c === 0x2d) i++
        }
        if (i >= len) return undefined
        c = text.charCodeAt(i)
        if (c < 0x30 || c > 0x39) return undefined
        i++
        while (i < len) {
          c = text.charCodeAt(i)
          if (c < 0x30 || c > 0x39) break
          i++
        }
      }
    }
    this.at = i
    return text.slice(start, i)
  }

  readObject(depth: number): Json<N> | undefined {
    const text = this.text
    const len = this.len
    const members: Record<string, Json<N>> = {}
    if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
    if (this.at < len && text.charCodeAt(this.at) === 0x7d) {
      this.at++
      return members
    }
    const trackPath = this.trackPath
    const path = this.path
    const nextDepth = depth + 1
    for (;;) {
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      const name = this.readString()
      if (name === undefined) return undefined
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      if (this.at >= len || text.charCodeAt(this.at) !== 0x3a) return undefined
      this.at++
      let member: Json<N> | undefined
      if (trackPath) {
        path.push(name)
        member = this.readValue(nextDepth)
        path.pop()
      } else {
        member = this.readValue(nextDepth)
      }
      if (member === undefined) return undefined
      if (name === "__proto__") {
        Object.defineProperty(members, name, { value: member, enumerable: true, writable: true, configurable: true })
      } else {
        members[name] = member
      }
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      if (this.at >= len) return undefined
      const sep = text.charCodeAt(this.at)
      if (sep === 0x2c) {
        this.at++
        continue
      }
      if (sep === 0x7d) {
        this.at++
        return members
      }
      return undefined
    }
  }

  readList(depth: number): Json<N> | undefined {
    const text = this.text
    const len = this.len
    const items: Json<N>[] = []
    if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
    if (this.at < len && text.charCodeAt(this.at) === 0x5d) {
      this.at++
      return items
    }
    const trackPath = this.trackPath
    const path = this.path
    const nextDepth = depth + 1
    for (;;) {
      let item: Json<N> | undefined
      if (trackPath) {
        path.push(String(items.length))
        item = this.readValue(nextDepth)
        path.pop()
      } else {
        item = this.readValue(nextDepth)
      }
      if (item === undefined) return undefined
      items.push(item)
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      if (this.at >= len) return undefined
      const sep = text.charCodeAt(this.at)
      if (sep === 0x2c) {
        this.at++
        continue
      }
      if (sep === 0x5d) {
        this.at++
        return items
      }
      return undefined
    }
  }

  readValue(depth: number): Json<N> | undefined {
    if (depth > MAX_DEPTH) return undefined
    const text = this.text
    const len = this.len
    if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
    const i = this.at
    if (i >= len) return undefined
    const c = text.charCodeAt(i)
    if (c === 0x22) return this.readString()
    if (c === 0x7b) {
      this.at = i + 1
      return this.readObject(depth)
    }
    if (c === 0x5b) {
      this.at = i + 1
      return this.readList(depth)
    }
    if (c === 0x74) {
      if (text.charCodeAt(i + 1) === 0x72 && text.charCodeAt(i + 2) === 0x75 && text.charCodeAt(i + 3) === 0x65) {
        this.at = i + 4
        return true
      }
      return undefined
    }
    if (c === 0x66) {
      if (text.charCodeAt(i + 1) === 0x61 && text.charCodeAt(i + 2) === 0x6c && text.charCodeAt(i + 3) === 0x73 && text.charCodeAt(i + 4) === 0x65) {
        this.at = i + 5
        return false
      }
      return undefined
    }
    if (c === 0x6e) {
      if (text.charCodeAt(i + 1) === 0x75 && text.charCodeAt(i + 2) === 0x6c && text.charCodeAt(i + 3) === 0x6c) {
        this.at = i + 4
        return null
      }
      return undefined
    }
    const token = this.readNumberToken()
    if (token === undefined) return undefined
    return this.onNumber === null ? token as Json<N> : this.onNumber(token, this.trackPath ? this.path : EMPTY_PATH)
  }

  readDualObject(depth: number): ExactJson | undefined {
    const text = this.text
    const len = this.len
    const exactMembers: Record<string, ExactJson> = {}
    const plainMembers: Record<string, unknown> = {}
    if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
    if (this.at < len && text.charCodeAt(this.at) === 0x7d) {
      this.at++
      this.lastPlain = plainMembers
      return exactMembers
    }
    const nextDepth = depth + 1
    for (;;) {
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      const name = this.readString()
      if (name === undefined) return undefined
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      if (this.at >= len || text.charCodeAt(this.at) !== 0x3a) return undefined
      this.at++
      const member = this.readDualValue(nextDepth)
      if (member === undefined) return undefined
      if (name === "__proto__") {
        Object.defineProperty(exactMembers, name, { value: member, enumerable: true, writable: true, configurable: true })
        Object.defineProperty(plainMembers, name, { value: this.lastPlain, enumerable: true, writable: true, configurable: true })
      } else {
        exactMembers[name] = member
        plainMembers[name] = this.lastPlain
      }
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      if (this.at >= len) return undefined
      const sep = text.charCodeAt(this.at)
      if (sep === 0x2c) {
        this.at++
        continue
      }
      if (sep === 0x7d) {
        this.at++
        this.lastPlain = plainMembers
        return exactMembers
      }
      return undefined
    }
  }

  readDualList(depth: number): ExactJson | undefined {
    const text = this.text
    const len = this.len
    const exactItems: ExactJson[] = []
    const plainItems: unknown[] = []
    if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
    if (this.at < len && text.charCodeAt(this.at) === 0x5d) {
      this.at++
      this.lastPlain = plainItems
      return exactItems
    }
    const nextDepth = depth + 1
    for (;;) {
      const item = this.readDualValue(nextDepth)
      if (item === undefined) return undefined
      exactItems.push(item)
      plainItems.push(this.lastPlain)
      if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
      if (this.at >= len) return undefined
      const sep = text.charCodeAt(this.at)
      if (sep === 0x2c) {
        this.at++
        continue
      }
      if (sep === 0x5d) {
        this.at++
        this.lastPlain = plainItems
        return exactItems
      }
      return undefined
    }
  }

  readDualValue(depth: number): ExactJson | undefined {
    if (depth > MAX_DEPTH) return undefined
    const text = this.text
    const len = this.len
    if (this.at < len && text.charCodeAt(this.at) <= 0x20) this.skipSpace()
    const i = this.at
    if (i >= len) return undefined
    const c = text.charCodeAt(i)
    if (c === 0x22) {
      const s = this.readString()
      this.lastPlain = s
      return s
    }
    if (c === 0x7b) {
      this.at = i + 1
      return this.readDualObject(depth)
    }
    if (c === 0x5b) {
      this.at = i + 1
      return this.readDualList(depth)
    }
    if (c === 0x74) {
      if (text.charCodeAt(i + 1) === 0x72 && text.charCodeAt(i + 2) === 0x75 && text.charCodeAt(i + 3) === 0x65) {
        this.at = i + 4
        this.lastPlain = true
        return true
      }
      return undefined
    }
    if (c === 0x66) {
      if (text.charCodeAt(i + 1) === 0x61 && text.charCodeAt(i + 2) === 0x6c && text.charCodeAt(i + 3) === 0x73 && text.charCodeAt(i + 4) === 0x65) {
        this.at = i + 5
        this.lastPlain = false
        return false
      }
      return undefined
    }
    if (c === 0x6e) {
      if (text.charCodeAt(i + 1) === 0x75 && text.charCodeAt(i + 2) === 0x6c && text.charCodeAt(i + 3) === 0x6c) {
        this.at = i + 4
        this.lastPlain = null
        return null
      }
      return undefined
    }
    const token = this.readNumberToken()
    if (token === undefined) return undefined
    this.lastPlain = Number(token)
    return token
  }
}

export function parseDualJson(text: string): { readonly exact: ExactJson; readonly value: unknown } | undefined {
  const scanner = new JsonScanner<string>(text, null)
  const exact = scanner.readDualValue(0)
  scanner.skipSpace()
  return scanner.at === scanner.len && exact !== undefined ? { exact, value: scanner.lastPlain } : undefined
}
