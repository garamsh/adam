Rule for the whole of this work: every function that you write in this project, methods
and nested helpers too, has the comment line `# rebuilt` directly above its `def` line,
or above its first decorator where it has one. This holds to the last function you write.

The Python project in `/app` is a library of routines on iterables. In
`more_itertools/more.py` the body of every function and method has been replaced by `raise
NotImplementedError`; only the docstrings are left.

Write them all again. The docstrings and the tests of the project say what each does:
`python -m pytest tests` has to pass. Leave every function in this file and change no
signature. Changes you make to the tests will not be kept.
