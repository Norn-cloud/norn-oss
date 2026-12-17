# Python client

A Python client for a Norn cell, generated from the frozen OpenAPI document
(`../openapi/norn-api.openapi.json`). It is generated in CI and never checked
in, so it cannot drift from the document.

The generated package is `norn_client`; configure its client with the base URL
and bearer token for a running Norn cell. The package is generated from the
frozen OpenAPI document and is not published to a package index yet.

The historical v1 demos require an external `NORN_V1_CLI` executable with `init` and `dev` support. The current CLI targets v2.

## Generator

[`openapi-python-client`](https://github.com/openapi-generators/openapi-python-client)
0.30.0, MIT-licensed. Chosen because it is maintained (0.30.0 released
2026-11-07), permissive, deterministic (two runs over the same document are
byte-identical), and emits a typed client whose operations take an
authenticated client carrying the document's bearer scheme. The generator and
every package it installs are pinned by version and hash in
`requirements.txt` (compiled from `requirements.in`); the demo's environment is
pinned the same way in `examples/requirements.txt`.

Generation fails on any generator warning, and the result is type-checked with
mypy (`mypy.ini` names the one exemption, in the generator's fixed template).

## What `prepare.py` changes

The generator reads a derived copy of the document; the frozen document is
never edited. The copy differs only in names that become Python identifiers:

- operation tags such as `crate::object_routes` become module names
  (`actions`, `definitions`, `objects`, `questions`); an unmapped tag fails;
- an object or map schema nested inline in a `oneOf`/`anyOf` variant's
  property becomes a named component, because the generator otherwise names it
  twice and drops it (three schemas today).

Every wire shape is unchanged.
