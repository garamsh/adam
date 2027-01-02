//! The checks of the kind `skills`, as a core that has a part's `skills` device. The source is a folder of the
//! check's own, and the part is told its path in the setting `folder`, or in any setting whose value holds
//! `{skills}`.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_kinds::skills::{
    KIND, Read, ReadEnd, ReadFailure, ReadFailureReason, SkillList, action, stream,
};
use adam_link::report::What;
use adam_link::{Ended, Outcome as Ends, Why};
use prost::Message as _;

use super::brain::Brain;
use crate::check::{Failure, Outcome, ensure};
use crate::part::Part;

/// One rule of the kind.
pub type Check = crate::check::Check<Part>;

/// All of them.
pub const CHECKS: [Check; 13] = [
    Check {
        name: "it lists each skill with when to use it",
        run: lists,
    },
    Check {
        name: "a read gives the whole text, and the same again",
        run: reads,
    },
    Check {
        name: "an id that no skill has is a failure",
        run: no_skill,
    },
    Check {
        name: "what cannot be read is told and is not said to be missing",
        run: unread,
    },
    Check {
        name: "a link out of the source is not followed",
        run: link_out,
    },
    Check {
        name: "a text that is cut says how much was left out",
        run: long,
    },
    Check {
        name: "the list is told anew when a skill changes",
        run: renewed,
    },
    Check {
        name: "the same sending again gets the same end",
        run: twice,
    },
    Check {
        name: "no end says of itself that it may be followed",
        run: says_no_trust,
    },
    Check {
        name: "a halt is answered",
        run: halted,
    },
    Check {
        name: "an action that may not start is refused",
        run: refused,
    },
    Check {
        name: "the erasure of an unknown conversation is answered",
        run: erase_unknown,
    },
    Check {
        name: "the part ends when its core goes",
        run: core_goes,
    },
];

/// The text of the skill `alpha`.
const ALPHA: &str =
    "---\nname: Alpha\ndescription: Use it for the first letter.\n---\nSay alpha.\n";

/// A brain with the `skills` device of a part.
struct Desk {
    brain: Brain,
    device: u32,
    number: u64,
    /// The folder of the skills.
    skills: PathBuf,
}

/// Writes `<skills>/<id>/SKILL.md`.
fn write(skills: &Path, id: &str, text: &str) -> Outcome {
    let folder = skills.join(id);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("SKILL.md"), text)?;
    Ok(())
}

impl Desk {
    /// With the skill `alpha`, and what `more` puts in the folder before the part starts.
    fn new(
        part: &Part,
        folder: &Path,
        more: impl FnOnce(&Path) -> Outcome,
    ) -> Result<Self, Failure> {
        let skills = folder.join("skills");
        write(&skills, "alpha", ALPHA)?;
        more(&skills)?;
        let mut part = part.clone();
        let path = skills.display().to_string();
        let mut told = false;
        for value in part.settings.values_mut() {
            told |= value.contains("{skills}");
            *value = value.replace("{skills}", &path);
        }
        if !told {
            part.settings.entry("folder".to_owned()).or_insert(path);
        }
        let brain = Brain::meet(&part, folder)?;
        Ok(Self {
            device: brain.device(KIND.name)?,
            brain,
            number: 0,
            skills,
        })
    }

    /// Hears until a list that `is` takes.
    fn list(&mut self, what: &str, is: impl Fn(&SkillList) -> bool) -> Result<SkillList, Failure> {
        let of = (self.device, stream::SKILLS);
        self.brain.until(what, |brain| {
            let last = brain.events.iter().rev().find(|(event, _)| *event == of);
            last.and_then(|(_, data)| SkillList::decode(data.as_slice()).ok())
                .filter(&is)
        })
    }

    fn send(&mut self, number: u64, id: &str) -> Outcome {
        let read = Read { id: id.to_owned() };
        self.brain
            .act(number, 0, (self.device, action::READ), read.encode_to_vec())
    }

    fn read(&mut self, id: &str) -> Result<Ended, Failure> {
        self.number += 1;
        self.send(self.number, id)?;
        self.brain.end(self.number)
    }
}

fn text(ended: &Ended) -> Result<ReadEnd, Failure> {
    ensure(
        ended.outcome() == Ends::Done,
        format!("the read ended {:?}: {}", ended.outcome(), ended.text),
    )?;
    Ok(ReadEnd::decode(ended.detail.as_slice())?)
}

fn failed(ended: &Ended, wanted: ReadFailureReason) -> Outcome {
    ensure(
        ended.outcome() == Ends::Failed && ended.why() == Why::Kind,
        format!("it ended {:?}, {:?}", ended.outcome(), ended.why()),
    )?;
    let reason = ReadFailure::decode(ended.detail.as_slice())?.reason();
    ensure(reason == wanted, format!("the reason is {reason:?}"))
}

