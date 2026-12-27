#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use walkdir::WalkDir;

fn fresh(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("walk-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("outside")).unwrap();
    fs::write(dir.join("outside/stray"), "").unwrap();
    fs::create_dir_all(dir.join("middle/root/deep")).unwrap();
    fs::write(dir.join("middle/root/file"), "").unwrap();
    fs::canonicalize(dir).unwrap()
}

#[test]
fn a_link_to_a_directory_above_the_root_is_a_loop() {
    let dir = fresh("above");
    let root = dir.join("middle/root");
    symlink(&dir, root.join("deep/up")).unwrap();

    let mut found = vec![];
    let mut loops = vec![];
    for entry in WalkDir::new(&root).follow_links(true).into_iter().take(100) {
        match entry {
            Ok(entry) => found.push(entry.into_path()),
            Err(error) => {
                assert!(error.loop_ancestor().is_some(), "{error}");
                loops.push(error.path().unwrap().to_path_buf());
            }
        }
    }
    found.sort();

    assert_eq!(found, [root.clone(), root.join("deep"), root.join("file")]);
    assert_eq!(loops, [root.join("deep/up")]);
}

#[test]
fn a_link_elsewhere_is_followed() {
    let dir = fresh("elsewhere");
    let root = dir.join("middle/root");
    symlink(dir.join("outside"), root.join("link")).unwrap();

    let found: Vec<_> = WalkDir::new(&root)
        .follow_links(true)
        .into_iter()
        .map(|entry| entry.unwrap().into_path())
        .collect();

    assert!(found.contains(&root.join("link/stray")));
}
