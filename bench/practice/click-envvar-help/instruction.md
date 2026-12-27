The Python project in `/app` builds command-line interfaces.

An option made with `show_envvar=True` may name several environment variables as a list or
tuple. The hint in its error messages then prints the Python form of the sequence. It must
list the names instead, each in single quotes and separated by a comma and a space, as in
`(env var: 'FIRST', 'SECOND')`.

An empty `envvar` (an empty string or sequence) must count as no `envvar` at all, both in
the error hint and in the help text: the automatic name from `auto_envvar_prefix` is used
where it applies, and otherwise no variable is shown. The existing tests must still pass.
