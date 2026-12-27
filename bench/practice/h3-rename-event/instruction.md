The TypeScript project in `/app` is an HTTP framework.

Rename the class `H3Event` to `H3Exchange`, everywhere: its declaration, every use in
`src/`, its export, and every mention in `docs/`, `examples/` and `README.md`. Keep no
alias under the old name. Names that only contain the old one, such as a type called
`H3EventContext`, stay as they are. Leave `CHANGELOG.md` and `MIGRATION.md` alone. The
tests, with the new name, must pass.
