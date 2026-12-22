import type { Model } from "highs"
import { breaks, hasSkill, inOrder, isAway, isOff, placeGroup, placeSlot, score, type AssignAim, type AssignBreak, type AssignCell, type AssignFix, type AssignGroup, type AssignOption, type AssignPhase, type AssignProblem, type AssignResult, type AssignStanding } from "../exact/assign-plan.ts"

type Runtime = { createModel(): Model; version: { string: string } }
type Term = [weight: number, column: string]
type Row = { name: string; terms: Term[]; low: number | null; high: number | null; group: AssignGroup }
type Limit = { aim: AssignAim; most: number }
type Loose = { kind: AssignFix["kind"] }
type Group = { key: string; name: string; places: number[]; day: number; shift: number; skill: number; starts: number; ends: number }
type Run = { status: string; solved: boolean; proved: boolean; impossible: boolean; cells: AssignCell[]; value: number; bound: number; gap: number; seconds: number; nodes: number; values: Map<string, number> }

const names: Record<number, string> = { 7: "Optimal", 8: "Infeasible", 9: "Unbounded or infeasible", 13: "Time limit", 14: "Iteration limit", 16: "Solution limit", 17: "Interrupted" }
const rounded = (value: number) => Math.round(value * 1e6) / 1e6

export class AssignModel {
  readonly groups: Group[]
  readonly rows: Row[] = []
  readonly binary = new Set<string>()
  readonly whole = new Map<string, number>()
  readonly aims = new Map<AssignAim, Term[]>()

  constructor(readonly p: AssignProblem, readonly loose: Loose | null = null, readonly ignored: ReadonlySet<string> = new Set()) {
    const named = new Map<string, number>()
    this.groups = [...Map.groupBy(p.places.map((place, at) => ({ ...place, at })), placeGroup)].map(([key, places]) => {
      const { day, shift, skill, starts, ends } = places[0]!
      return { key, name: "", places: places.map(place => place.at), day, shift, skill, starts, ends }
    }).sort((a, b) => a.starts - b.starts || a.skill - b.skill || a.ends - b.ends).map(group => {
      const slot = under(placeSlot(group)), times = (named.get(slot) ?? 0) + 1
      named.set(slot, times)
      return { ...group, name: times > 1 ? slot + "_" + times : slot }
    })
    this.build()
  }

  private add(rule: AssignGroup["rule"], name: string, terms: Term[], low: number | null, high: number | null, person = -1, at: Partial<Group> = {}) {
    const group = { rule, person, day: at.day ?? -1, shift: at.shift ?? -1, skill: at.skill ?? -1 }
    if (terms.length && !this.ignored.has(groupKey(group))) this.rows.push({ name, terms, low, high, group })
    if (!terms.length && low && !this.ignored.has(groupKey(group))) this.rows.push({ name, terms: [[1, "nobody"]], low, high, group })
  }

