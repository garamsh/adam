//! The stability tests that block a release (docs/architecture/failure.md, "What has to pass"):
//! the script, what the fake model does, the judgement of a run, the faults put into a body, and
//! the body they are put into.

pub mod body;
pub mod check;
pub mod conversation;
pub mod disk;
pub mod fake;
pub mod fault;
pub mod link;
pub mod measure;
pub mod model;
pub mod needs;
pub mod rows;
pub mod script;
pub mod server;
pub mod stop;
pub mod subject;
pub mod tool_server;

/// What a helper of the tests returns when it cannot go on.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// How often a test does what it does: the short form on every pull request, the full numbers on
/// the commit that is released, which `run.sh` asks for.
pub fn times<T>(short: T, full: T) -> T {
    if std::env::var_os("ADAM_STABILITY_FULL").is_some() {
        full
    } else {
        short
    }
}

/// The programs and the fake model of one test, or everything that is missing for them.
pub fn stage() -> Result<(needs::Programs, fake::FakeModel), needs::Missing> {
    match (needs::Programs::given(), fake::FakeModel::start()) {
        (Ok(programs), Ok(model)) => Ok((programs, model)),
        (Err(mut missing), Err(more)) => {
            missing.0.extend(
                more.0
                    .into_iter()
                    .filter(|one| !missing.0.contains(one))
                    .collect::<Vec<_>>(),
            );
            Err(missing)
        }
        (Err(missing), Ok(_)) | (Ok(_), Err(missing)) => Err(missing),
    }
}
