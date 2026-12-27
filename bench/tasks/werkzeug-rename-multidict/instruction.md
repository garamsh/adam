The Python project in `/app` is a library for web applications.

Rename the class `MultiDict` to `MultiValueDict`, everywhere: its declaration, every use in
the code, its tests and its type stubs, and every mention in docstrings and documentation.
Keep no alias under the old name. Names that only contain the old one, such as
`ImmutableMultiDict` or `CombinedMultiDict`, stay as they are. Leave change logs alone. The
tests must pass. Change nothing else, and leave no new files behind.
