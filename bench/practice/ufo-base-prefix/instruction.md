The TypeScript project in `/app` is a URL utility library.

`withBase` and `withoutBase` take any path that starts with the letters of the base to be
under that base. With the base `/admin`, the path `/admin-panel` is left alone by
`withBase` and cut apart by `withoutBase`, although it is not under `/admin`.

Fix both: a path is under a base only if it is the base itself, or the base followed by
`/` or by `?`. The existing tests must still pass.
