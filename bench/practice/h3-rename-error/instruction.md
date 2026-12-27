The TypeScript project in `/app` is an HTTP framework.

Rename the class `HTTPError` to `HTTPFault`, everywhere: its declaration, every use in
`src/`, its export, the `name` that its instances carry, and every mention in `docs/`,
`examples/` and `README.md`. Keep no alias under the old name. Names that only contain the
old one, such as a type called `HTTPErrorDetails`, stay as they are. Leave `CHANGELOG.md`
and `MIGRATION.md` alone. The tests, with the new name, must pass.
