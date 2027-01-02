# Explore a cell from Python

`explore_cell.py` is a notebook-style script (`# %%` cells). Against a local
development host it authenticates with the session token `norn dev` writes,
lists the cell's admitted definitions, reads each object type into a pandas
dataframe (following the page cursor to the end), and lists the links touching
one object. `../run-demo.ts` runs it in CI over a two-type project
(`demo-project/order.ts` added to the starter) seeded through the governed
action route.

## What a data person cannot do yet

- **No SQL and no bulk export.** Reads are typed routes only; there is
  no Arrow or Parquet export. A dataframe is built from paged JSON, at most 200
  rows a page. A sort covers at most 50,000 visible rows, or 10,000 matching rows
  when the query also has a filter.
- **No typed questions on the dev host.** The local development host declares
  no metrics, so `/v1/questions/...` refuses there; the demo does not use them.
- **No lineage without ingested data.** `/v1/objects/{type}/{id}/lineage`
  answers only for objects produced by a mapping from source data; nothing can
  ingest into a dev cell yet, so every object here returns 404 for it.
- **No real-source data.** Sources and sync are not connected to a cell yet.
- **No package index install.** The client is generated from a checkout; it is
  not published.
- **Local only.** A published host's tokens come from its identity service
  and live at most five minutes; this demo uses the dev host's session token.
