The Rust project in `/app` is a macro that makes types of bit flags.

Give every type made by `bitflags!` a method `iter_equal_names(&self)`: an iterator of
`&'static str` over the names of all defined flags whose value is exactly the value of
`self`, in the order they are defined. Several names for one value are all given, a flag of
value zero is given for the empty value, and flags that are only parts of the value are not.
The existing tests must still pass.
