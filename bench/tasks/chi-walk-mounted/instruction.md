The Go project in `/app` is an HTTP router.

`Routes()` and `Walk` leave out a handler that is registered on the same pattern as a mounted
router. After `r.Route("/bar", ...)` and `r.Get("/bar", h)` on one router, `GET /bar` is
served, yet neither lists it.

Fix it: every handler the user registered is listed, such a one included. The handler that
mounting installs on its own pattern is not the user's and must not be listed: for the
example, the entry of `Routes()` for `/bar` has no `SubRoutes` and only the methods the user
registered. A mounted router with nothing else on its pattern is still listed as the single
entry `/pattern/*`, with its `SubRoutes`. The existing tests must still pass.
