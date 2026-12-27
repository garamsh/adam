//! The fake node API of the tests as a server of its own, to run the plugin and the suites against:
//! `cargo run --example fake-node -- <folder>` prints its URL. Its token is `placeholder`.

#[path = "../tests/support/fake.rs"]
mod fake;

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let folder = std::env::args_os()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("the folder of the computer is needed"))?;
    let endpoint = fake::start(folder.as_ref()).await?;
    println!("{}", endpoint.url);
    std::future::pending().await
}
