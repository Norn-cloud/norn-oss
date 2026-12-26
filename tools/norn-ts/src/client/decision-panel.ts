import type { ActionCaller, NornClient, ViewRead } from "./index.ts"
import type { CapacityGoal, DecisionCertificate, DecisionResult } from "./decision.ts"
import { trackCapacity } from "./live-forecast.ts"
import type { ForecastHistory, ForecastHistoryReport } from "./forecast-history.ts"
import type { ActionHookState, SubmitResult } from "../v2/hooks.ts"

export type CapacityDecisionPanelOptions<Row, Id extends string, In, Out> = {
  readonly history?: ForecastHistory
  readonly root: object
  readonly client: NornClient
  readonly view: ViewRead<string, Row>
  readonly goal: CapacityGoal<NoInfer<Row>>
  readonly action: ActionCaller<Id, In, Out>
  readonly input: keyof (In extends { readonly input: infer Fields } ? Fields : never) & string
  readonly makeCall: (schedule: ReadonlyArray<number>) => In
  readonly openResult?: string
  readonly onSubmit?: (result: SubmitResult<Out>) => void
}

interface PanelElement {
  ownerDocument: PanelDocument
  textContent: string | null
  type: string
  disabled: boolean
  id: string
  setAttribute(name: string, value: string): void
  getAttribute(name: string): string | null
  contains(node: PanelElement): boolean
  focus(): void
  querySelector(selector: string): PanelElement | null
  append(...nodes: PanelElement[]): void
  replaceChildren(...nodes: PanelElement[]): void
  addEventListener(name: string, listener: () => void): void
}

interface PanelDocument {
  activeElement: PanelElement | null
  createElement(tag: string): PanelElement
}

let nextTitleId = 1

const text = (document: PanelDocument, tag: string, value: string): PanelElement => {
  const node = document.createElement(tag)
  node.textContent = value
  return node
}

