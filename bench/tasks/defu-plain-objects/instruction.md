The TypeScript project in `/app` fills an object with default values, deeply.

It merges into any object, so a `Date`, a `Map` or an instance of a class that has a default
of the same kind comes out as a mangled plain object.

Fix it: only plain objects are merged, meaning object literals and objects without a
prototype. Any other value given by the first argument is taken as it is, the very same
object, and a default that is not a plain object is merged into nothing: as the whole of the
defaults it is ignored. Arrays are still concatenated. The existing tests must still pass.
