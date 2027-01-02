//! Which folders and sockets of a spec can be given to a box. The launcher is the wall and the core
//! refuses the same; this is where a person hears what to do instead.

use std::path::{Path, PathBuf};

use adam_contract::body::v1beta1::Spec;

use crate::Failure;

/// Refuses a place that is the folder of all bodies, is in it or holds it.
pub fn check(spec: &Spec, bodies: &Path) -> Result<(), Failure> {
    let bodies = resolved(bodies);
    for plugin in &spec.plugins {
        let boxes = plugin.r#box.iter().chain(&plugin.command_box);
        let folders = boxes.clone().flat_map(|boxed| &boxed.folders);
        let folders = folders.map(|folder| &folder.source);
        let sockets = boxes.flat_map(|boxed| &boxed.sockets);
        let sockets = sockets.map(|socket| &socket.source);
        for place in folders.chain(sockets).filter(|place| !place.is_empty()) {
            let real = resolved(Path::new(place));
            if real.starts_with(&bodies) || bodies.starts_with(&real) {
                return Err(Failure::new(format!(
                    "plugin {:?} cannot be given {place}: the folders of the bodies are in {}, and a box that reaches them has every right on the body. Name a folder below it that does not hold them, or leave `source` empty for a folder of the agent's own",
                    plugin.name,
                    bodies.display()
                )));
            }
        }
    }
    Ok(())
}

/// Follows the links of the part of `path` that exists.
fn resolved(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolved(parent).join(name),
        _ => path.to_owned(),
    }
}
