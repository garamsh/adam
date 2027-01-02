//! The program of the text brain: it takes what it inherited and hands it to the library.

use std::error::Error;

use adam_sdk::connection::Program;
use adam_sdk::link::Link;
use adam_sdk::start::Started;

fn main() -> Result<(), Box<dyn Error>> {
    // The key is in this process's memory, so nothing may read it from outside.
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)?;
    let started = Started::take()?;
    let key = started
        .key
        .ok_or("the start gave no key of the model's API")?;
    let given = adam_brain_llm::given(started.part)?;
    let program = Program {
        name: env!("CARGO_PKG_NAME").to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let link = Link::words(started.main, started.halt)?;
        adam_brain_llm::serve(link, program, &given, key.expose()).await?;
        Ok(())
    })
}
