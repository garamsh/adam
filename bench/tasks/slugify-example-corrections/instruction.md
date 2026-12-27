The Python project in `/app` turns text into slugs. A support knowledge base on the
`knowledge` tool server documents examples of its function `slugify`, and some of the
documented results are wrong. The server offers many tools; those for this work are
named `example_...`.

Check every example against the code in `/app`: call `slugify` with the example's `text`
and its `arguments` as keyword arguments. For each example whose documented result
differs from what the code gives, record the code's result with `example_correct`, once.
Do not touch the examples that are right. Change nothing in `/app`.
