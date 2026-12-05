export const move = <T>(items: readonly T[], from: number, to: number): readonly T[] => {
  const item = items[from]
  if (item === undefined || to < 0 || to >= items.length) return items
  const rest = items.filter((_, index) => index !== from)
  return [...rest.slice(0, to), item, ...rest.slice(to)]
}

export const duplicate = <T>(items: readonly T[], at: number, copy: (item: T) => T = (item) => item): readonly T[] => {
  const item = items[at]
  return item === undefined ? items : [...items.slice(0, at + 1), copy(item), ...items.slice(at + 1)]
}

export const remove = <T>(items: readonly T[], at: number): readonly T[] => items.filter((_, index) => index !== at)

export const replace = <T>(items: readonly T[], at: number, next: T): readonly T[] => items.map((item, index) => (index === at ? next : item))

export interface History<T> {
  readonly past: readonly T[]
  readonly present: T
  readonly future: readonly T[]
}

const LIMIT = 100

export const historyOf = <T>(present: T): History<T> => ({ past: [], present, future: [] })

export const edit = <T>(history: History<T>, next: T): History<T> => ({ past: [...history.past, history.present].slice(-LIMIT), present: next, future: [] })

export const undo = <T>(history: History<T>): History<T> => {
  const previous = history.past.at(-1)
  return previous === undefined ? history : { past: history.past.slice(0, -1), present: previous, future: [history.present, ...history.future] }
}

export const redo = <T>(history: History<T>): History<T> => {
  const [next, ...future] = history.future
  return next === undefined ? history : { past: [...history.past, history.present], present: next, future }
}
