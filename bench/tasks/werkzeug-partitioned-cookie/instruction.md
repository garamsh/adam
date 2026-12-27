The Python project in `/app` is a library for web applications.

Let `werkzeug.http.dump_cookie` make partitioned cookies (CHIPS): a new argument
`partitioned`, false by default. When it is true, the header ends with the attribute
`Partitioned`, after the other attributes, and the cookie is `Secure` whatever `secure` says,
so that `dump_cookie("foo", "bar", partitioned=True)` gives
`foo=bar; Secure; Path=/; Partitioned`. The existing tests must still pass.
