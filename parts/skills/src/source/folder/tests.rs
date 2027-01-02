use std::fs;
use std::os::unix::fs::symlink;

use tempfile::TempDir;

use prost::Message as _;

use super::*;
use crate::source::MAX_LIST;

fn skill(folder: &Path, id: &str, text: &str) -> io::Result<()> {
    fs::create_dir_all(folder.join(id))?;
    fs::write(folder.join(id).join(FILE), text)
}

fn plain(name: &str, summary: &str) -> String {
    format!("---\nname: {name}\ndescription: {summary}\n---\nDo it so.\n")
}

fn ids(list: &SkillList) -> Vec<&str> {
    list.skills.iter().map(|skill| skill.id.as_str()).collect()
}

fn reason(folder: &Folder, id: &str) -> Option<ReadFailureReason> {
    folder.read(id).err().map(|failed| failed.reason)
}

#[test]
fn front_matter_is_read_as_yaml() {
    let folded = "---\r\nname: \"a: b\"\r\nlicense: x\r\nmetadata:\r\n  name: other\r\n\
                  description: >\r\n  Use it\r\n  often.\r\n---\r\nbody";
    let read = front_matter(folded);
    assert_eq!(read, Ok(("a: b".to_owned(), "Use it often.".to_owned())));
    for wrong in [
        "name: a\ndescription: b\n",
        "---\nname: a\ndescription: b\n",
        "---\nname: a\n---\n",
        "---\n: [\n---\n",
    ] {
        assert!(front_matter(wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn a_list_holds_each_folder_with_a_skill_in_the_order_of_the_ids() -> io::Result<()> {
    let dir = TempDir::new()?;
    skill(dir.path(), "b", &plain("same", "second"))?;
    skill(dir.path(), "a", &plain("same", "first"))?;
    skill(dir.path(), ".hidden", &plain("no", "no"))?;
    fs::create_dir(dir.path().join("empty"))?;
    fs::write(dir.path().join("note"), "no folder")?;
    let list = Folder::new(dir.path().to_owned())
        .list()
        .unwrap_or_default();
    assert_eq!(ids(&list), ["a", "b"]);
    assert_eq!(list.unread, "");
    Ok(())
}

#[test]
fn a_link_out_of_the_folder_is_not_followed() -> io::Result<()> {
    let dir = TempDir::new()?;
    let (root, outside) = (dir.path().join("root"), dir.path().join("outside"));
    skill(&outside, "secret", &plain("secret", "no"))?;
    skill(&root, "kept", &plain("kept", "yes"))?;
    symlink(outside.join("secret"), root.join("folder"))?;
    fs::create_dir(root.join("file"))?;
    symlink(
        outside.join("secret").join(FILE),
        root.join("file").join(FILE),
    )?;
    // A link that stays inside is followed.
    symlink(root.join("kept"), root.join("again"))?;
    let folder = Folder::new(root);
    let list = folder.list().unwrap_or_default();
    assert_eq!(ids(&list), ["again", "kept"]);
    assert!(list.unread.contains("file: ") && list.unread.contains("folder: "));
    for id in ["folder", "file"] {
        assert_eq!(reason(&folder, id), Some(ReadFailureReason::Unread), "{id}");
    }
    for id in ["../outside/secret", "..", ".", "", "nothing"] {
        assert_eq!(
            reason(&folder, id),
            Some(ReadFailureReason::NoSkill),
            "{id}"
        );
    }
    Ok(())
}

#[test]
fn what_cannot_be_read_is_told_and_is_not_absent() -> io::Result<()> {
    let dir = TempDir::new()?;
    skill(dir.path(), "bare", "no front matter")?;
    fs::create_dir_all(dir.path().join("inner").join(FILE))?;
    let folder = Folder::new(dir.path().to_owned());
    let list = folder.list().unwrap_or_default();
    assert!(list.skills.is_empty());
    assert!(list.unread.contains("bare: ") && list.unread.contains("inner: "));
    assert_eq!(reason(&folder, "bare"), Some(ReadFailureReason::Unread));
    let gone = Folder::new(dir.path().join("gone"));
    assert!(gone.list().is_err());
    assert_eq!(reason(&gone, "bare"), Some(ReadFailureReason::Unread));
    Ok(())
}

#[test]
fn a_long_text_is_cut_and_counted() -> io::Result<()> {
    let dir = TempDir::new()?;
    // The cut falls inside one of the characters of three bytes.
    let text = format!("{}{}", plain("long", "long"), "가".repeat(MAX_TEXT / 3));
    skill(dir.path(), "long", &text)?;
    let read = Folder::new(dir.path().to_owned()).read("long").ok();
    let read = read.map(|read| (read.text.len(), read.dropped_bytes));
    let (kept, dropped) = read.unwrap_or_default();
    assert!(kept <= MAX_TEXT && kept > MAX_TEXT - 3, "{kept}");
    assert_eq!(kept as u64 + dropped, text.len() as u64);
    Ok(())
}

#[test]
fn a_list_without_room_keeps_its_start_and_counts_the_rest() -> io::Result<()> {
    let dir = TempDir::new()?;
    let long = "d".repeat(MAX_SUMMARY);
    for number in 100..200 {
        skill(dir.path(), &number.to_string(), &plain("n", &long))?;
    }
    let list = Folder::new(dir.path().to_owned())
        .list()
        .unwrap_or_default();
    assert!(list.left_out > 0);
    assert_eq!(list.skills.len() + list.left_out as usize, 100);
    assert!(list.encoded_len() <= MAX_LIST);
    assert_eq!(list.skills.first().map(|s| s.id.as_str()), Some("100"));
    Ok(())
}
