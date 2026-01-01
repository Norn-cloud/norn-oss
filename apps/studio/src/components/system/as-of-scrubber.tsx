import { History } from "lucide-react"
import type { ReactNode } from "react"
import { cn } from "@/lib/utils"

export interface AsOfStop { readonly value: number; readonly label: string }

export function AsOfScrubber({ stops, value, onChange, label, describe }: {
  readonly stops: readonly AsOfStop[]
  readonly value: number | null
  readonly onChange: (value: number | null) => void
  readonly label: string
  readonly describe?: ReactNode
}) {
  const last = stops.length - 1
  const found = value === null ? -1 : stops.findIndex((stop) => stop.value === value)
  const index = found === -1 ? last : found
  const at = stops[index]
  const latest = value === null || index === last
  const pick = (next: number) => onChange(next >= last ? null : stops[Math.max(0, next)]?.value ?? null)
  if (stops.length === 0) return null
  return (
    <div data-slot="as-of-scrubber" className="flex flex-col gap-2 px-3.5 py-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <History aria-hidden className="size-4 text-muted-foreground" strokeWidth={1.6} />
        <label htmlFor="as-of-range" className="text-body text-foreground">{label}</label>
        <span className="text-meta text-muted-foreground tabular-nums"><bdi>{at?.label}</bdi></span>
        <button type="button" onClick={() => onChange(null)} aria-pressed={latest}
          className="ms-auto min-h-[28px] rounded-full px-3 text-body text-muted-foreground ring-1 ring-input outline-none hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-(--well) aria-pressed:font-medium aria-pressed:text-foreground max-sm:min-h-[44px]">
          Latest
        </button>
      </div>
      <div className="relative flex h-8 items-center">
        <div aria-hidden className="absolute inset-x-0 top-1/2 h-1 -translate-y-1/2 rounded-full bg-line" />
        <div aria-hidden className="absolute start-0 top-1/2 h-1 -translate-y-1/2 rounded-full bg-foreground" style={{ width: last === 0 ? "100%" : `${(index / last) * 100}%` }} />
        {stops.map((stop, i) => (
          <span key={stop.value} aria-hidden className={cn("absolute top-1/2 size-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full rtl:translate-x-1/2", i <= index ? "bg-foreground" : "bg-muted-foreground")}
            style={{ insetInlineStart: last === 0 ? "0%" : `${(i / last) * 100}%` }} />
        ))}
        <input
          id="as-of-range"
          type="range"
          min={0}
          max={last}
          step={1}
          value={index}
          aria-valuetext={at?.label}
          onChange={(event) => pick(Number(event.currentTarget.value))}
          className="as-of-range relative w-full cursor-pointer appearance-none bg-transparent outline-none focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-ring max-sm:h-[44px]"
        />
      </div>
      {describe !== undefined && <p className="text-meta text-muted-foreground">{describe}</p>}
    </div>
  )
}