  private build() {
    const { p, loose } = this, base = new Map<string, number>()
    for (const cell of p.base) if (p.places[cell.place]) base.set(cell.person + ":" + placeGroup(p.places[cell.place]!), 1)
    const cost: Term[] = [], overtime: Term[] = [], changes: Term[] = [], wishes: Term[] = [], extra: Term[] = []
    for (const group of this.groups) {
      const able = p.people.filter(person => hasSkill(p, person.number, group.skill)).map((person): Term => [1, work(person.number, group.name)])
      if (loose?.kind === "open") { able.push([1, "open_" + group.name]); this.whole.set("open_" + group.name, group.places.length); extra.push([1, "open_" + group.name]) }
      this.add("cover", "cover_" + group.name, able, group.places.length, group.places.length, -1, group)
    }
    for (const person of p.people) {
      const n = person.number, mine = this.groups.filter(group => hasSkill(p, n, group.skill)), term = (group: Group, weight = 1): Term => [weight, work(n, group.name)]
      for (const group of mine) {
        this.binary.add(work(n, group.name))
        if (person.rate !== null) cost.push(term(group, person.rate * (group.ends - group.starts) * (10000 + (group.shift === p.nightShift ? p.nightBonus : 0)) / 600000))
        if (!base.has(n + ":" + group.key)) changes.push(term(group))
      }
      const away = mine.filter(group => isAway(p, n, group)), off = mine.filter(group => isOff(p, n, group) && !isAway(p, n, group))
      if (loose?.kind === "ask") extra.push(...off.map(group => term(group)))
      this.add("not_away", "leave_" + n, away.map(group => term(group)), null, 0, n)
      if (loose?.kind !== "ask") this.add("not_unavailable", "unavailable_" + n, off.map(group => term(group)), null, 0, n)
      this.add("rest_between_weeks", "between_weeks_" + n, mine.filter(group => group.starts < person.earliest || group.ends > person.latest).map(group => term(group)), null, 0, n)
      const seen = new Set<string>()
      for (const [index, first] of [...mine.keys()].map((_, at) => [at, mine[at]!] as const)) {
        const clash = mine.filter(group => group.starts <= first.starts && group.ends + p.rest > first.starts || group.starts === first.starts), key = clash.map(group => group.key).join()
        if (clash.length < 2 || seen.has(key)) continue
        seen.add(key)
        const terms = clash.map(group => term(group))
        if (loose?.kind === "rest") { const slack = `short_rest_${n}_${index}`; this.whole.set(slack, 1); terms.push([-1, slack]); extra.push([1, slack]) }
        this.add("enough_rest", `rest_${n}_${index}`, terms, null, 1, n)
        if (loose?.kind === "rest") this.add("enough_rest", `once_${n}_${index}`, clash.filter(group => group.ends > first.starts).map(group => term(group)), null, 1, n)
      }
      const hours = mine.map(group => term(group, group.ends - group.starts)), nights = mine.filter(group => group.shift === p.nightShift).map(group => term(group))
      if (loose?.kind === "hours") { hours.push([-60, "extra_hours_" + n]); this.whole.set("extra_hours_" + n, 168); extra.push([1, "extra_hours_" + n]) }
      if (loose?.kind === "nights" && nights.length) { nights.push([-1, "extra_nights_" + n]); this.whole.set("extra_nights_" + n, 7); extra.push([1, "extra_nights_" + n]) }
      this.add("weekly_hours", "hours_" + n, hours, null, person.most, n)
      this.add("night_limit", "nights_" + n, nights, null, person.nights, n)
      if (mine.length) {
        this.add("known_people", "overtime_" + n, [...mine.map(group => term(group, group.ends - group.starts)), [-1, "over_" + n]], null, person.contract, n)
        overtime.push([1, "over_" + n])
        if (person.rate !== null) cost.push([person.rate * p.overtime / 600000, "over_" + n])
      }
      const heavy = mine.filter(group => group.shift === p.nightShift || p.weekend.includes(group.day)).map(group => term(group))
      if (heavy.length) this.add("known_people", "share_" + n, [...heavy, [-1, "burden"]], null, 0, n)
    }
    this.whole.set("burden", 21)
    p.wishes.forEach((wish, at) => {
      const hit = this.groups.filter(group => hasSkill(p, wish.person, group.skill) && (wish.weekday === null || wish.weekday === group.day) && (wish.shift === null || wish.shift === group.shift))
      if (!hit.length) return
      const refused = "refused_" + at
      this.binary.add(refused)
      wishes.push([wish.strength, refused])
      if (wish.want) this.add("known_people", "wish_" + at, [...hit.map((group): Term => [1, work(wish.person, group.name)]), [1, refused]], 1, null, wish.person)
      else this.add("known_people", "wish_" + at, [...hit.map((group): Term => [1, work(wish.person, group.name)]), [-hit.length, refused]], null, 0, wish.person)
    })
    this.aims.set("cost", cost).set("overtime", overtime).set("changes", changes).set("wishes", wishes).set("burden", [[1, "burden"]])
    this.extra = extra
  }

  extra: Term[] = []

  text(aim: Term[], limits: Limit[] = []) {
    const sum = (terms: Term[]) => terms.map(([weight, column], at) => `${weight < 0 ? "-" : at ? "+" : ""} ${Math.abs(rounded(weight))} ${column}`).reduce<string[]>((lines, term, at) => { at % 8 ? lines[lines.length - 1] += " " + term : lines.push(term); return lines }, []).join("\n    ")
    const row = (name: string, terms: Term[], low: number | null, high: number | null) => ` ${name}: ${sum(terms)} ${low !== null && low === high ? "=" : low !== null ? ">=" : "<="} ${low ?? high}`
    const changes = this.aims.get("changes")!, cap = this.p.maxChanges
    const rows = [...this.rows.map(item => row(item.name, item.terms, item.low, item.high)),
      ...(cap !== null && changes.length && !this.loose ? [row("most_changes", changes, null, cap)] : []),
      ...limits.filter(limit => this.aims.get(limit.aim)!.length).map((limit, at) => row(`keep_${limit.aim}_${at}`, this.aims.get(limit.aim)!, null, limit.most))]
    return ["Minimize", " aim: " + (aim.length ? sum(aim) : "0 nobody"), "Subject To", ...rows, "Bounds", " nobody = 0",
      ...[...this.whole].map(([name, most]) => ` 0 <= ${name} <= ${most}`), "General", ...[...this.whole.keys()].map(name => " " + name), "Binary", ...[...this.binary].map(name => " " + name), "End", ""].join("\n")
  }

