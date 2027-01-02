//! The suite of the Link contract, played against the lamp of `examples/lamp.rs`, which is written with this
//! SDK alone.

use std::error::Error;

use adam_conformance_link::subject::Subject;
use adam_conformance_link::suite::device::CHECKS;

#[test]
fn a_part_written_with_the_sdk_passes_the_suite() -> Result<(), Box<dyn Error>> {
    // Cargo builds the examples before it runs the tests, in `examples` of a folder above the test program.
    let test = std::env::current_exe()?;
    let program = (test.ancestors())
        .map(|folder| folder.join("examples/lamp"))
        .find(|program| program.is_file())
        .ok_or("the example is not built")?;
    let subject = Subject {
        program,
        arguments: Vec::new(),
    };
    let failed: Vec<String> = std::thread::scope(|scope| {
        let running: Vec<_> = CHECKS
            .iter()
            .map(|check| (check.name, scope.spawn(|| check.pass(&subject))))
            .collect();
        running
            .into_iter()
            .filter_map(|(name, thread)| match thread.join() {
                Ok(Ok(())) => None,
                Ok(Err(why)) => Some(format!("{name}: {}", why.0)),
                Err(_) => Some(format!("{name}: the check panicked")),
            })
            .collect()
    });
    assert_eq!(failed, Vec::<String>::new());
    Ok(())
}
