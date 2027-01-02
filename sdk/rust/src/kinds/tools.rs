//! The kind `tools`: the tools that a server offers, and one call of one of them.

use adam_contract::tools::v1alpha1 as wire;
use bytes::Bytes;
use prost::{DecodeError, Message as _};

/// The kind's name.
pub const KIND: &str = "adam.garam.sh/tools/v1alpha1";
/// The action type that calls a tool.
pub const CALL: &str = "call";
/// The stream of the list of tools, of which the latest piece holds.
pub const LIST: &str = "tools";

/// What a device of the kind says of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values {
    /// The server's own name and version.
    pub server: String,
    /// How long a call waits for its answer.
    pub call_timeout_ms: u64,
}

impl Values {
    /// Reads what a device says of itself.
    ///
    /// # Errors
    ///
    /// When the bytes are none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let values = wire::Values::decode(bytes)?;
        Ok(Self {
            server: values.server,
            call_timeout_ms: values.call_timeout_ms,
        })
    }

    /// The values of the device.
    pub fn encode(&self) -> Bytes {
        let values = wire::Values {
            server: self.server.clone(),
            call_timeout_ms: self.call_timeout_ms,
        };
        values.encode_to_vec().into()
    }
}

/// One tool.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tool {
    /// Its name.
    pub name: String,
    /// What the server says it does.
    pub description: String,
    /// The JSON schema of its arguments.
    pub arguments_schema: String,
    /// It changes nothing.
    pub only_reads: bool,
}

impl Tool {
    fn wire(&self) -> wire::Tool {
        wire::Tool {
            name: self.name.clone(),
            description: self.description.clone(),
            arguments_schema: self.arguments_schema.clone(),
            only_reads: self.only_reads,
        }
    }
}

/// The tools of the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolList {
    /// Those that the list has room for.
    pub tools: Vec<Tool>,
    /// How many the server has beyond them.
    pub left_out: u32,
}

impl ToolList {
    fn wire(&self) -> wire::ToolList {
        wire::ToolList {
            tools: self.tools.iter().map(Tool::wire).collect(),
            left_out: self.left_out,
        }
    }

    /// Reads a piece of the stream.
    ///
    /// # Errors
    ///
    /// When it is none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let list = wire::ToolList::decode(bytes)?;
        let tools = list.tools.into_iter().map(|tool| Tool {
            name: tool.name,
            description: tool.description,
            arguments_schema: tool.arguments_schema,
            only_reads: tool.only_reads,
        });
        Ok(Self {
            tools: tools.collect(),
            left_out: list.left_out,
        })
    }

    /// The piece of the stream.
    pub fn encode(&self) -> Bytes {
        self.wire().encode_to_vec().into()
    }

    /// How many bytes the piece has. That of a list is the sum of those of its parts.
    pub fn encoded_len(&self) -> usize {
        self.wire().encoded_len()
    }
}

/// What `call` asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Call {
    /// The tool.
    pub tool: String,
    /// A JSON object.
    pub arguments: String,
}

impl Call {
    /// The arguments of the action.
    pub fn encode(&self) -> Bytes {
        let call = wire::Call {
            tool: self.tool.clone(),
            arguments: self.arguments.clone(),
        };
        call.encode_to_vec().into()
    }

    /// Reads the arguments of the action.
    ///
    /// # Errors
    ///
    /// When they are none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let call = wire::Call::decode(bytes)?;
        Ok(Self {
            tool: call.tool,
            arguments: call.arguments,
        })
    }
}

/// One part of what a tool answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// A text.
    Text(String),
    /// Bytes of a media type.
    Data {
        /// The media type.
        media_type: String,
        /// The bytes.
        bytes: Bytes,
    },
    /// Where something is.
    Link(String),
}

impl Part {
    fn wire(&self) -> wire::Part {
        use wire::part::What;
        let what = match self {
            Self::Text(text) => What::Text(text.clone()),
            Self::Data { media_type, bytes } => What::Data(wire::Data {
                media_type: media_type.clone(),
                bytes: bytes.clone(),
            }),
            Self::Link(link) => What::Link(link.clone()),
        };
        wire::Part { what: Some(what) }
    }
}

/// The detail of the end of a call that the server answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallEnd {
    /// What it answered.
    pub parts: Vec<Part>,
    /// Its structured value as JSON, or empty.
    pub structured: String,
    /// The tool says that it failed.
    pub is_error: bool,
    /// How many bytes of the answer are left out.
    pub dropped_bytes: u64,
}

impl CallEnd {
    fn wire(&self) -> wire::CallEnd {
        wire::CallEnd {
            parts: self.parts.iter().map(Part::wire).collect(),
            structured: self.structured.clone(),
            is_error: self.is_error,
            dropped_bytes: self.dropped_bytes,
        }
    }

    /// Reads the detail. A part of a form that is not known is left out.
    ///
    /// # Errors
    ///
    /// When it is none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        use wire::part::What;
        let end = wire::CallEnd::decode(bytes)?;
        let parts = end.parts.into_iter().filter_map(|part| {
            Some(match part.what? {
                What::Text(text) => Part::Text(text),
                What::Data(data) => Part::Data {
                    media_type: data.media_type,
                    bytes: data.bytes,
                },
                What::Link(link) => Part::Link(link),
            })
        });
        Ok(Self {
            parts: parts.collect(),
            structured: end.structured,
            is_error: end.is_error,
            dropped_bytes: end.dropped_bytes,
        })
    }

    /// The detail.
    pub fn encode(&self) -> Bytes {
        self.wire().encode_to_vec().into()
    }

    /// How many bytes the detail has. That of an answer is the sum of those of its parts.
    pub fn encoded_len(&self) -> usize {
        self.wire().encoded_len()
    }
}

/// Why a call failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reason {
    /// It is not said.
    #[default]
    Unspecified,
    /// The server has no such tool.
    NoTool,
    /// The server does not take the arguments.
    Arguments,
    /// The server refused the caller.
    NoRight,
    /// The server asked for more input.
    Asked,
}

/// The detail of the end of a call that failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallFailure {
    /// Why.
    pub reason: Reason,
    /// What the server asked, or empty.
    pub asked: String,
}

impl CallFailure {
    /// The detail.
    pub fn encode(&self) -> Bytes {
        use wire::CallFailureReason as Wire;
        let reason = match self.reason {
            Reason::Unspecified => Wire::Unspecified,
            Reason::NoTool => Wire::NoTool,
            Reason::Arguments => Wire::Arguments,
            Reason::NoRight => Wire::NoRight,
            Reason::Asked => Wire::Asked,
        };
        let failure = wire::CallFailure {
            reason: reason.into(),
            asked: self.asked.clone(),
        };
        failure.encode_to_vec().into()
    }
}
