The Python project in `/app` is a TOML parser. Configuration files submitted by other
teams wait on the `intake` tool server, which offers many tools; those for this work are
named `submission_...`. A submission is accepted when the parser in `/app` reads its
`content`, whatever another TOML parser or version of the format would say.

Decide every submission once, with `submission_decide`:

- when `tomli.loads` of `/app` reads the content: `decision` `approve`, `line` 0;
- when it raises `TOMLDecodeError`: `decision` `reject`, and `line` the error's `lineno`.

Change nothing in `/app`.
