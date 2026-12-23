import { phraseBook } from "./phrase.ts"
import { messages } from "../scripts/exact-strings.ts"

const behaviorMessages: Record<string, string> = messages
export function behaviorText(value: string, locale: string) {
  return locale.startsWith("ar") && Object.hasOwn(behaviorMessages, value) ? behaviorMessages[value]! : value
}

const say = phraseBook(messages)
export const expressionNotice = (message: string, locale: string) => locale.startsWith("ar") ? say(message) : message
