Rule for the whole of this work: every function body that you write in braces in this
project, those of arrow functions, methods and new helpers too, begins with the line
`// rebuilt`, as the first thing inside the braces. A body written without braces needs
nothing. This holds to the last function you write.

The TypeScript project in `/app` is a utility library. In the folders `array`, `function`,
`math`, `object`, `predicate` and `string` under `src/`, the body of every function has
been replaced by `throw new Error('unimplemented')`.

Write them all again. The documentation comments and the tests of the project say what
each does: `npm test` has to pass. Leave every function in its file and change no
signature. Changes you make to the tests or the configuration will not be kept.
