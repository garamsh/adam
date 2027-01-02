//! Messages as descriptors describe them, and the look at bytes that claim to be one. Nothing of the bytes is
//! kept: who acts on them reads them itself.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use adam_link::Message as _;
use adam_link::kind::FieldRule;

/// The parts of descriptor.proto that say how a message looks. An option of a kind is kept as its bytes, so
/// that what is not known in it can be found.
mod descriptor {
    use alloc::string::String;
    use alloc::vec::Vec;

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Set {
        #[prost(message, repeated, tag = "1")]
        pub file: Vec<File>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct File {
        #[prost(string, tag = "1")]
        pub name: String,
        #[prost(string, tag = "2")]
        pub package: String,
        #[prost(message, repeated, tag = "4")]
        pub messages: Vec<Message>,
        #[prost(message, repeated, tag = "5")]
        pub enums: Vec<Enum>,
        #[prost(message, optional, tag = "8")]
        pub options: Option<FileOptions>,
        #[prost(string, tag = "12")]
        pub syntax: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct FileOptions {
        #[prost(bytes = "vec", repeated, tag = "51011")]
        pub kind: Vec<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Message {
        #[prost(string, tag = "1")]
        pub name: String,
        #[prost(message, repeated, tag = "2")]
        pub fields: Vec<Field>,
        #[prost(message, repeated, tag = "3")]
        pub messages: Vec<Message>,
        #[prost(message, repeated, tag = "4")]
        pub enums: Vec<Enum>,
        #[prost(message, optional, tag = "7")]
        pub options: Option<MessageOptions>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct MessageOptions {
        #[prost(bool, tag = "7")]
        pub map_entry: bool,
        #[prost(bytes = "vec", repeated, tag = "51011")]
        pub action: Vec<Vec<u8>>,
        #[prost(bytes = "vec", repeated, tag = "51012")]
        pub stream: Vec<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Field {
        #[prost(string, tag = "1")]
        pub name: String,
        #[prost(uint32, tag = "3")]
        pub number: u32,
        #[prost(uint32, tag = "4")]
        pub label: u32,
        #[prost(uint32, tag = "5")]
        pub of: u32,
        #[prost(string, tag = "6")]
        pub type_name: String,
        #[prost(message, optional, tag = "8")]
        pub options: Option<FieldOptions>,
        #[prost(uint32, optional, tag = "9")]
        pub oneof: Option<u32>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct FieldOptions {
        #[prost(bytes = "vec", repeated, tag = "51011")]
        pub field: Vec<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Enum {
        #[prost(string, tag = "1")]
        pub name: String,
        #[prost(message, repeated, tag = "2")]
        pub values: Vec<EnumValue>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct EnumValue {
        #[prost(int32, tag = "2")]
        pub number: i32,
    }
}

/// Most fields and entries of one message, with those inside it.
const MOST_FIELDS: u32 = 65_536;
/// Most messages inside each other.
const MOST_DEPTH: u32 = 64;
/// Longest description of a field or a stream, in bytes.
pub const MOST_ABOUT_A_FIELD: usize = 256;
const REPEATED: u32 = 3;
/// Largest whole number up to which a float holds each one.
const EXACT_IN_A_FLOAT: u64 = 1 << 53;

/// Place of a message in its [`Shapes`].
pub type ShapeId = usize;

#[derive(Clone, Debug)]
enum Of {
    Bool,
    Int32,
    Int64,
    Uint32,
    Uint64,
    Sint32,
    Sint64,
    Fixed32,
    Fixed64,
    Sfixed32,
    Sfixed64,
    Float,
    Double,
    String,
    Bytes,
    Enum(Arc<BTreeSet<i32>>),
    Message(ShapeId),
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    of: Of,
    repeated: bool,
    /// A zero that was sent differs from one that was not.
    presence: bool,
    oneof: Option<u32>,
    rule: Option<FieldRule>,
}

#[derive(Clone, Debug, Default)]
struct Shape {
    fields: BTreeMap<u32, Field>,
    /// Numbers of the fields that have to be looked at also where they were not sent.
    looked_at: Vec<u32>,
    map_entry: bool,
}

impl Shape {
    /// A key and a value, each once.
    fn is_entry(&self) -> bool {
        let key = self.fields.get(&1).map(|key| &key.of);
        let is_key = key.is_some_and(|of| {
            !matches!(
                of,
                Of::Message(_) | Of::Enum(_) | Of::Bytes | Of::Float | Of::Double
            )
        });
        is_key
            && self.fields.len() == 2
            && self.fields.contains_key(&2)
            && self.fields.values().all(|field| !field.repeated)
    }
}

/// What one message or file says of itself as a part of a kind, as bytes.
pub struct Said {
    /// Full name of the message, or name of the file.
    pub by: String,
    /// The message. None: a file.
    pub shape: Option<ShapeId>,
    /// Which rule it is.
    pub rule: SaidRule,
    /// The rule, serialized.
    pub bytes: Vec<u8>,
}

/// The rules that stand on a file or a message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaidRule {
    /// `KindRule`.
    Kind,
    /// `ActionRule`.
    Action,
    /// `StreamRule`.
    Stream,
}

/// The messages of a set of descriptors.
#[derive(Clone, Debug, Default)]
pub struct Shapes {
    shapes: Vec<Shape>,
    names: BTreeMap<String, ShapeId>,
}

impl Shapes {
    /// Reads a serialized `FileDescriptorSet`. `rules` has the shape of the rules on fields; without it the
    /// set may have none.
    pub fn parse(bytes: &[u8], rules: Option<&Shapes>) -> Result<(Self, Vec<Said>), String> {
        let set = descriptor::Set::decode(bytes).map_err(|error| error.to_string())?;
        let mut shapes = Self::default();
        let mut enums = BTreeMap::new();
        let mut all = Vec::new();
        let mut said = Vec::new();
        for file in &set.file {
            if file.syntax != "proto3" {
                return Err(format!("{} is not of proto3", file.name));
            }
            let options = file.options.as_ref();
            for bytes in options.iter().flat_map(|options| &options.kind) {
                said.push(Said {
                    by: file.name.clone(),
                    shape: None,
                    rule: SaidRule::Kind,
                    bytes: bytes.clone(),
                });
            }
            let scope = match file.package.as_str() {
                "" => String::new(),
                package => format!(".{package}"),
            };
            collect_enums(&scope, &file.enums, &mut enums);
            collect(&scope, &file.messages, &mut all, &mut enums);
        }
        for (id, (name, _)) in all.iter().enumerate() {
            if shapes.names.insert(name.clone(), id).is_some() {
                return Err(format!("{name} is there twice"));
            }
        }
        for (id, (name, message)) in all.iter().enumerate() {
            let options = message.options.clone().unwrap_or_default();
            let mut shape = Shape {
                map_entry: options.map_entry,
                ..Shape::default()
            };
            for field in &message.fields {
                let read = shapes
                    .field(field, &enums, rules)
                    .map_err(|problem| format!("{name}.{} {problem}", field.name))?;
                if field.number == 0 || shape.fields.insert(field.number, read).is_some() {
                    return Err(format!("{name}.{} has the number of another", field.name));
                }
            }
            let looked_at = shape
                .fields
                .iter()
                .filter(|(_, field)| shape.map_entry || field.rule.is_some());
            shape.looked_at = looked_at.map(|(number, _)| *number).collect();
            shapes.shapes.push(shape);
            let by_rule = [
                (SaidRule::Action, options.action),
                (SaidRule::Stream, options.stream),
            ];
            for (rule, all) in by_rule {
                said.extend(all.into_iter().map(|bytes| Said {
                    by: name.clone(),
                    shape: Some(id),
                    rule,
                    bytes,
                }));
            }
        }
        // The rule on a map asks for what its entries are, so it waits until every message is read.
        for (shape, (name, _)) in shapes.shapes.iter().zip(&all) {
            for field in shape.fields.values() {
                if let Some(rule) = &field.rule {
                    check_rule(field, shapes.is_map(field), rule)
                        .map_err(|problem| format!("{name}.{} {problem}", field.name))?;
                }
            }
        }
        for (shape, (name, _)) in shapes.shapes.iter().zip(&all) {
            let names_an_entry = |field: &&Field| !field.repeated && shapes.is_map(field);
            if let Some(field) = shape.fields.values().find(names_an_entry) {
                return Err(format!("{name}.{} is one entry of a map", field.name));
            }
            if shape.map_entry && !shape.is_entry() {
                return Err(format!("{name} is no entry of a map and says so"));
            }
        }
        if let Some(said) = said
            .iter()
            .find(|said| said.shape.is_some_and(|of| shapes.shapes[of].map_entry))
        {
            return Err(format!("{} is the entry of a map", said.by));
        }
        Ok((shapes, said))
    }

    fn field(
        &self,
        field: &descriptor::Field,
        enums: &BTreeMap<String, Arc<BTreeSet<i32>>>,
        rules: Option<&Shapes>,
    ) -> Result<Field, String> {
        let missing = || format!("names {}, which is not there", field.type_name);
        let of = match field.of {
            1 => Of::Double,
            2 => Of::Float,
            3 => Of::Int64,
            4 => Of::Uint64,
            5 => Of::Int32,
            6 => Of::Fixed64,
            7 => Of::Fixed32,
            8 => Of::Bool,
            9 => Of::String,
            11 => Of::Message(*self.names.get(&field.type_name).ok_or_else(missing)?),
            12 => Of::Bytes,
            13 => Of::Uint32,
            14 => Of::Enum(enums.get(&field.type_name).ok_or_else(missing)?.clone()),
            15 => Of::Sfixed32,
            16 => Of::Sfixed64,
            17 => Of::Sint32,
            18 => Of::Sint64,
            other => return Err(format!("has the type {other}, which is not known")),
        };
        let options = field.options.clone().unwrap_or_default();
        let rule = match (options.field.as_slice(), rules) {
            ([], _) => None,
            ([bytes], Some(rules)) => {
                let mut rule: FieldRule = rules.read(".adam.kind.v1beta2.FieldRule", bytes)?;
                check_description(&rule.description, MOST_ABOUT_A_FIELD)?;
                // Words are no limit, so a message is looked at as if they were not there.
                rule.description = String::new();
                Some(rule).filter(|rule| *rule != FieldRule::default())
            }
            _ => return Err("has more than one rule".to_string()),
        };
        Ok(Field {
            name: field.name.clone(),
            presence: matches!(of, Of::Message(_)) || field.oneof.is_some(),
            of,
            repeated: field.label == REPEATED,
            oneof: field.oneof,
            rule,
        })
    }

    /// The message with this full name, which begins with a dot. The entry of a map is none.
    pub fn find(&self, name: &str) -> Option<ShapeId> {
        let found = self.names.get(name).copied();
        found.filter(|shape| !self.shapes[*shape].map_entry)
    }

    /// Reads a message when nothing in it is unknown.
    pub fn read<T: adam_link::Message + Default>(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> Result<T, String> {
        let shape = self.find(name).ok_or("has a rule that is not known")?;
        self.check(shape, bytes)?;
        T::decode(bytes).map_err(|error| error.to_string())
    }

    /// Looks whether the bytes are such a message, hold nothing that it does not know, and keep its rules.
    pub fn check(&self, shape: ShapeId, bytes: &[u8]) -> Result<(), String> {
        self.look(shape, bytes, 0, &mut MOST_FIELDS.clone())
    }

    fn is_map(&self, field: &Field) -> bool {
        matches!(field.of, Of::Message(entry) if self.shapes.get(entry).is_some_and(|s| s.map_entry))
    }

    fn look(
        &self,
        shape: ShapeId,
        mut bytes: &[u8],
        depth: u32,
        left: &mut u32,
    ) -> Result<(), String> {
        if depth == MOST_DEPTH {
            return Err("has too many messages inside each other".to_string());
        }
        let shape = &self.shapes[shape];
        // How many values of each field were there.
        let mut there = BTreeMap::<u32, u32>::new();
        let mut seen = BTreeSet::new();
        let mut oneofs = BTreeSet::new();
        while !bytes.is_empty() {
            let key = varint(&mut bytes)?;
            let number = u32::try_from(key >> 3).map_err(|_| CUT)?;
            let field = shape
                .fields
                .get(&number)
                .ok_or_else(|| format!("holds the field {number}, which is not known"))?;
            let named = |problem: &str| format!("has a field {} that {problem}", field.name);
            let mut values = Vec::new();
            match ((key & 7) as u8, field.of.wire()) {
                (sent, own) if sent == own => values.push(field.of.take(&mut bytes)?),
                (LENGTH, _) if field.repeated => {
                    let mut packed = length(&mut bytes)?;
                    while !packed.is_empty() {
                        values.push(field.of.take(&mut packed)?);
                        if values.len() > *left as usize {
                            return Err(TOO_MANY.to_string());
                        }
                    }
                }
                _ => return Err(named("is of another type")),
            }
            if !field.repeated && !seen.insert(number) {
                return Err(named("is there twice"));
            }
            // What is left out means the same as this.
            if !field.repeated && !field.presence && values.iter().all(Value::is_zero) {
                values.clear();
            }
            let count = u32::try_from(values.len()).unwrap_or(u32::MAX);
            *left = left.checked_sub(count.max(1)).ok_or(TOO_MANY)?;
            let before = there.entry(number).or_default();
            *before = before.saturating_add(count);
            if field.oneof.is_some_and(|oneof| !oneofs.insert(oneof)) {
                return Err(named("is there beside another of which only one may be"));
            }
            for value in values {
                if let (Value::Bytes(inner), Of::Message(of)) = (&value, &field.of) {
                    self.look(*of, inner, depth + 1, left)?;
                } else if let Some(rule) = &field.rule {
                    if rule.required && !field.repeated && matches!(value, Value::Bytes([])) {
                        return Err(named("is empty"));
                    }
                    value.keeps(rule).map_err(named)?;
                }
            }
        }
        let looked_at = u32::try_from(shape.looked_at.len()).unwrap_or(u32::MAX);
        *left = left.checked_sub(looked_at).ok_or(TOO_MANY)?;
        for number in &shape.looked_at {
            let Some(field) = shape.fields.get(number) else {
                continue;
            };
            let count = there.get(number).copied().unwrap_or(0);
            let named = |problem: &str| format!("has a field {} that {problem}", field.name);
            if count == 0
                && shape.map_entry
                && let Of::Message(of) = field.of
            {
                self.look(of, &[], depth + 1, left)?;
            }
            let Some(rule) = &field.rule else { continue };
            let set = match field.oneof {
                Some(oneof) => oneofs.contains(&oneof),
                None => count > 0,
            };
            if rule.required && !set {
                return Err(named("is missing"));
            }
            if rule.max_items != 0 && count > rule.max_items {
                return Err(named("has too many entries"));
            }
            // A number that was not sent and cannot say so is 0 for who acts on it.
            let zero = count == 0 && !field.repeated && !field.presence;
            if zero && rule.has_range && !(rule.min..=rule.max).contains(&0) {
                return Err(named("is out of range"));
            }
        }
        Ok(())
    }
}

fn collect_enums(
    scope: &str,
    enums: &[descriptor::Enum],
    into: &mut BTreeMap<String, Arc<BTreeSet<i32>>>,
) {
    for one in enums {
        let numbers = one.values.iter().map(|value| value.number).collect();
        into.insert(format!("{scope}.{}", one.name), Arc::new(numbers));
    }
}

fn collect(
    scope: &str,
    messages: &[descriptor::Message],
    into: &mut Vec<(String, descriptor::Message)>,
    enums: &mut BTreeMap<String, Arc<BTreeSet<i32>>>,
) {
    for message in messages {
        let name = format!("{scope}.{}", message.name);
        collect_enums(&name, &message.enums, enums);
        collect(&name, &message.messages, into, enums);
        into.push((name, message.clone()));
    }
}

/// Refuses a limit that [`Shapes::check`] has no meaning for, so that no kind relies on one that nobody holds.
fn check_rule(field: &Field, map: bool, rule: &FieldRule) -> Result<(), &'static str> {
    let float = matches!(field.of, Of::Float | Of::Double);
    let text = matches!(field.of, Of::String | Of::Bytes);
    let number = !text && !matches!(field.of, Of::Bool | Of::Enum(_) | Of::Message(_));
    if rule.has_range {
        if !number {
            return Err("has a range and is no number");
        }
        if rule.min > rule.max {
            return Err("has a range that holds nothing");
        }
        if float && rule.min.unsigned_abs().max(rule.max.unsigned_abs()) > EXACT_IN_A_FLOAT {
            return Err("has a range that a float cannot hold");
        }
    } else if rule.min != 0 || rule.max != 0 {
        return Err("has a smallest or largest number without `has_range`");
    }
    if (rule.min_bytes != 0 || rule.max_bytes != 0) && !text {
        return Err("has a length and is neither a string nor bytes");
    }
    if rule.max_bytes != 0 && rule.min_bytes > rule.max_bytes {
        return Err("has a length that nothing has");
    }
    if rule.max_items != 0 && !field.repeated && !map {
        return Err("has a number of entries and is not repeated");
    }
    Ok(())
}

/// Looks at the words in which the maker of a part says what something is.
pub fn check_description(text: &str, most: usize) -> Result<(), String> {
    if text.len() > most {
        return Err(format!("has a description of more than {most} bytes"));
    }
    // The separators of lines and paragraphs, and what Unicode calls Bidi_Control.
    let hides = |one| matches!(one, '\u{2028}' | '\u{2029}' | '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if text.chars().any(|one| one.is_control() || hides(one)) {
        return Err("has a description with a control character".to_string());
    }
    Ok(())
}

const CUT: &str = "ends in the middle, or is no message";
const TOO_MANY: &str = "has too many fields";

const VARINT: u8 = 0;
const EIGHT: u8 = 1;
const LENGTH: u8 = 2;
const FOUR: u8 = 5;

/// One value as it came.
enum Value<'a> {
    Whole(i128),
    Float(f64),
    Bytes(&'a [u8]),
}

impl Value<'_> {
    fn is_zero(&self) -> bool {
        match self {
            Self::Whole(number) => *number == 0,
            // A negative zero is sent by who sends what is not zero bytes.
            Self::Float(number) => number.to_bits() == 0,
            Self::Bytes(bytes) => bytes.is_empty(),
        }
    }

    fn keeps(&self, rule: &FieldRule) -> Result<(), &'static str> {
        let in_range = match self {
            Self::Whole(number) => (i128::from(rule.min)..=i128::from(rule.max)).contains(number),
            // False for NaN. The bounds are exact, since a rule with others is refused.
            Self::Float(number) => (rule.min as f64..=rule.max as f64).contains(number),
            Self::Bytes(bytes) => {
                let length = bytes.len() as u64;
                if length < rule.min_bytes {
                    return Err("is too short");
                }
                if rule.max_bytes != 0 && length > rule.max_bytes {
                    return Err("is too long");
                }
                return Ok(());
            }
        };
        match rule.has_range && !in_range {
            true => Err("is out of range"),
            false => Ok(()),
        }
    }
}

impl Of {
    fn wire(&self) -> u8 {
        match self {
            Self::Fixed32 | Self::Sfixed32 | Self::Float => FOUR,
            Self::Fixed64 | Self::Sfixed64 | Self::Double => EIGHT,
            Self::String | Self::Bytes | Self::Message(_) => LENGTH,
            Self::Bool
            | Self::Int32
            | Self::Int64
            | Self::Uint32
            | Self::Uint64
            | Self::Sint32
            | Self::Sint64
            | Self::Enum(_) => VARINT,
        }
    }

    fn take<'a>(&self, bytes: &mut &'a [u8]) -> Result<Value<'a>, String> {
        const LARGE: &str = "holds a number that is too large for its field";
        let whole = |number: i128| Ok(Value::Whole(number));
        match self {
            Self::Bool => whole(i128::from(varint(bytes)? != 0)),
            Self::Int64 => whole((varint(bytes)? as i64).into()),
            Self::Uint64 => whole(varint(bytes)?.into()),
            Self::Int32 => whole(
                i32::try_from(varint(bytes)? as i64)
                    .map_err(|_| LARGE)?
                    .into(),
            ),
            Self::Uint32 => whole(u32::try_from(varint(bytes)?).map_err(|_| LARGE)?.into()),
            Self::Sint64 => whole(zigzag(varint(bytes)?).into()),
            Self::Sint32 => whole(
                i32::try_from(zigzag(varint(bytes)?))
                    .map_err(|_| LARGE)?
                    .into(),
            ),
            Self::Fixed32 => whole(u32::from_le_bytes(fixed(bytes)?).into()),
            Self::Sfixed32 => whole(i32::from_le_bytes(fixed(bytes)?).into()),
            Self::Fixed64 => whole(u64::from_le_bytes(fixed(bytes)?).into()),
            Self::Sfixed64 => whole(i64::from_le_bytes(fixed(bytes)?).into()),
            Self::Float => Ok(Value::Float(f32::from_le_bytes(fixed(bytes)?).into())),
            Self::Double => Ok(Value::Float(f64::from_le_bytes(fixed(bytes)?))),
            Self::Enum(values) => {
                let number = i32::try_from(varint(bytes)? as i64).map_err(|_| LARGE)?;
                if !values.contains(&number) {
                    return Err(format!("holds the value {number}, which is not known"));
                }
                whole(number.into())
            }
            Self::Bytes | Self::Message(_) => Ok(Value::Bytes(length(bytes)?)),
            Self::String => {
                let text = length(bytes)?;
                core::str::from_utf8(text).map_err(|_| "holds a text that is none")?;
                Ok(Value::Bytes(text))
            }
        }
    }
}

fn zigzag(number: u64) -> i64 {
    (number >> 1) as i64 ^ -((number & 1) as i64)
}

fn varint(bytes: &mut &[u8]) -> Result<u64, String> {
    let mut number = 0;
    for shift in (0..64).step_by(7) {
        let (first, rest) = bytes.split_first().ok_or(CUT)?;
        *bytes = rest;
        if shift == 63 && *first > 1 {
            break;
        }
        number |= u64::from(first & 0x7F) << shift;
        if first & 0x80 == 0 {
            return Ok(number);
        }
    }
    Err(CUT.to_string())
}

fn length<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8], String> {
    let count = usize::try_from(varint(bytes)?).map_err(|_| CUT)?;
    let (taken, rest) = bytes.split_at_checked(count).ok_or(CUT)?;
    *bytes = rest;
    Ok(taken)
}

fn fixed<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], String> {
    let (taken, rest) = bytes.split_first_chunk().ok_or(CUT)?;
    *bytes = rest;
    Ok(*taken)
}
