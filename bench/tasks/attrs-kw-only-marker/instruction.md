The Python project in `/app` writes classes for you from their annotated fields.

Add `attrs.KW_ONLY`, also as `attr.KW_ONLY`: a marker used as the annotation of a name, as in
`_: attrs.KW_ONLY`, that makes the fields after it in that class keyword-only, as
`dataclasses.KW_ONLY` does for dataclasses.

- The marked name is not a field. Fields before it, and the fields of other classes in the
  inheritance chain, are not affected.
- A field that sets `kw_only` itself keeps its setting.
- `dataclasses.KW_ONLY` works the same way.
- The annotation may be a string or a `typing.ForwardRef` naming the marker as `KW_ONLY`,
  `attr.KW_ONLY`, `attrs.KW_ONLY` or `dataclasses.KW_ONLY`, also with quotes around the name.
  Another name that merely starts like it is an ordinary annotation. Neither building the
  class nor `attrs.resolve_types` may change the string in `__annotations__`.
- A second marker in one class raises `TypeError`, with `KW_ONLY` in its message.
- A marked name that is assigned a `field()` raises `TypeError` with a message containing
  `KW_ONLY annotation '_' in 'C' is not a field`, for the name `_` in the class `C`.
- A `field_transformer` sees the fields with their final `kw_only` and may change it.

The existing tests must still pass.