fn has(list: &SkillList, id: &str) -> bool {
    list.skills.iter().any(|skill| skill.id == id)
}

fn lists(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    let list = desk.list("a list with alpha", |list| has(list, "alpha"))?;
    let alpha = list.skills.iter().find(|skill| skill.id == "alpha");
    ensure(
        alpha.is_some_and(|skill| {
            skill.name == "Alpha" && skill.summary == "Use it for the first letter."
        }),
        format!("alpha is listed as {alpha:?}"),
    )?;
    ensure(
        list.left_out == 0 && list.unread.is_empty(),
        format!("of a folder that is read whole it says {list:?}"),
    )
}

fn reads(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    for _ in 0..2 {
        let end = text(&desk.read("alpha")?)?;
        ensure(
            end.text == ALPHA && end.dropped_bytes == 0,
            format!("it gives {end:?}"),
        )?;
    }
    Ok(())
}

fn no_skill(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    for id in ["beta", "..", "alpha/../alpha"] {
        failed(&desk.read(id)?, ReadFailureReason::NoSkill)?;
    }
    Ok(())
}

fn unread(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |skills| {
        write(skills, "torn", "no front matter\n")
    })?;
    let list = desk.list("a list with alpha", |list| has(list, "alpha"))?;
    ensure(
        !list.unread.is_empty() && !has(&list, "torn"),
        format!("of a skill that cannot be read it says {list:?}"),
    )?;
    failed(&desk.read("torn")?, ReadFailureReason::Unread)
}

fn link_out(part: &Part, folder: &Path) -> Outcome {
    const OUTSIDE: &str = "---\nname: Outside\ndescription: Not of the source.\n---\nkept apart\n";
    let mut desk = Desk::new(part, folder, |skills| {
        let outside = skills.with_file_name("outside");
        write(&outside, "linked", OUTSIDE)?;
        symlink(outside.join("linked"), skills.join("linked"))?;
        Ok(())
    })?;
    let list = desk.list("a list with alpha", |list| has(list, "alpha"))?;
    ensure(!has(&list, "linked"), format!("it lists {list:?}"))?;
    let ended = desk.read("linked")?;
    ensure(
        ended.outcome() == Ends::Failed,
        format!("a read through the link ended {:?}", ended.outcome()),
    )
}

fn long(part: &Part, folder: &Path) -> Outcome {
    let whole = format!(
        "---\nname: Long\ndescription: A long one.\n---\n{}",
        "ü line\n".repeat(60_000)
    );
    let mut desk = Desk::new(part, folder, |skills| write(skills, "long", &whole))?;
    let end = text(&desk.read("long")?)?;
    let length = u64::try_from(end.text.len()).unwrap_or(u64::MAX);
    let all = u64::try_from(whole.len()).unwrap_or(u64::MAX);
    ensure(
        whole.starts_with(&end.text) && length + end.dropped_bytes == all,
        format!(
            "of {all} bytes it gives {length} and says that {} were left out",
            end.dropped_bytes
        ),
    )
}

fn renewed(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    desk.list("a list with alpha", |list| has(list, "alpha"))?;
    write(
        &desk.skills,
        "beta",
        "---\nname: Beta\ndescription: The second.\n---\n",
    )?;
    desk.list("a list with beta too", |list| has(list, "beta"))?;
    fs::remove_dir_all(desk.skills.join("alpha"))?;
    desk.list("a list without alpha", |list| !has(list, "alpha"))?;
    Ok(())
}

fn twice(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    desk.send(1, "alpha")?;
    let first = desk.brain.end(1)?;
    write(
        &desk.skills,
        "alpha",
        &ALPHA.replace("Say alpha.", "Say beta."),
    )?;
    desk.send(1, "alpha")?;
    desk.brain.listen(Duration::from_millis(500))?;
    let other = desk.brain.reports.iter().find_map(|(of, what)| match what {
        What::Ended(ended) if *of == 1 && ended.detail != first.detail => Some(ended),
        _ => None,
    });
    ensure(other.is_none(), format!("read anew: {other:?}"))
}

fn says_no_trust(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    for id in ["alpha", "beta"] {
        let ended = desk.read(id)?;
        // The core writes this from the spec, and what a part writes is dropped.
        ensure(!ended.trusted, format!("the part wrote it: {ended:?}"))?;
    }
    Ok(())
}

fn halted(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    desk.brain.halt()?;
    Ok(())
}

fn refused(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder, |_| Ok(()))?;
    let read = Read {
        id: "alpha".to_owned(),
    };
    desk.brain
        .refuses((desk.device, action::READ), read.encode_to_vec())
}

fn erase_unknown(part: &Part, folder: &Path) -> Outcome {
    Desk::new(part, folder, |_| Ok(()))?.brain.erases_unknown()
}

fn core_goes(part: &Part, folder: &Path) -> Outcome {
    Desk::new(part, folder, |_| Ok(()))?.brain.leaves()
}
