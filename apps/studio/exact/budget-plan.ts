export type BudgetMonth = { month: string; budget: bigint; closed: boolean; actual: bigint }
export type BudgetLine = { line: string; label: string; position: number; income: boolean; months: readonly BudgetMonth[] }
export type LineForecast = { line: string; soFar: bigint; ahead: bigint; year: bigint; budget: bigint; passed: bigint; months: { month: string; actual: bigint | null; forecast: bigint | null; budget: bigint }[] }
export type StepUp = { line: string; label: string; value: bigint }

const whole = 10000n

export function changed(base: bigint, change: number): bigint {
  if (base < 0n || !Number.isSafeInteger(change) || change < -10000 || change > 10000) throw RangeError("A change must be between −100% and 100%")
  return (base * (whole + BigInt(change)) * 2n + whole) / (whole * 2n)
}

export function shared(total: bigint, weights: readonly bigint[]): bigint[] {
  const sum = weights.reduce((all, weight) => all + weight, 0n)
  if (total < 0n || weights.some(weight => weight < 0n) || (sum === 0n && total !== 0n)) throw RangeError("The total can’t be shared")
  let passed = 0n, given = 0n
  return weights.map(weight => {
    passed += weight
    const upTo = sum === 0n ? 0n : total * passed / sum, part = upTo - given
    given = upTo
    return part
  })
}

export const aheadOf = (line: BudgetLine) => line.months.reduce((sum, month) => month.closed ? sum : sum + month.budget, 0n)

export function forecastLine(line: BudgetLine, change: number): LineForecast {
  const open = line.months.filter(month => !month.closed), ahead = changed(aheadOf(line), change), parts = shared(ahead, open.map(month => month.budget))
  const soFar = line.months.reduce((sum, month) => month.closed ? sum + month.actual : sum, 0n)
  let next = 0
  return { line: line.line, soFar, ahead, year: soFar + ahead, budget: line.months.reduce((sum, month) => sum + month.budget, 0n),
    passed: line.months.reduce((sum, month) => month.closed ? sum + month.budget : sum, 0n),
    months: line.months.map(month => ({ month: month.month, budget: month.budget, actual: month.closed ? month.actual : null, forecast: month.closed ? null : parts[next++]! })) }
}

export function resultOf(lines: readonly BudgetLine[], forecasts: readonly LineForecast[]): LineForecast {
  const sign = (at: number) => lines[at]!.income ? 1n : -1n
  const add = (pick: (item: LineForecast) => bigint) => forecasts.reduce((sum, item, at) => sum + sign(at) * pick(item), 0n)
  const months = forecasts[0]?.months ?? []
  if (forecasts.some(item => item.months.length !== months.length || item.months.some((month, at) => month.month !== months[at]!.month || (month.actual === null) !== (months[at]!.actual === null))))
    throw Error("Every line needs the same months, closed at the same time")
  return { line: "", soFar: add(item => item.soFar), ahead: add(item => item.ahead), year: add(item => item.year), budget: add(item => item.budget), passed: add(item => item.passed),
    months: months.map((month, at) => ({ month: month.month, budget: add(item => item.months[at]!.budget),
      actual: month.actual === null ? null : add(item => item.months[at]!.actual!), forecast: month.forecast === null ? null : add(item => item.months[at]!.forecast!) })) }
}

export function stepsBetween(lines: readonly BudgetLine[], from: readonly bigint[], to: readonly bigint[]): StepUp[] {
  if (from.length !== lines.length || to.length !== lines.length) throw RangeError("Each line needs both amounts")
  return lines.map((line, at) => ({ line: line.line, label: line.label, value: (to[at]! - from[at]!) * (line.income ? 1n : -1n) }))
}