function render<Row, Id extends string, In, Out>(
  options: CapacityDecisionPanelOptions<Row, Id, In, Out>,
  result: DecisionResult | null,
  selected: number | null,
  checked: ActionHookState<In, Out, Id> | null,
  submitting: boolean,
  submitMessage: string | null,
  titleId: string,
  history: ForecastHistoryReport | null,
  archiveFailed: boolean,
  recovery: { readonly index: number; readonly state: Extract<ActionHookState<In, Out, Id>, { canRun: true }> } | null,
  recovering: boolean,
  onSelect: (index: number) => void,
  onCheck: (index: number, certificate: DecisionCertificate) => void,
  onConfirm: (index: number, state: ActionHookState<In, Out, Id>) => void,
  onRecover: (state: Extract<ActionHookState<In, Out, Id>, { canRun: true }>) => void,
): void {
  const { goal } = options
  const root = options.root as PanelElement
  const document = root.ownerDocument
  const section = document.createElement("section")
  section.setAttribute("aria-labelledby", titleId)
  const heading = text(document, "h2", "Capacity recommendation")
  heading.id = titleId
  section.append(heading)
  const live = text(document, "p", "Updating the capacity forecast…")
  live.setAttribute("data-capacity-control", "status")
  live.setAttribute("tabindex", "-1")
  live.setAttribute("role", "status")
  live.setAttribute("aria-live", "polite")
  section.append(live)
  if (submitting) section.append(text(document, "p", "Submitting first assignment…"))
  if (submitMessage !== null) section.append(text(document, "p", submitMessage))
  if (recovery !== null) {
    section.append(text(document, "p", "The submission outcome is unknown. Recover its receipt using the original selection before making another assignment."))
    const recover = document.createElement("button")
    recover.type = "button"
    recover.setAttribute("data-capacity-control", "recover")
    recover.textContent = recovering ? "Checking original submission…" : "Recover original submission receipt"
    recover.disabled = recovering
    recover.addEventListener("click", () => onRecover(recovery.state))
    section.append(recover)
  }

  if (result === null) {
    root.replaceChildren(section)
    return
  }
  if (!result.ok) {
    live.textContent = `Recommendation unavailable (${result.refusal.code}).`
    root.replaceChildren(section)
    return
  }

  const certificate: DecisionCertificate = result.certificate
  if (certificate.blocker !== null) {
    live.textContent = `Planning needs review (${certificate.blocker}).`
    root.replaceChildren(section)
    return
  }
  const forecast = certificate.forecast
  if (forecast === null) {
    live.textContent = "The forecast is unavailable."
    root.replaceChildren(section)
    return
  }
  if (archiveFailed) section.append(text(document, "p", "Forecast history could not be saved."))
  if (history) {
    section.append(text(document, "h3", "Outcomes since tracking began"))
    for (const step of history.horizons) {
      section.append(text(document, "p", `Step ${step.horizon} · ${step.count} scored · ${step.pending} pending · ${step.missing} missing · mean absolute error ${step.meanAbsoluteError?.toFixed(2) ?? "unknown"}`))
    }
  }
  if (forecast.blocker !== null) {
    live.textContent = `No schedule is recommended (${forecast.blocker}).`
    root.replaceChildren(section)
    return
  }
  if (forecast.frontier.length === 0) {
    live.textContent = "No feasible schedule is available."
    root.replaceChildren(section)
    return
  }

  live.textContent = `Forecast for ${certificate.population} after period ${forecast.through}. Scope ${certificate.scope} · ${certificate.actor} · snapshot ${certificate.snapshotVersion}`
  const bands = text(document, "p", `Counts by step · P10 ${forecast.p10.join(", ")} · median ${forecast.p50.join(", ")} · P90 ${forecast.p90.join(", ")}`)
  section.append(bands)
  const mean = (total: number) => forecast.validation.predictions === 0 ? "unknown" : (total / forecast.validation.predictions).toFixed(2)
  const quality = text(document, "p", `Historical replay over ${forecast.validation.predictions} predictions. Mean absolute error ${mean(forecast.validation.absoluteError)} against ${mean(forecast.validation.seasonalNaiveError)} for the seasonal baseline.`)
  section.append(quality)
  const list = document.createElement("ul")
  list.setAttribute("aria-label", "Feasible schedules on the Pareto frontier")
  for (const alternative of forecast.frontier) {
    const item = document.createElement("li")
    const button = document.createElement("button")
    button.type = "button"
    button.setAttribute("data-capacity-control", `schedule-${alternative.index}`)
    button.setAttribute("aria-pressed", String(selected === alternative.index))
    button.disabled = submitting || recovery !== null
    button.textContent = `Select schedule ${alternative.index + 1} · ${goal.alternatives[alternative.index]?.join(", ") ?? "unavailable"} units. Cost ${alternative.cost} · changes ${alternative.changes} · covered ${alternative.coveredPaths} of ${forecast.paths.length} historical paths · worst shortfall ${alternative.worstShortfall}`
    const branch = goal.recourse?.[alternative.index]
    if (branch) item.append(text(document, "p", `If step ${branch.after} reaches ${branch.atLeast}, switch to ${branch.units.slice(branch.after).join(", ")} units for the remaining steps.`))
    button.addEventListener("click", () => onSelect(alternative.index))
    item.append(button)
    list.append(item)
  }
  section.append(list)
  const marks = Object.entries(certificate.fieldMarkings)
    .filter(([, values]) => values.length > 0)
    .map(([field, values]) => `${field}: ${values.join(", ")}`)
  if (marks.length > 0) section.append(text(document, "p", `Visible data markings: ${marks.join("; ")}.`))
  const targetMatches = goal.target?.actionId === options.action.actionId && goal.target.input === options.input
  if (selected !== null && checked === null && targetMatches) {
    const button = document.createElement("button")
    button.type = "button"
    button.setAttribute("data-capacity-control", `check-${selected}`)
    button.textContent = "Check selected schedule"
    button.addEventListener("click", () => onCheck(selected, certificate))
    section.append(button)
  }
  if (selected !== null && checked === null && !targetMatches) {
    section.append(text(document, "p", "The declared decision target does not match this action input."))
  }
  if (checked !== null) {
    if (!checked.canRun) {
      section.append(text(document, "p", `Action preflight refused (${checked.refusal?.code ?? "unknown"}).`))
    } else {
      section.append(text(document, "p", "Action preflight passed. Review the first scheduled assignment before confirming."))
      const button = document.createElement("button")
      button.type = "button"
      button.setAttribute("data-capacity-control", `submit-${selected}`)
      button.textContent = submitting ? "Submitting first assignment…" : "Confirm and submit first assignment"
      button.disabled = submitting
      button.addEventListener("click", () => {
        if (selected !== null && !submitting) onConfirm(selected, checked)
      })
      section.append(button)
    }
  }
  root.replaceChildren(section)
}

