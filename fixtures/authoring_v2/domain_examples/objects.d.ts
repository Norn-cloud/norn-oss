import type { Submission } from "./submission"

declare module "@norn/authoring/v2" {
  interface ObjectBindings {
    readonly "publishing.Submission": typeof Submission
  }
}
