//! The package of a kind in the form of the Link contract (`adam/kind/v1beta2/kind.proto`), as far
//! as a part that gives a device of it needs it: its name, its version, and the numbers of its
//! actions and streams. Whether the package keeps the rules of a kind is for the core to say.

use adam_link::kind::{ActionRule, KindRule, PieceDelivery, StreamRule};
use prost::Message;
use sha2::{Digest, Sha256};

#[derive(Clone, Debug)]
pub(crate) struct Spoken {
    pub name: String,
    pub minor: u32,
    pub digest: u64,
    pub actions: Vec<(u32, String)>,
    pub streams: Vec<(u32, String)>,
    /// What the kind says of itself.
    pub description: String,
    /// What each action says of itself, by its name.
    pub told: Vec<(String, String)>,
    /// The actions whose output has to arrive whole: nothing keeps it, and none may be left out.
    pub every: Vec<u32>,
}

// The parts of descriptor.proto that hold the options of a kind.
#[derive(Clone, PartialEq, Message)]
struct Set {
    #[prost(message, repeated, tag = "1")]
    file: Vec<File>,
}

#[derive(Clone, PartialEq, Message)]
struct File {
    #[prost(message, repeated, tag = "4")]
    messages: Vec<Holder>,
    #[prost(message, optional, tag = "8")]
    options: Option<FileOptions>,
}

#[derive(Clone, PartialEq, Message)]
struct FileOptions {
    #[prost(bytes = "vec", optional, tag = "51011")]
    kind: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
struct Holder {
    #[prost(message, optional, tag = "7")]
    options: Option<MessageOptions>,
}

#[derive(Clone, PartialEq, Message)]
struct MessageOptions {
    #[prost(bytes = "vec", optional, tag = "51011")]
    action: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "51012")]
    stream: Option<Vec<u8>>,
}

/// `None` when the bytes are no package of this form.
pub(crate) fn read(bytes: &[u8]) -> Option<Spoken> {
    let set = Set::decode(bytes).ok()?;
    let kind = set
        .file
        .iter()
        .find_map(|file| file.options.as_ref()?.kind.as_deref())?;
    let kind = KindRule::decode(kind).ok()?;
    let mut actions = Vec::new();
    let mut streams = Vec::new();
    let mut told = Vec::new();
    let mut every = Vec::new();
    let messages = set.file.iter().flat_map(|file| &file.messages);
    for options in messages.filter_map(|message| message.options.as_ref()) {
        if let Some(action) = &options.action {
            let action = ActionRule::decode(action.as_slice()).ok()?;
            told.push((action.name.clone(), action.description));
            let whole = (action.gives.as_ref())
                .is_some_and(|gives| gives.delivery() == PieceDelivery::Every);
            if whole && !action.keeps {
                every.push(action.number);
            }
            actions.push((action.number, action.name));
        }
        if let Some(stream) = &options.stream {
            let stream = StreamRule::decode(stream.as_slice()).ok()?;
            streams.push((stream.number, stream.name));
        }
    }
    let mut digest = [0; 8];
    digest.copy_from_slice(&Sha256::digest(bytes)[..8]);
    Some(Spoken {
        name: kind.name,
        minor: kind.minor,
        digest: u64::from_le_bytes(digest),
        actions,
        streams,
        description: kind.description,
        told,
        every,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_says_its_name_and_the_numbers_of_its_actions() {
        let kind = KindRule {
            name: "never.seen/bell/v1".to_owned(),
            minor: 2,
            ..KindRule::default()
        };
        let ring = ActionRule {
            number: 3,
            name: "ring".to_owned(),
            ..ActionRule::default()
        };
        let set = Set {
            file: vec![File {
                messages: vec![Holder {
                    options: Some(MessageOptions {
                        action: Some(ring.encode_to_vec()),
                        stream: None,
                    }),
                }],
                options: Some(FileOptions {
                    kind: Some(kind.encode_to_vec()),
                }),
            }],
        };

        let spoken = read(&set.encode_to_vec());

        let said = spoken.map(|spoken| (spoken.name, spoken.minor, spoken.actions));
        let actions = vec![(3, "ring".to_owned())];
        assert_eq!(said, Some(("never.seen/bell/v1".to_owned(), 2, actions)));
    }
}
