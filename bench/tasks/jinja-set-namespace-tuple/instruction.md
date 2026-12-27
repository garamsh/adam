The Python project in `/app` is a template engine.

`{% set ns.a = 1 %}` assigns to an attribute of a `namespace`, but several targets at once
do not work with attributes: `{% set ns.a, ns.b = 1, 2 %}` is a syntax error.

Make namespace attributes work as targets wherever a `set` takes several, mixed with
plain names. If any attribute target of an assignment belongs
to something that is not a namespace, rendering raises `TemplateRuntimeError` with the
message `cannot assign attribute on non-namespace object`, and that object is left as it
was. `pytest` runs the tests; those in `tests/test_core_tags.py` must still pass.
