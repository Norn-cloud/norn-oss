import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const Payload = Schema.Struct({ id: Schema.String, note: Schema.optional(Schema.String) })

export const decode = (input: unknown) => Schema.decodeUnknownSync(Payload)(input)

export const Invoice = Norn.type({
  name: "sales.Invoice", title: "Invoice", version: "0.1.0",
  label: { en: "Invoice", ar: "فاتورة", "ar-EG": "فاتورة بيع" },
  properties: Schema.Struct({ id: Schema.String, status: Schema.Literals(["draft", "posted"]) }),
  propertyLabels: { id: { en: "Invoice number", ar: "رقم الفاتورة" } },
  valueLabels: { status: { draft: { en: "Draft", ar: "مسودة" }, posted: { en: "Posted", ar: "مُرحّلة" } } },
  identity: ["id"],
})

export const Labels = Norn.labels({
  id: "sales.labels", title: "Sales labels", version: "0.1.0", requiredLocales: ["en", "ar"],
  actions: { "sales.invoice.post": { label: { en: "Post", ar: "ترحيل" } } },
})

export const routes = { id: "invoice", to: "/invoices", is: "page", as: "link" }

export function parse(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch (error) {
    throw new Error("invoice payload is not JSON", { cause: error })
  }
}

export function release(close: () => void) {
  try {
    close()
  } catch {
    // Closing the handle twice is harmless; the first close already released it.
  }
}

export const merged = (base: Readonly<Record<string, string>>, extra: Readonly<Record<string, string>>) => ({ ...base, ...extra })
