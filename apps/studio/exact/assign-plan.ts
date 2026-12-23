export type AssignPlace = { day: number; shift: number; starts: number; ends: number; skill: number }
export type AssignPerson = { number: number; contract: number; most: number; nights: number; rate: number | null; earliest: number; latest: number }
export type AssignCell = { person: number; place: number }
export type AssignWish = { person: number; want: boolean; weekday: number | null; shift: number | null; strength: number }
export type AssignProblem = {
  people: AssignPerson[]; places: AssignPlace[]
  skills: { person: number; skill: number }[]
  away: { person: number; day: number }[]
  offs: { person: number; weekday: number; shift: number }[]
  wishes: AssignWish[]
  base: AssignCell[]
  rest: number; nightShift: number; weekend: readonly number[]; nightBonus: number; overtime: number
  maxChanges: number | null
}
export type AssignRule = "right_skill" | "not_away" | "not_unavailable" | "enough_rest" | "weekly_hours" | "night_limit" | "rest_between_weeks" | "one_person_per_place" | "every_place_counted" | "known_people"
export type AssignBreak = { rule: AssignRule; person: number; place: number; other: number; is: number; limit: number }
export type AssignScore = { cost: number | null; overtime: number; changes: number; burden: number; wishes: number; refused: number; missed: number; open: number }
export type AssignStanding = "proved" | "found"
export type AssignPhase = { aim: AssignAim; status: string; value: number; bound: number; gap: number; seconds: number; nodes: number }
export type AssignAim = "cost" | "overtime" | "changes" | "burden" | "wishes"
export type AssignOption = { id: "cheapest" | "calmest" | "fairest"; standing: AssignStanding; gap: number; cells: AssignCell[]; score: AssignScore; phases: AssignPhase[] }
export type AssignGroup = { rule: "cover" | AssignRule; person: number; day: number; shift: number; skill: number }
export type AssignFix = { kind: "open" | "hours" | "nights" | "rest" | "ask" | "changes"; amount: number; standing: AssignStanding; cells: AssignCell[]; where: AssignBreak[]; open: number[] }
export type AssignSize = { variables: number; integers: number; rows: number; entries: number; families: { rule: AssignGroup["rule"] | "measure"; rows: number }[] }
export type AssignResult = {
  state: "solved" | "impossible" | "unknown"
  options: AssignOption[]; tradeoff: { changes: number; cost: number; standing: AssignStanding; cells: AssignCell[] }[]
  conflict: AssignGroup[]; irreducible: boolean; timedOut: boolean; fixes: AssignFix[]
  size: AssignSize; seconds: number; solves: number; engine: string; method: string; model: string
}

export const placeSlot = (place: AssignPlace) => `${place.day}-${place.shift}-${place.skill}`
export const placeGroup = (place: AssignPlace) => `${placeSlot(place)}-${place.starts}-${place.ends}`
export function placeSeats(places: readonly AssignPlace[]) {
  const taken = new Map<string, number>()
  return places.map(place => {
    const slot = placeSlot(place), seat = taken.get(slot) ?? 0
    taken.set(slot, seat + 1)
    return slot + ":" + seat
  })
}
export const hasSkill = (p: AssignProblem, person: number, skill: number) => p.skills.some(item => item.person === person && item.skill === skill)
export const isAway = (p: AssignProblem, person: number, place: AssignPlace) => p.away.some(item => item.person === person &&
  (item.day === place.day || (item.day === place.day + 1 && place.ends > (place.day + 1) * 1440)))
export const isOff = (p: AssignProblem, person: number, place: AssignPlace) => p.offs.some(item => item.person === person && item.weekday === place.day && item.shift === place.shift)
export const inOrder = (places: AssignPlace[], cells: readonly AssignCell[]) => [...cells].sort((a, b) => a.person - b.person || places[a.place]!.starts - places[b.place]!.starts || a.place - b.place)

const asked = (wish: AssignWish, place: AssignPlace) => (wish.weekday === null || wish.weekday === place.day) && (wish.shift === null || wish.shift === place.shift)
export const wishRefusal = (wish: AssignWish, places: AssignPlace[]) => {
  const met = places.some(place => asked(wish, place))
  return wish.want ? !met : met
}