  cells(values: Map<string, number>): AssignCell[] {
    return inOrder(this.p.places, this.groups.flatMap(group => {
      const people = this.p.people.filter(person => (values.get(work(person.number, group.name)) ?? 0) > 0.5).map(person => person.number)
      const free = new Set(group.places), stays = this.p.base.filter(cell => free.has(cell.place) && people.includes(cell.person))
      for (const cell of stays) free.delete(cell.place)
      const rest = [...free]
      return people.flatMap(person => {
        const stay = stays.find(cell => cell.person === person), place = stay ? stay.place : rest.shift()
        return place === undefined ? [] : [{ person, place }]
      })
    }))
  }
}

const under = (key: string) => key.replaceAll("-", "_")
const work = (person: number, group: string) => `works_${person}_${group}`
export const groupKey = (group: AssignGroup) => [group.rule, group.person, group.day, group.shift, group.skill].join(":")

export function assignSolver(highs: Runtime, clock = () => performance.now()) {
  return function solve(p: AssignProblem, seconds = 10): AssignResult {
    const started = clock(), left = () => Math.max(0.05, seconds - (clock() - started) / 1000)
    let solves = 0, limited = false
    const spent = () => limited || clock() - started >= seconds * 1000 - 100
    const run = (model: AssignModel, aim: Term[], limits: Limit[] = [], budget = left()): Run => {
      const native = highs.createModel(), at = clock()
      try {
        native.options.set({ output_flag: false, time_limit: Math.min(budget, left()), mip_rel_gap: 0, mip_abs_gap: 1e-6, random_seed: 7 })
        native.readModel({ format: "lp", data: model.text(aim, limits) })
        const code = Number(native.run().modelStatus), info = (name: string) => Number(native.info.get(name))
        solves += 1
        limited ||= code === 13
        const solved = info("primal_solution_status") === 2, values = new Map<string, number>()
        if (solved) native.getSolution().colValue.forEach((value, column) => { if (Math.abs(value) > 1e-6) values.set(native.getColName(column), value) })
        return { status: names[code] ?? "Status " + code, solved, proved: code === 7, impossible: code === 8, cells: solved ? model.cells(values) : [], values,
          value: solved ? rounded(info("objective_function_value")) : NaN, bound: rounded(info("mip_dual_bound")), gap: info("mip_gap"), nodes: info("mip_node_count"), seconds: (clock() - at) / 1000 }
      } finally { native.dispose() }
    }
    const model = new AssignModel(p), money = p.people.every(person => person.rate !== null), spend: AssignAim = money ? "cost" : "overtime"
    const size = { variables: model.binary.size + model.whole.size + model.aims.get("overtime")!.length + 1, integers: model.binary.size + model.whole.size, rows: model.rows.length, entries: model.rows.reduce((sum, row) => sum + row.terms.length, 0),
      families: [...Map.groupBy(model.rows, row => row.group.rule === "known_people" ? "measure" as const : row.group.rule)].map(([rule, rows]) => ({ rule, rows: rows.length })) }
    const ends = (state: AssignResult["state"], more: Partial<AssignResult> = {}): AssignResult => ({ state, options: [], tradeoff: [], conflict: [], irreducible: false, timedOut: spent(), fixes: [], size, seconds: (clock() - started) / 1000, solves, engine: "HiGHS " + highs.version.string, method: "Mixed-integer linear program, branch and bound, one aim after another", model: model.text(model.aims.get(spend)!), ...more })
    const option = (id: AssignOption["id"], order: AssignAim[]): AssignOption | Run => {
      const phases: AssignPhase[] = [], limits: Limit[] = []
      let cells: AssignCell[] = [], first: Run | null = null
      for (const aim of order) {
        const found = run(model, model.aims.get(aim)!, limits)
        first ??= found
        if (!found.solved) break
        cells = found.cells
        phases.push({ aim, status: found.status, value: found.value, bound: found.bound, gap: found.gap, seconds: found.seconds, nodes: found.nodes })
        if (!found.proved) break
        limits.push({ aim, most: found.value + 1e-4 })
      }
      if (!phases.length) return first!
      const wrong = breaks(p, cells)
      if (wrong.length) throw Error("The solver returned a schedule that breaks " + wrong[0]!.rule)
      return { id, standing: phases.length === order.length && phases.every(phase => phase.status === "Optimal") ? "proved" : "found", gap: phases[0]!.gap, cells, score: score(p, cells), phases }
    }
    const options: AssignOption[] = []
    for (const [id, order] of [["cheapest", [spend, "changes", "wishes"]], ["calmest", ["changes", spend, "wishes"]], ["fairest", ["burden", "wishes", spend, "changes"]]] as const) {
      const made = option(id, [...order])
      if ("id" in made) options.push(made)
      else if (made.impossible) return { ...ends("impossible"), ...(tooFew(p, run, spend) ?? explain(p, run, left)), timedOut: spent(), seconds: (clock() - started) / 1000, solves }
    }
    if (!options.length) return ends("unknown")
    const low = options.find(item => item.id === "calmest"), cheap = options.find(item => item.id === "cheapest"), tradeoff: AssignResult["tradeoff"] = []
    if (money && low && cheap) {
      const span = cheap.score.changes - low.score.changes, steps = Math.min(5, Math.max(0, span - 1))
      const points = new Map([[low.score.changes, { cost: low.score.cost!, standing: low.standing, cells: low.cells }], [cheap.score.changes, { cost: cheap.score.cost!, standing: cheap.standing, cells: cheap.cells }]])
      for (let at = 1; at <= steps && left() > 0.3; at++) {
        const most = low.score.changes + Math.round(span * at / (steps + 1)), found = points.has(most) ? null : run(model, model.aims.get("cost")!, [{ aim: "changes", most }])
        if (found?.solved) { const made = score(p, found.cells), held = points.get(made.changes); if (!held || made.cost! < held.cost) points.set(made.changes, { cost: made.cost!, standing: found.proved ? "proved" : "found", cells: found.cells }) }
      }
      tradeoff.push(...[...points].map(([changes, point]) => ({ changes, ...point })).sort((a, b) => a.changes - b.changes).filter((point, at, all) => all.slice(0, at).every(item => item.cost > point.cost)))
    }
    return ends("solved", { options, tradeoff })
  }
}

