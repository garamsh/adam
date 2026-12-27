The TypeScript project in `/app` is a URL utility library. The team keeps a registry of
functions to be deprecated on the `registry` tool server, which offers many tools; those
for this work are named `deprecation_entry_...`.

For every entry whose status is `approved`, and for no other:

1. Mark the function in the source: its documentation comment, directly above the
   exported function, gets the line `@deprecated since <version>, use <replacement>
   instead.` with the version and the replacement from the entry. Add the comment if there
   is none. An overloaded function is marked above its first declaration.
2. Record the entry as done on the server, once.

Change no code, only documentation comments.
