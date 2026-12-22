import { messages } from "../scripts/exact-strings.ts"

const behaviorMessages: Record<string, string> = messages
export function behaviorText(value: string, locale: string) {
  return locale.startsWith("ar") && Object.hasOwn(behaviorMessages, value) ? behaviorMessages[value]! : value
}

const translate = (value: string) => behaviorText(value, "ar")
export function expressionNotice(message: string, locale: string) {
  if (!locale.startsWith("ar")) return message
  for (const key of [
    "Unknown name ",
    "Fold step must return ",
    "Fallback must match ",
    "Unsupported operation ",
    "Cannot compare ",
  ]) {
    if (message.startsWith(key)) {
      const suffix = message.slice(key.length)
      return (
        translate(key) +
        (key === "Cannot compare "
          ? suffix.split(" and ").map(translate).join(" مع ")
          : key === "Unknown name " || key === "Unsupported operation "
            ? suffix
            : translate(suffix))
      )
    }
  }
  return translate(message)
}
