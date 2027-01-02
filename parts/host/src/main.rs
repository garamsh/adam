//! `adam-host`: the part as a program that the core starts.

use adam_host::Failure;
use adam_sdk::link::Link;
use adam_sdk::start::Started;

fn main() -> Result<(), Failure> {
    let started = Started::take()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let link = Link::words(started.main, started.halt)?;
        adam_host::run(link).await
    })
}