export function breaks(p: AssignProblem, cells: readonly AssignCell[], gaps: readonly number[] = []): AssignBreak[] {
  const found: AssignBreak[] = [], people = new Map(p.people.map(person => [person.number, person])), seen = new Set<number>()
  const add = (rule: AssignRule, cell: AssignCell, other = -1, is = 0, limit = 0) => { found.push({ rule, person: cell.person, place: cell.place, other, is, limit }) }
  const known = inOrder(p.places, cells.filter(cell => {
    if (people.has(cell.person) && p.places[cell.place]) return true
    add("known_people", cell)
    return false
  }))
  let last: AssignCell | null = null, minutes = 0, nights = 0
  for (const cell of known) {
    const person = people.get(cell.person)!, place = p.places[cell.place]!
    if (seen.has(cell.place)) add("one_person_per_place", cell)
    seen.add(cell.place)
    if (!hasSkill(p, cell.person, place.skill)) add("right_skill", cell)
    if (isAway(p, cell.person, place)) add("not_away", cell)
    if (isOff(p, cell.person, place)) add("not_unavailable", cell)
    if (place.starts < person.earliest || place.ends > person.latest) add("rest_between_weeks", cell)
    const same = last?.person === cell.person
    minutes = (same ? minutes : 0) + place.ends - place.starts
    nights = (same ? nights : 0) + (place.shift === p.nightShift ? 1 : 0)
    if (same) {
      const rest = place.starts - p.places[last!.place]!.ends
      if (rest < p.rest) add("enough_rest", cell, last!.place, rest, p.rest)
    }
    if (minutes > person.most) add("weekly_hours", cell, -1, minutes, person.most)
    if (place.shift === p.nightShift && nights > person.nights) add("night_limit", cell, -1, nights, person.nights)
    last = cell
  }
  const open = p.places.length - seen.size - new Set(gaps.filter(gap => p.places[gap] && !seen.has(gap))).size
  if (open !== 0) found.push({ rule: "every_place_counted", person: -1, place: p.places.findIndex((_, at) => !seen.has(at) && !gaps.includes(at)), other: -1, is: seen.size, limit: p.places.length })
  return found
}

export const kept = (p: AssignProblem, cells: readonly AssignCell[]) => {
  const count = (list: readonly AssignCell[]) => list.reduce((sum, cell) => {
    const place = p.places[cell.place]
    if (place) sum.set(cell.person + ":" + placeGroup(place), (sum.get(cell.person + ":" + placeGroup(place)) ?? 0) + 1)
    return sum
  }, new Map<string, number>())
  const base = count(p.base)
  return [...count(cells)].reduce((sum, [key, times]) => sum + Math.min(times, base.get(key) ?? 0), 0)
}

export function score(p: AssignProblem, cells: readonly AssignCell[]): AssignScore {
  const byPerson = Map.groupBy(cells.filter(cell => p.places[cell.place]), cell => cell.person)
  let cost: number | null = 0, overtime = 0, burden = 0
  for (const person of p.people) {
    const places = (byPerson.get(person.number) ?? []).map(cell => p.places[cell.place]!)
    const worked = places.reduce((sum, place) => sum + place.ends - place.starts, 0), extra = Math.max(0, worked - person.contract)
    const night = places.reduce((sum, place) => sum + (place.shift === p.nightShift ? place.ends - place.starts : 0), 0)
    overtime += extra
    burden = Math.max(burden, places.filter(place => place.shift === p.nightShift || p.weekend.includes(place.day)).length)
    cost = cost === null || person.rate === null ? null : cost + person.rate * (worked * 10000 + extra * p.overtime + night * p.nightBonus)
  }
  const refused = p.wishes.filter(wish => wishRefusal(wish, (byPerson.get(wish.person) ?? []).map(cell => p.places[cell.place]!)))
  return { cost: cost === null ? null : Math.round(cost / 600000), overtime, changes: cells.length - kept(p, cells), burden, wishes: p.wishes.length, refused: refused.length, missed: refused.reduce((sum, wish) => sum + wish.strength, 0), open: p.places.length - new Set(cells.map(cell => cell.place)).size }
}

export type AssignUnplaced = { person: number; fits: boolean; way: string; changes: number; now: number; minutes: number; contract: number; saves: number | null }
export function unplaced(p: AssignProblem, result: AssignResult, shown: readonly AssignCell[]): AssignUnplaced[] {
  const now = score(p, shown), worked = (cells: readonly AssignCell[], person: number) => cells.reduce((sum, cell) => sum + (cell.person === person ? p.places[cell.place]!.ends - p.places[cell.place]!.starts : 0), 0)
  const ways = [...result.options.map(item => ({ way: item.id as string, cells: item.cells })), ...result.tradeoff.map(item => ({ way: "c" + item.changes, cells: item.cells }))].map(item => ({ ...item, score: score(p, item.cells) }))
  return p.people.filter(person => person.contract > 0 && !shown.some(cell => cell.person === person.number)).map(person => {
    const fits = p.places.some((_, place) => breaks(p, [{ person: person.number, place }]).every(item => item.rule === "every_place_counted"))
    const best = ways.map(item => ({ ...item, minutes: worked(item.cells, person.number) })).filter(item => item.minutes > 0)
      .sort((a, b) => Math.min(b.minutes, person.contract) - Math.min(a.minutes, person.contract) || a.score.changes - b.score.changes || (a.score.cost ?? 0) - (b.score.cost ?? 0))[0]
    return { person: person.number, fits, way: best?.way ?? "", changes: best?.score.changes ?? 0, now: now.changes, minutes: best?.minutes ?? 0, contract: person.contract, saves: !best || now.cost === null || best.score.cost === null ? null : now.cost - best.score.cost }
  })
}
