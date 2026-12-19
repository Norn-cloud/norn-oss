# Norn UI

[Exact Studio](apps/studio/README.md) contains the desktop UI, preview tools and examples.
Use the [Forma theme](apps/studio/exact/app.forma) for tokens and the
[component registry](apps/studio/exact/registry.contract) for shared controls.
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
