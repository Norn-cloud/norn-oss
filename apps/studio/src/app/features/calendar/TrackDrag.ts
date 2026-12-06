import { Mount } from "@effect/ui"
import { Effect, Schema, Stream } from "effect"
import * as Queue from "effect/Queue"

import { addDays, snap, spanText, startOfDay } from "#domain/Schedule"

export const DropFact = Schema.Struct({
  eventId: Schema.String,
  start: Schema.Number,
  end: Schema.Number,
  lane: Schema.NullOr(Schema.String),
})
export type DropFact = typeof DropFact.Type

const MINUTE = 60_000
const THRESHOLD = 4

interface Drag {
  readonly element: HTMLElement
  readonly pointerId: number
  readonly x0: number
  readonly y0: number
  readonly grabX: number
  readonly grabY: number
  readonly width: number
  readonly height: number
  readonly resize: boolean
  readonly eventId: string
  readonly start: number
  readonly end: number
  readonly lane: string | null
  started: boolean
  proposal: DropFact | null
}

const numberOf = (value: string | undefined): number | null => {
  if (value === undefined || value === "") return null
  const parsed = Number(value)
  return Number.isFinite(parsed) ? parsed : null
}

const clamp = (value: number, low: number, high: number): number => Math.min(Math.max(value, low), high)

const atMinutes = (day: number, minutes: number): number => {
  const date = new Date(day)
  date.setHours(0, minutes, 0, 0)
  return date.getTime()
}

