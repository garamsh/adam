The Go project in `/app` parses and compares version numbers.

Versions such as `controller-v0.40.2` carry a name in front, and are refused. Let a caller
name such a prefix:

- `WithPrefix(prefix string) Option` is a new option, and `NewVersion` takes any number of
  options after the version: `NewVersion(v, WithPrefix("controller-"))`.
- With the option, the version must start with the prefix, else `NewVersion` returns an error.
  What follows the prefix is parsed as a version is now.
- `Original()` returns the whole string that was given, `String()` the version without the
  prefix, and a new method `Prefix() string` the prefix, or `""` when none was given.
- The prefix plays no part in comparing versions.

Without the option nothing changes: such a string is still refused, by `NewSemver` too. The
existing tests must still pass.