export function mountCapacityDecisionPanel<Row, Id extends string, In, Out>(
  options: CapacityDecisionPanelOptions<Row, Id, In, Out>,
): () => void {
  let current: DecisionResult | null = null
  let selected: number | null = null
  let checked: ActionHookState<In, Out, Id> | null = null
  let history: ForecastHistoryReport | null = null
  let archiveFailed = false
  let submitting = false
  let recovery: { readonly index: number; readonly state: Extract<ActionHookState<In, Out, Id>, { canRun: true }> } | null = null
  let recovering = false
  let preflightToken = 0
  let submitMessage: string | null = null
  let active = true
  const titleId = `norn-capacity-title-${nextTitleId++}`
  const draw = () => {
    if (active) {
      const root = options.root as PanelElement
      const currentFocus = root.ownerDocument.activeElement
      const focused = currentFocus && root.contains(currentFocus) ? currentFocus.getAttribute("data-capacity-control") : null
      render(options, current, selected, checked, submitting, submitMessage, titleId, history, archiveFailed,
      recovery, recovering,
      index => { preflightToken++; selected = index; checked = null; submitMessage = null; draw() },
      (index, certificate) => {
        const token = ++preflightToken
        const schedule = options.goal.alternatives[index]
        if (schedule === undefined) return
        void options.client.checkCapacity(options.view, options.goal, certificate, index, options.action,
          options.makeCall(schedule), options.input).then(state => {
            if (!active || selected !== index || preflightToken !== token) return
            checked = state
            draw()
          }, () => {
            if (!active || selected !== index || preflightToken !== token) return
            checked = null
            submitMessage = "The action check could not be completed. Refresh the decision and try again."
            draw()
          })
      },
      (index, state) => {
        const schedule = options.goal.alternatives[index]
        if (!active || submitting || state !== checked || !state.canRun || schedule === undefined) return
        submitting = true
        submitMessage = null
        draw()
        const { openResult } = options
        void state.submit(options.makeCall(schedule), state.proof, openResult === undefined ? undefined : { openResult }).then(result => {
          if (!active) return
          submitting = false
          if (state === checked) {
            checked = null
            selected = null
          }
          if (result.ok) {
            recovery = null
            submitMessage = `Submitted. Receipt ${result.receiptHash}.`
          } else if (result.refusal.code === "norn.submit.unknown") {
            recovery = { index, state }
            submitMessage = "The submission outcome is unknown. Recover its receipt before trying another assignment."
          } else {
            submitMessage = `Submission stopped (${result.refusal.code}).`
          }
          options.onSubmit?.(result)
          draw()
        }, () => {
          if (!active) return
          submitting = false
          recovery = { index, state }
          submitMessage = "Submission outcome is unknown. Check the action receipt before retrying."
          draw()
        })
      },
      state => {
        if (!active || recovering || state.recoverReceipt === undefined) return
        recovering = true
        draw()
        void state.recoverReceipt().then(result => {
          if (!active) return
          recovering = false
          if (result.ok) {
            recovery = null
            submitMessage = `Recovered submission receipt ${result.receiptHash}.`
          } else {
            submitMessage = `Receipt recovery is still unresolved (${result.refusal.code}). Retry the original receipt check.`
          }
          options.onSubmit?.(result)
          draw()
        }, () => {
          if (!active) return
          recovering = false
          submitMessage = "Receipt recovery is unavailable. Retry the original receipt check."
          draw()
        })
      })
      if (focused !== null) {
        const focusedIndex = /^(?:schedule|check|submit)-(\d+)$/u.exec(focused)?.[1]
        let fallback = focused
        if (focused.startsWith("schedule-") && focusedIndex !== undefined) fallback = "check-" + focusedIndex
        else if (focused.startsWith("check-") && focusedIndex !== undefined) {
          fallback = checked?.canRun ? "submit-" + focusedIndex : focused
        } else if (focused.startsWith("submit-")) fallback = recovery === null ? "status" : "recover"
        else if (focused === "recover" && recovery === null) fallback = "status"
        const find = (key: string) => root.querySelector('[data-capacity-control="' + key + '"]')
        const next = find(fallback) ?? find(focused)
        if (next && !next.disabled) next.focus()
        else find("status")?.focus()
      }
    }
  }
  const receive = (result: DecisionResult, report: ForecastHistoryReport | null = null, failed = false) => {
    if (result === current) {
      history = report
      archiveFailed = failed
      draw()
      return
    }
    preflightToken++
    history = report
    archiveFailed = failed
    current = result
    selected = null
    checked = null
    draw()
  }
  const stop = options.history
    ? trackCapacity(options.client, options.view, options.goal, options.history, receive)
    : options.client.watchCapacity(options.view, options.goal, receive)
  draw()
  return () => {
    if (!active) return
    active = false
    stop()
    ;(options.root as PanelElement).replaceChildren()
  }
}
