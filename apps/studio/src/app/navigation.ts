import { Router } from "@effect/ui"

import { AppRoute } from "./routes.ts"

export const AppNavigation = Router.navigable(AppRoute)
