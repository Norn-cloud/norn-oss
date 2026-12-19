# Norn UI

## Author an app

Declare objects, scoped actions and views with `@norn/authoring/v2`. Reuse an existing signed-in surface. A native `Norn.view` defines a read. Use typed screen builders from the installed renderer. Only use `Norn.page` when both the SDK and the renderer support that declaration, its source and its controls. Check the actual renderer binding before offering the page. A successful domain check alone does not publish an arbitrary page.

Use editable [packs](packs/README.md) and supported typed components. App authors do not write raw Exact `.contract` or `.forma` files, build a frontend or add a login. If a necessary control or binding is missing, record it as a shared renderer gap.

## Maintain the renderer

[Exact Studio](apps/studio/README.md) contains the desktop shell, preview tools and examples. Its maintainers use the [Forma theme](apps/studio/exact/app.forma) for tokens and the [component registry](apps/studio/exact/registry.contract) for shared controls.

Use the [review components](apps/studio/REVIEW.md) for searchable queues, source
comparisons, explicit decisions and drafts. Use a summary when the original
is unavailable. A missing location cannot support a source highlight.

Keep depth in illustrated app marks and floating overlays. Use flat controls, a clear focus indicator
and [Lucide utility icons](apps/studio/REVIEW.md#icons-and-depth) for navigation and actions.

Keep spaces, pinned apps and declared destinations in the shell. Put records in the page.
Choose a presentation from the [binding cardinality](apps/studio/exact/cardinality.ts)
before fetching data. An empty page and a page with three records are both collections.
Use a list with details, table, gallery, picker or bounded graph for a collection.
Reserve inline controls for small declared sets.

Derive ontology edges from in-scope declarations. Keep each object's color across views.
Label the direction of each relationship and attach both ends to visible nodes.
Keep history, field evidence and mapping definitions distinct. Missing evidence cannot
establish a field's origin. Never replace a failed authenticated read with sample data.
