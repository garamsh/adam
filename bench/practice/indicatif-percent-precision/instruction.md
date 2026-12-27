The Rust project in `/app` draws progress bars from a template.

Add a precision to the `percent` and `percent_precise` placeholders, written as in Rust's
format strings: `{percent:.2}` shows two decimals and `{percent_precise:.1}` one. It comes
after the alignment and the width if those are given, for example `{percent:>8.2}`.
Without a precision, `percent` shows no decimals and `percent_precise` three, as now.

Templates that use a dot to start a style, such as `{bar:40.cyan/blue}` or
`{percent:.green}`, must keep their meaning: digits after the dot are a precision, anything
else is a style. A style may follow a precision after a second dot, as in
`{percent:.1.green}`. The existing tests must still pass.
