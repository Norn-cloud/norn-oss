type Act = (action: string, ids: Record<string, string>, input: Record<string, unknown>, key: string) => Promise<void>
const currency = "USD"
const dated = (day: number) => new Date(day * 86_400_000).toISOString().slice(0, 10)
const cents = (amount: number) => (amount / 100).toFixed(2)

export async function seed(as: (person: string) => Promise<{ act: Act }>, now: Date) {
  const { act } = await as("sam"), review = await as("kim"), today = Math.floor(now.getTime() / 86_400_000)
  const growers = [["north-beds", "North Beds", "555 0100"], ["pond-side", "Pond Side", "555 0101"]] as const
  for (const [id, display_name, phone] of growers) await review.act("garden.add_grower", { grower: id }, { id, display_name, phone, currency }, id)
  const crops = ["Beans", "Carrots", "Mint", "Peppers", "Squash", "Tomatoes"]
  for (const [at, crop] of crops.entries()) {
    const planting = "PL-" + (101 + at), grower = growers[at % growers.length]![0]
    const step = (action: string, revision: number, ids = {}, by = act) => by("garden." + action, { planting, step: `${planting}-${revision}`, ...ids }, { previous: revision - 1 }, `${planting}-${revision}`)
    await act("garden.new_planting", { grower, planting, step: planting + "-1" }, { reference: planting, crop, beds: 4 + at * 3, bed_cost: cents(1250 + at * 335), currency }, planting)
    if (at > 0) await step("submit_planting", 2)
    if (at > 2) await step(at === 5 ? "decline_planting" : "agree_planting", 3, at === 5 ? {} : { grower }, review.act)
  }
  await act("garden.set_rate", { rate: "main" }, { site: "Main gate", visits_per_helper: 4, currency, helper_cost: "36.00", change_cost: "6.00" }, "rate")
  for (let at = 0; at < 7; at++) await act("garden.open_day", { day: "day-" + at }, { date: dated(today + at), day: today + at, planned: 2, available: 5 }, "day-" + at)
  for (let at = 0; at < 56; at++) for (let visit = 0; visit < 4 + at % 7; visit++)
    await act("garden.record_visit", { visit: `v-${at}-${visit}` }, { reference: `v-${at}-${visit}`, day: today - 56 + at }, `v-${at}-${visit}`)
  const lines = [["fees", "Member fees", true, 90_000], ["seeds", "Seeds and soil", false, 40_000]] as const
  for (const [position, [line, label, income, month]] of lines.entries()) for (let at = 0; at < 12; at++) await act("garden.open_line", { row: `${line}-${at}` }, {
    line, label, position, income, currency, budget: cents(month), closed: at < 7, actual: at < 7 ? cents(month + (at - 3) * 500) : "0.00",
    month: new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - 7 + at, 1)).toISOString().slice(0, 10) }, `${line}-${at}`)
  for (const [position, [name, change]] of ([["Expected", 0], ["Dry season", -1000]] as const).entries()) {
    await act("garden.open_plan", { plan: "plan-" + position }, { name, position }, "plan-" + position)
    for (const [line, , , month] of lines) await act("garden.open_assumption", { plan: "plan-" + position, assumption: `${position}-${line}` }, {
      line, currency, base: cents(month * 5), low: -3000, high: 3000, change, forecast: cents(month * 5 * (10_000 + change) / 10_000) }, `${position}-${line}`)
  }
  return `${crops.length} plantings`
}
