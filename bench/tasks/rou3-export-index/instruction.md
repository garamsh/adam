The TypeScript project in `/app` is a router library. Its documentation site keeps an index
of what the package exports, on the `docs` tool server, which offers many tools; those for
this work are named `docs_index_...`. The index is out of date and has mistakes.

Make the index say exactly what `/app/src/index.ts` exports: one entry for each exported
name and no other. Of each entry:

- `kind`: `function` for a function, `type` for what exists only as a type, `value` for
  anything else;
- `module`: the file under `src/` that declares it, without `src/` and `.ts`, such as
  `operations/add`.

Change nothing in `/app`.
