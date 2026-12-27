The project in `/app` is a test framework for Bash.

A test file may register tests itself with `bats_test_function`. Two registrations whose
command and arguments are not the same are refused as duplicates when one of them is the
beginning of the other, such as `record_args` after `record_args --format plain`.

Fix it: two registrations are duplicates only when command and arguments are the same,
also when arguments hold spaces or glob characters or are empty. Real duplicates are
still refused, with `Duplicate test name(s)` in the message and no test run, whatever
`IFS` is at the time of registering, and `set -u` must not break registering. `bin/bats`
runs test files.
