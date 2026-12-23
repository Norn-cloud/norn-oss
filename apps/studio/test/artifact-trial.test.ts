import { test } from "bun:test"
import { checkStudioArtifacts } from "../scripts/check-studio-artifacts.ts"

test("saved items", checkStudioArtifacts, 600000)
