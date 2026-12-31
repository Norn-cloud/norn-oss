export type Tone = "neutral" | "info" | "positive" | "warning" | "critical"

/** Optional fields: `label`, `hidden`, `technical`, `values`. */
export interface FieldPresentation {
  readonly label?: string
  readonly hidden?: boolean
  readonly technical?: boolean
  readonly values?: Readonly<Record<string, { readonly label: string; readonly tone?: Tone }>>
}

/** Optional fields: `title`, `description`, `titleProperty`, `summaryColumns`, `fields`. */
export interface Presentation<K extends string = string, Title extends string = K> {
  readonly title?: string
  readonly description?: string
  readonly titleProperty?: Title
  readonly summaryColumns?: readonly [K, ...K[]]
  readonly fields?: Readonly<Partial<Record<K, FieldPresentation>>>
}

export function presentation<K extends string>(spec: Presentation<K>): { readonly presentation?: Presentation<K> } {
  const { title, description, titleProperty, summaryColumns, fields } = spec
  if (title === undefined && description === undefined && titleProperty === undefined &&
      summaryColumns === undefined && fields === undefined) return {}
  return { presentation: {
    ...(title === undefined ? {} : { title }),
    ...(description === undefined ? {} : { description }),
    ...(titleProperty === undefined ? {} : { titleProperty }),
    ...(summaryColumns === undefined ? {} : { summaryColumns }),
    ...(fields === undefined ? {} : { fields }),
  } }
}