type Why = Pick<AssignResult, "conflict" | "irreducible" | "fixes">
type Runner = (model: AssignModel, aim: Term[], limits?: Limit[], budget?: number) => Run

function tooFew(p: AssignProblem, run: Runner, spend: AssignAim): Why | null {
  if (p.maxChanges === null) return null
  const model = new AssignModel({ ...p, maxChanges: null }), found = run(model, model.aims.get("changes")!)
  if (!found.solved) return null
  const best = run(model, model.aims.get(spend)!, [{ aim: "changes", most: found.value + 1e-4 }])
  return { conflict: [], irreducible: found.proved, fixes: [{ kind: "changes", amount: Math.round(found.value), standing: found.proved ? "proved" : "found", cells: best.solved ? best.cells : found.cells, where: [], open: [] }] }
}

function explain(p: AssignProblem, run: Runner, left: () => number): Why {
  const free = { ...p, wishes: [], maxChanges: null }, all = [...new Map(new AssignModel(free).rows.filter(row => row.group.rule !== "known_people").map(row => [groupKey(row.group), row.group])).entries()]
  const fits = (active: ReadonlySet<string>) => {
    const found = run(new AssignModel(free, null, new Set(all.map(([key]) => key).filter(key => !active.has(key)))), [])
    return found.impossible ? false : found.solved ? true : null
  }
  let active = new Set(all.map(([key]) => key)), sure = fits(active) === false
  if (!sure) return { conflict: [], irreducible: false, fixes: [] }
  for (let size = Math.ceil(active.size / 2); size >= 1 && left() > 0.1; size = size === 1 ? 0 : Math.ceil(size / 2)) {
    for (let at = 0; at < active.size && left() > 0.1;) {
      const keys = [...active], next = new Set([...keys.slice(0, at), ...keys.slice(at + size)])
      if (next.size && fits(next) === false) active = next
      else at += size
    }
  }
  sure = [...active].every(key => left() > 0.1 && fits(new Set([...active].filter(item => item !== key))) === true)
  const fixes: AssignFix[] = []
  for (const kind of ["open", "hours", "nights", "ask", "rest"] as const) {
    const model = new AssignModel(free, { kind })
    if (!model.extra.length || left() <= 0.1) continue
    const found = run(model, model.extra)
    if (!found.solved || found.value < 0.5) continue
    const filled = new Set(found.cells.map(cell => cell.place)), open = p.places.map((_, at) => at).filter(at => !filled.has(at))
    fixes.push({ kind, amount: Math.round(found.value), standing: (found.proved ? "proved" : "found") satisfies AssignStanding, cells: found.cells, open, where: breaks(free, found.cells, open).filter((item): item is AssignBreak => item.rule !== "every_place_counted") })
  }
  return { conflict: all.filter(([key]) => active.has(key)).map(([, group]) => group), irreducible: sure, fixes }
}
