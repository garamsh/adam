The Python project in `/app` builds command-line interfaces.

An option made with `show_envvar=True` may name several environment variables as a list or
tuple. The hint in its error messages then prints the Python form of the sequence. It must
list the names instead, each in single quotes and separated by a comma and a space, as in
`(env var: 'FIRST', 'SECOND')`.

An empty `envvar` (an empty string or sequence) must count as no `envvar` at all: the
error hint names no variable, and the help text shows the automatic name from
`auto_envvar_prefix` where it applies, and otherwise none. The existing tests must still
pass.
