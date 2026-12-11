// oxlint-disable-next-line typescript/ban-ts-comment
// @ts-nocheck
declare const load: () => unknown
declare const locale: "en" | "ar"
declare const note: string | undefined
declare const labels: (text: unknown) => unknown
declare const Norn: { action: (spec: unknown) => unknown }

// oxlint-disable-next-line typescript/no-explicit-any
export const parsed = load() as any

// oxlint-disable-next-line typescript/no-explicit-any
export const handler = (input: any) => input

// oxlint-disable-next-line typescript/ban-ts-comment
// @ts-ignore
export const forced: number = load()

// oxlint-disable-next-line norn-anti-forgery/no-brand-cast
export const name = load() as unknown as string

export function swallow() {
  // oxlint-disable-next-line norn-anti-slop/no-empty-catch
  try { load() } catch {}
  try {
    load()
    // oxlint-disable-next-line norn-anti-slop/no-empty-catch
  } catch {
  }
  // oxlint-disable-next-line norn-anti-slop/no-empty-catch
  try { load() } catch { ; }
}

// oxlint-disable-next-line norn-anti-slop/no-conditional-empty-spread
export const row = { id: "r1", ...(note ? { note } : {}) }

// oxlint-disable-next-line norn-anti-slop/no-conditional-empty-spread
export const tags = ["base", ...(note === undefined ? [] : [note])]

// oxlint-disable-next-line norn-anti-slop/no-locale-map
export const title = { en: "Invoice", ar: "فاتورة" }[locale]

// oxlint-disable-next-line norn-anti-slop/no-locale-map
export const strings = { "en-US": { save: "Save" }, "zh_Hans": { save: "保存" } }

// oxlint-disable-next-line norn-anti-slop/no-locale-map
export const save = Norn.action({ run: () => ({ en: "Save", ar: "حفظ" }) })

// oxlint-disable-next-line norn-anti-slop/no-locale-map
export const helper = labels({ en: "Save", ar: "حفظ" })
