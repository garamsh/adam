The TypeScript project in `/app` lets a program register hooks and call them.

Its class `Hookable` carries more than many users need. Add a small class `HookableCore`,
exported beside it, that does not extend it and has only these methods, typed as those of
`Hookable` are:

- `hook(name, fn)` registers `fn` and returns a function that removes it again. An empty name
  or an `fn` that is not a function registers nothing.
- `removeHook(name, fn)` removes it.
- `callHook(name, ...args)` calls the hooks of the name in the order they were registered,
  each with `args` alone, and each only after a promise of the one before has settled. It
  returns a promise when a hook returned one, and otherwise, also with no hooks, nothing.

`Hookable` behaves as before. The existing tests of hooks must still pass.
