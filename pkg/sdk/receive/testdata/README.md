# Receiver test data

What the receiver's check of the Rust and of the Go SDK is tested with, so that both decide the same.

- `cases.json`: actions and what has to come of each. The receiver is in run `run`, its device 1 is `desk.device` of the case's kind, and it is time 1,000. An action names that run and device, has epoch 5, may start until 2,000 and has the key `k-1` and sending 1, unless the case says otherwise. `extra` is hexadecimal and added to the serialized arguments, `repeat` times where the case says so; `content_extra` is added to the content around them. `released_early` is the epoch of a release that came before the device had its number.
- `arm.binpb`: the package of the kind in `crates/adam-contract/tests/protos/`. A test in that crate fails when the two differ, and says how to write it again.
