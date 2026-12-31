---
name: norn-ui-authoring
description: Use when adding, changing or reviewing any Norn screen, including app views, the shared Exact and Forma renderer, the shell, artifacts, the company map and the agent overlay. Covers layout, component choice, states, performance and visual verification.
---

# Build Norn screens

Check which controls the installed renderer supports. The map and agent overlay sections describe design requirements for those features wherever implemented.

- **App authors** follow [norn-authoring](../norn-authoring/SKILL.md), declare `Norn.view` and use typed screen builders from the installed renderer. Use `Norn.page` only if the pinned SDK and renderer support the page, source and controls. Do not write `.contract` or `.forma` files, React, HTML or a login. A missing control is a shared gap to record.
- **Renderer maintainers** change the shared components in `apps/studio/exact`. Read `DESIGN.md` and `apps/studio/README.md` first. Reuse `registry.contract`, `controls.contract` and the tokens in `app.forma`.

Business rules stay in the model. A screen shows what the cell allows. It never decides it.

The rules for requests, refusals, feeds and process drawings are in `.ael/ui.k`. An app with its own contracts runs the same check on its own folder. Add `--write` once to create its budget, and `--list` to see every finding:

```sh
bun <engine>/apps/studio/scripts/check-screen-states.ts --contracts exact --scripts scripts --model model.json --budget screen-states.budget.json --spec .ael/ui.k
```

`--model` takes the output of `norn compile .` or a project folder. `--spec` adds the app's own `ScreenExemption` list and may be left out. `--bindings` names the file that declares binding effects. The default is `binding-admission.ts` in the scripts folder, and without that file every binding counts as a request.

## Layout

- **Ground, rail, two islands.** The rail sits on the ground. A collection opens as two islands for list and detail at about **1:2**, with the list between 300 and 360px. Each island has one 48px header row.
- **The grey frame is 1:3:1.** A grey title strip, a white panel at least three strips tall, and a grey footer strip. Use it for dialogs, approvals and previews. Allow one per view and never nest it.
- **Inside a white panel use hairlines.** No border inside a border, no shadow inside a frame, no tinted card inside a tinted card.
- **One filled button per view.** Controls inside a container sit flush. Standalone controls may have light depth.
- **Detail shows** identity, one visual, about six facts, one primary action and a timeline. The rest opens on demand.

## Hierarchy

A **space** is a place of work. It lists tiles, then pages, then pinned artifacts, then threads. Business spaces come first. Administration follows a divider and appears only for people who can open it.

A **channel** groups threads. A **thread** belongs to one record or topic and is the same thread wherever it is opened. An **artifact** is anything that can be opened and pinned, whether shipped or generated. Show its maker and age, not its category. Its preview is a real miniature rendered as the viewer.

## Choose by data shape

Check `apps/studio/exact/cardinality.ts` before choosing. The number of rows today does not matter.

| Data | Use |
|---|---|
| One value | figure |
| Small declared set | pill switch, at most four by default |
| Open collection | list and detail, with table, board, calendar or map as alternatives |
| Log or history | timeline |
| Relationships | graph, at most 60 nodes by default. Group the rest |
| Document | viewer with evidence boxes |

An object keeps one icon and one color everywhere. Status colors are separate. Any figure can open "Where did this come from?".

## Map

- Stations have fixed positions. Layers change color, width and figures, never layout.
- Draw belts from recorded events. **Nothing moves unless something moved.**
- Zoom changes what a node represents. It does not add unlimited nodes.
- Past views show only what events can reconstruct. Say "not recorded" for the rest and turn actions off.
- What-if is a mode with its own banner. Live data stays untouched until approval.
- Offer the same content as a list for keyboard, screen reader and phone.

## Agent overlay

- The agent calls typed tools. Its cursor shows what it did, ignores pointer events and never clicks.
- Marks point at a station, belt, record field or evidence box by identity. Never accept coordinates from a model. Drop marks the viewer may not read.
- Use boxes, one-sentence callouts and paths, three at most. A number must cite the step that produced it.
- Any click, key or scroll gives the person the view. The agent takes it back only when asked. `Esc` stops the run.
- The agent can propose, never commit. Approval has no countdown, repeats preflight and refuses the person who asked.

## Copy and states

Use short, plain labels in sentence case. Buttons name the result. Errors say what happened and what to do next. Cover loading, empty, offline, withheld, refused, stale and pending. Never show zero or sample data for something that failed to load. Support Arabic with mirrored layout, both themes and reduced motion.

## Performance

- Target 60 frames per second with p95 frame time at or under 16.7 ms while panning, zooming and scrubbing.
- Animate only transform and opacity. Read geometry when layout changes, not per frame.
- A `scroll=` action that changes state lays out that frame. Store the threshold crossed, not the offset or zoom.
- Draw many moving marks in one canvas. Keep interactive items as real controls.
- Follow live reads rather than polling. Load heavy views on first use.
- Do not inject DOM or style compiled output. Do not raise a budget file to pass a check.
- For renderer changes compare compressed sizes from production builds in CI.

## Verify

1. For an app run `norn check` from the project root. For shared renderer changes run `bun run check` and `bun run ui` in `apps/studio` in CI.
2. Open the real screen with a signed session. Capture 1280 and 390 wide, light and dark, plus Arabic if text changed.
3. **Look at every capture.** Check hierarchy, alignment, clipped text, covered controls and empty space. Fix and capture again.
4. Complete the action, reload, and try it as someone without permission. Compare the numbers with their source.
5. Record a trace for motion or load claims.

Use the agent's shared browser for this. Scripted Playwright sweeps belong in the renderer's CI. Apps have no CI. Prefer a `ui.*` law, a type or a lint to an example test.

A screenshot establishes appearance only. Report behavior, permissions and performance separately, each with its evidence.
