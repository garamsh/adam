The TypeScript project in `/app` is a library of utility functions.

Add a function `inRange` to `src/number.ts` and export it from the package:

- `inRange(number, start, end)` says whether `number` lies between the two bounds. The
  lower one belongs to the range and the higher one does not. The bounds may be given in
  either order.
- `inRange(number, end)` is the same with 0 as the other bound.
- When an argument that was given is not of the type `number`, the answer is `false`.
  A third argument of `undefined` counts as not given.

`yarn jest` runs the tests, and the existing ones must still pass.
