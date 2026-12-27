//! Reads what a kind says of itself out of its package. It knows no kind.

use std::collections::BTreeMap;

use prost_reflect::{DescriptorPool, DynamicMessage, ExtensionDescriptor, MessageDescriptor};
use sha2::{Digest, Sha256};

use crate::core::v1alpha1::KindVersion;
pub use crate::generated::adam::kind::v1alpha1::{
    ActionRule, DeliveryClass, FieldRule, KindRule, Lasting, StreamRule,
};

const COMMON: [&[u8]; 4] = [
    include_bytes!("../../../proto/kindpkg/command.v1alpha1.binpb"),
    include_bytes!("../../../proto/kindpkg/files.v1alpha1.binpb"),
    include_bytes!("../../../proto/kindpkg/text.v1alpha1.binpb"),
    include_bytes!("../../../proto/kindpkg/tools.v1alpha1.binpb"),
];

/// Why bytes are not the package of a kind.
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    /// The bytes are not a set of descriptors, or it is not whole.
    #[error("not a whole set of descriptors: {0}")]
    Descriptors(String),
    /// No file, or more than one, says that it is a kind.
    #[error("{0} files carry the option `kind`, not one")]
    KindFiles(usize),
    /// The kind's name is not `<domain>/<kind>/<version>`.
    #[error("`{0}` is not `<domain>/<kind>/<version>`")]
    Name(String),
    /// Two messages carry the same action type or stream name.
    #[error("`{0}` is there twice")]
    Twice(String),
    /// An action or a stream says too little.
    #[error("`{message}` {problem}")]
    Rule {
        /// The message that carries the option.
        message: String,
        /// What is wrong.
        problem: String,
    },
}

/// An action type and the message of its arguments.
#[derive(Clone, Debug)]
pub struct Action {
    /// What the kind says of it.
    pub rule: ActionRule,
    /// The message of its arguments.
    pub arguments: MessageDescriptor,
}

impl Action {
    /// Whether the core writes the intent to the disk before it sends such an action. While
    /// `contained` is not built, only an action that is never lasting and safe to repeat needs none.
    pub fn needs_intent(&self) -> bool {
        !self.rule.safe_to_repeat || self.rule.lasting() != Lasting::Never
    }
}

/// A stream and the message of its pieces.
#[derive(Clone, Debug)]
pub struct Stream {
    /// What the kind says of it.
    pub rule: StreamRule,
    /// The message of one piece.
    pub piece: MessageDescriptor,
}

/// The package of one version of a kind.
#[derive(Clone, Debug)]
pub struct Package {
    /// Name, minor version and digest, as a registration states them.
    pub version: KindVersion,
    /// The message of the values a device gives, where the kind has one.
    pub values: Option<MessageDescriptor>,
    /// By action type.
    pub actions: BTreeMap<String, Action>,
    /// By name.
    pub streams: BTreeMap<String, Stream>,
    /// The limits on fields, by the field's full name.
    pub fields: BTreeMap<String, FieldRule>,
}

impl Package {
    /// Reads a package.
    pub fn parse(bytes: &[u8]) -> Result<Self, PackageError> {
        let pool = DescriptorPool::decode(bytes)
            .map_err(|error| PackageError::Descriptors(error.to_string()))?;
        let extension = |name: &str| {
            pool.get_extension_by_name(name)
                .ok_or_else(|| PackageError::Descriptors(format!("no option `{name}`")))
        };
        let kind_option = extension("adam.kind.v1alpha1.kind")?;
        let action_option = extension("adam.kind.v1alpha1.action")?;
        let stream_option = extension("adam.kind.v1alpha1.stream")?;
        let field_option = extension("adam.kind.v1alpha1.field")?;

        let mut kinds = Vec::new();
        for file in pool.files() {
            if let Some(rule) = read::<KindRule>(&file.options(), &kind_option)? {
                kinds.push(rule);
            }
        }
        let [kind] = kinds.as_slice() else {
            return Err(PackageError::KindFiles(kinds.len()));
        };
        let parts: Vec<&str> = kind.name.split('/').collect();
        if parts.len() != 3 || parts.iter().any(|part| part.is_empty()) {
            return Err(PackageError::Name(kind.name.clone()));
        }

        let find = |by: &str, name: &str| -> Result<Option<MessageDescriptor>, PackageError> {
            if name.is_empty() {
                return Ok(None);
            }
            match pool.get_message_by_name(name) {
                Some(message) => Ok(Some(message)),
                None => Err(rule_error(
                    by,
                    format!("names `{name}`, which is not there"),
                )),
            }
        };
        let mut actions = BTreeMap::new();
        let mut streams = BTreeMap::new();
        let mut fields = BTreeMap::new();
        for message in pool.all_messages() {
            let by = message.full_name();
            let options = message.options();
            for field in message.fields() {
                if let Some(rule) = read::<FieldRule>(&field.options(), &field_option)? {
                    fields.insert(field.full_name().to_owned(), rule);
                }
            }
            if let Some(rule) = read::<ActionRule>(&options, &action_option)? {
                if rule.r#type.is_empty() {
                    return Err(rule_error(by, "has an action without a type"));
                }
                for name in [&rule.end, &rule.failure, &rule.running] {
                    find(by, name)?;
                }
                let name = rule.r#type.clone();
                let arguments = message.clone();
                if actions
                    .insert(name.clone(), Action { rule, arguments })
                    .is_some()
                {
                    return Err(PackageError::Twice(name));
                }
            }
            if let Some(rule) = read::<StreamRule>(&options, &stream_option)? {
                if rule.name.is_empty() || rule.delivery() == DeliveryClass::Unspecified {
                    return Err(rule_error(by, "has a stream without a name or a class"));
                }
                let name = rule.name.clone();
                let piece = message.clone();
                if streams
                    .insert(name.clone(), Stream { rule, piece })
                    .is_some()
                {
                    return Err(PackageError::Twice(name));
                }
            }
        }

        Ok(Self {
            version: KindVersion {
                name: kind.name.clone(),
                minor: kind.minor,
                digest: Sha256::digest(bytes).to_vec().into(),
            },
            values: find(&kind.name, &kind.values)?,
            actions,
            streams,
            fields,
        })
    }

    /// The packages of the common kinds this release knows.
    pub fn common() -> Result<Vec<Self>, PackageError> {
        COMMON.iter().map(|bytes| Self::parse(bytes)).collect()
    }
}

fn rule_error(message: &str, problem: impl Into<String>) -> PackageError {
    PackageError::Rule {
        message: message.to_owned(),
        problem: problem.into(),
    }
}

fn read<T: prost::Message + Default>(
    options: &DynamicMessage,
    option: &ExtensionDescriptor,
) -> Result<Option<T>, PackageError> {
    if !options.has_extension(option) {
        return Ok(None);
    }
    let value = options.get_extension(option);
    let message = value
        .as_message()
        .ok_or_else(|| PackageError::Descriptors(format!("`{}`", option.full_name())))?;
    message
        .transcode_to()
        .map(Some)
        .map_err(|error| PackageError::Descriptors(error.to_string()))
}
