import { localPath } from "./review.ts"

export type FileKind = "image" | "pdf" | "file"
export type FileInput = { id: string; name: string; kind: FileKind; size?: number; preview?: string; original?: string; readable: boolean }
export type FileItem = { id: string; name: string; kind: FileKind; size: string; preview: string; original: string }

const units = ["B", "KB", "MB", "GB"]

export function fileSize(bytes: number | undefined, locale = "en"): string {
  if (bytes === undefined || !Number.isSafeInteger(bytes) || bytes < 0) return ""
  let amount = bytes, unit = 0
  while (amount >= 1000 && unit < units.length - 1) { amount /= 1000; unit++ }
  return "\u2066" + new Intl.NumberFormat(locale, { maximumFractionDigits: amount < 10 && unit ? 1 : 0, numberingSystem: "latn" }).format(amount) + "\u00a0" + units[unit] + "\u2069"
}

export function ownPath(path: string | undefined): string {
  try { return localPath(path) } catch { return "" }
}

export function fileItem(input: FileInput, locale = "en"): FileItem | null {
  if (!input.readable || !input.id || !input.name) return null
  return { id: input.id, name: input.name, kind: input.kind, size: fileSize(input.size, locale), preview: ownPath(input.preview), original: ownPath(input.original) }
}

export function fileItems(inputs: readonly FileInput[] = [], locale = "en"): FileItem[] {
  return inputs.flatMap(input => fileItem(input, locale) ?? [])
}