export const TrackDrag = Mount.makeStream(
  "TrackDrag",
  { args: { snapMinutes: Schema.Number, laneEditable: Schema.Boolean } },
  (node: HTMLElement, initial, changes) =>
    Stream.callback<DropFact>((queue) =>
      Effect.gen(function* () {
        const document = node.ownerDocument
        let args = initial
        let drag: Drag | null = null
        let label: HTMLElement | null = null

        const dropTarget = (x: number, y: number, dragged: HTMLElement): HTMLElement | null => {
          for (const element of document.elementsFromPoint(x, y)) {
            if (!(element instanceof HTMLElement) || dragged.contains(element) || !node.contains(element)) continue
            const target = element.closest<HTMLElement>("[data-drop-kind]")
            if (target !== null && node.contains(target)) return target
          }
          return null
        }

        const proposalAt = (current: Drag, x: number, y: number): DropFact | null => {
          const target = dropTarget(x, y, current.element)
          if (target === null) return null
          const duration = current.end - current.start
          const kind = target.dataset["dropKind"]
          const rect = target.getBoundingClientRect()
          if (kind === "time") {
            const day = numberOf(target.dataset["dropDay"])
            if (day === null || rect.height <= 0) return null
            const dayMinutes = (addDays(day, 1) - day) / MINUTE
            const step = args.snapMinutes
            if (current.resize) {
              const at = clamp(Math.round(((y - rect.top) / rect.height) * dayMinutes / step) * step, step, dayMinutes)
              const end = atMinutes(day, at)
              return end - current.start < step * MINUTE ? null : { eventId: current.eventId, start: current.start, end, lane: current.lane }
            }
            const top = clamp(Math.round((((y - current.grabY - rect.top) / rect.height) * dayMinutes) / step) * step, 0, dayMinutes - step)
            const start = atMinutes(day, top)
            return { eventId: current.eventId, start, end: start + duration, lane: current.lane }
          }
          if (kind === "day") {
            const day = numberOf(target.dataset["dropDay"])
            if (day === null) return null
            const start = day + (current.start - startOfDay(current.start))
            return { eventId: current.eventId, start, end: start + duration, lane: current.lane }
          }
          if (kind === "lane") {
            const spanStart = numberOf(target.dataset["spanStart"])
            const spanEnd = numberOf(target.dataset["spanEnd"])
            if (spanStart === null || spanEnd === null || rect.width <= 0) return null
            const rtl = getComputedStyle(target).direction === "rtl"
            const along = (offset: number) => (rtl ? rect.right - offset : offset - rect.left)
            const lane = args.laneEditable ? (target.dataset["lane"] ?? current.lane) : current.lane
            const timeAt = (offset: number) => snap(spanStart + (along(offset) / rect.width) * (spanEnd - spanStart), args.snapMinutes, spanStart)
            if (current.resize) {
              const end = timeAt(x)
              return end - current.start < args.snapMinutes * MINUTE ? null : { eventId: current.eventId, start: current.start, end, lane: current.lane }
            }
            const start = timeAt(rtl ? x + current.grabX : x - current.grabX)
            return { eventId: current.eventId, start, end: start + duration, lane }
          }
          return null
        }

        const showLabel = (fact: DropFact | null, x: number, y: number) => {
          if (label === null) {
            label = document.createElement("div")
            label.setAttribute("aria-hidden", "true")
            label.className = "pointer-events-none fixed z-50 rounded-(--radius-chip) bg-foreground px-2.5 py-1 text-meta text-background shadow-popup tabular-nums"
            document.body.append(label)
          }
          label.textContent = fact === null ? "Drop on a day or a time" : spanText(fact.start, fact.end, null)
          label.style.top = `${y + 16}px`
          label.style.insetInlineStart = `${x + 12}px`
        }

        const reset = (current: Drag) => {
          current.element.style.removeProperty("transform")
          current.element.style.removeProperty("height")
          current.element.style.removeProperty("width")
          current.element.style.removeProperty("z-index")
          delete current.element.dataset["dragging"]
          if (current.element.hasPointerCapture(current.pointerId)) current.element.releasePointerCapture(current.pointerId)
          label?.remove()
          label = null
        }

        const swallowClick = () => {
          const stop = (event: MouseEvent) => {
            event.preventDefault()
            event.stopPropagation()
          }
          document.addEventListener("click", stop, { capture: true, once: true })
          setTimeout(() => document.removeEventListener("click", stop, { capture: true }), 0)
        }

        const onDown = (event: PointerEvent) => {
          if (event.button !== 0 || !(event.target instanceof Element)) return
          const element = event.target.closest<HTMLElement>("[data-drag-event]")
          if (element === null || !node.contains(element)) return
          const start = numberOf(element.dataset["start"])
          const end = numberOf(element.dataset["end"])
          const eventId = element.dataset["dragEvent"]
          if (start === null || end === null || eventId === undefined) return
          const rect = element.getBoundingClientRect()
          const rtl = getComputedStyle(element).direction === "rtl"
          drag = {
            element,
            pointerId: event.pointerId,
            x0: event.clientX,
            y0: event.clientY,
            grabX: rtl ? rect.right - event.clientX : event.clientX - rect.left,
            grabY: event.clientY - rect.top,
            width: rect.width,
            height: rect.height,
            resize: event.target.closest("[data-drag-resize]") !== null,
            eventId,
            start,
            end,
            lane: element.dataset["lane"] ?? null,
            started: false,
            proposal: null,
          }
        }

        const onMove = (event: PointerEvent) => {
          const current = drag
          if (current === null || event.pointerId !== current.pointerId) return
          const dx = event.clientX - current.x0
          const dy = event.clientY - current.y0
          if (!current.started) {
            if (Math.hypot(dx, dy) < THRESHOLD) return
            current.started = true
            current.element.setPointerCapture(current.pointerId)
            current.element.dataset["dragging"] = ""
            current.element.style.zIndex = "30"
          }
          event.preventDefault()
          if (current.resize) {
            if (current.element.closest("[data-drop-kind='lane']") !== null) {
              const rtl = getComputedStyle(current.element).direction === "rtl"
              current.element.style.width = `${Math.max(12, current.width + (rtl ? -dx : dx))}px`
            } else current.element.style.height = `${Math.max(12, current.height + dy)}px`
          } else current.element.style.transform = `translate(${dx}px, ${dy}px)`
          current.proposal = proposalAt(current, event.clientX, event.clientY)
          showLabel(current.proposal, event.clientX, event.clientY)
        }

        const onUp = (event: PointerEvent) => {
          const current = drag
          if (current === null || event.pointerId !== current.pointerId) return
          drag = null
          if (!current.started) return
          const fact = proposalAt(current, event.clientX, event.clientY)
          reset(current)
          swallowClick()
          if (fact === null || (fact.start === current.start && fact.end === current.end && fact.lane === current.lane)) return
          Queue.offerUnsafe(queue, fact)
        }

        const onCancel = (event: PointerEvent) => {
          const current = drag
          if (current === null || event.pointerId !== current.pointerId) return
          drag = null
          if (current.started) reset(current)
        }

        const onKey = (event: KeyboardEvent) => {
          const current = drag
          if (current === null || event.key !== "Escape") return
          drag = null
          if (current.started) {
            reset(current)
            swallowClick()
          }
        }

        yield* Effect.acquireRelease(
          Effect.sync(() => {
            node.addEventListener("pointerdown", onDown)
            node.addEventListener("pointermove", onMove)
            node.addEventListener("pointerup", onUp)
            node.addEventListener("pointercancel", onCancel)
            document.addEventListener("keydown", onKey)
          }),
          () =>
            Effect.sync(() => {
              node.removeEventListener("pointerdown", onDown)
              node.removeEventListener("pointermove", onMove)
              node.removeEventListener("pointerup", onUp)
              node.removeEventListener("pointercancel", onCancel)
              document.removeEventListener("keydown", onKey)
              if (drag !== null) reset(drag)
            }),
        )
        yield* Stream.runForEach(changes, (next) =>
          Effect.sync(() => {
            args = next
          }),
        )
      }),
    ),
)
