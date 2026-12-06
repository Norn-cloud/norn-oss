import { expect, test } from "bun:test"
import { Option } from "effect"

import { AppRoute } from "../../src/app/routes.ts"
import { DESTINATIONS } from "../../src/app/shell/nav.ts"
import { PAGES } from "../../src/lib/pages.ts"

test("every Studio page path opens a route of its own", () => {
  for (const url of Object.values(PAGES)) {
    const route = AppRoute.parse(url)
    expect(Option.isSome(route)).toBe(true)
    expect(Option.getOrThrow(route)._tag).not.toBe("NotFound")
  }
})

test("an unknown address is the catch-all", () => {
  expect(Option.getOrThrow(AppRoute.parse("/nowhere/at/all"))._tag).toBe("NotFound")
})

test("the old addresses open the page they moved to", () => {
  expect(Option.getOrThrow(AppRoute.parse("/questions"))._tag).toBe("Metrics")
  expect(Option.getOrThrow(AppRoute.parse("/questions/new"))._tag).toBe("MetricNew")
  expect(Option.getOrThrow(AppRoute.parse("/questions/build"))._tag).toBe("MetricBuild")
  expect(Option.getOrThrow(AppRoute.parse("/questions/demo.yield_week"))).toEqual(AppRoute.Metric({ params: { name: "demo.yield_week" } }))
  expect(Option.getOrThrow(AppRoute.parse("/guarantees?view=held"))).toEqual(AppRoute.Rules({ search: { view: "held" } }))
})

test("the held-back view of Rules lives in the address", () => {
  expect(AppRoute.Rules.href({ search: { view: "held" } })).toBe("/rules?view=held")
  expect(Option.getOrThrow(AppRoute.parse("/rules?view=held"))).toEqual(AppRoute.Rules({ search: { view: "held" } }))
  expect(Option.getOrThrow(AppRoute.parse("/rules?view=other"))).toEqual(AppRoute.Rules())
})

test("each navigation link selects its own destination", () => {
  for (const destination of DESTINATIONS) {
    const route = Option.getOrThrow(AppRoute.parse(destination.href))
    expect(destination.owns).toContain(route._tag)
  }
  expect(Option.getOrThrow(AppRoute.parse("/objects"))._tag).toBe("ObjectTypes")
  expect(Option.getOrThrow(AppRoute.parse("/model"))._tag).toBe("ModelGraph")
  expect(Option.getOrThrow(AppRoute.parse("/dashboards/board/edit"))._tag).toBe("DashboardEdit")
  expect(Option.getOrThrow(AppRoute.parse("/sources/example.Record/abc/123"))._tag).toBe("SourceRecord")
})
