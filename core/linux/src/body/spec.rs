//! What the new core takes from a spec, and what it refuses in one. Every field that is wrong is named, and an
//! old form is refused with what to write instead.
//!
//! What a box holds is handed on as it is written: who starts the parts has to judge it. Whether a part uses
//! what another one gives is judged when both have said hello, and not here: the spec only says who is joined to
//! whom.

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1beta1::{EventLimits, Plugin, Spec, plugin::Role};
use adam_contract::core::v1beta1::{Box as Contents, Program};
use adam_contract::unknown::unknown_parts;
use adam_core_decide::Kind;
use prost::Message;
use prost_reflect::DescriptorPool;

/// Most bytes of a spec.
const MAX_SPEC: usize = 8 << 20;
/// Most parts of a spec, kinds of its own, devices and streams of one part that may instruct, sources that may
/// instruct, and parts that one part uses.
const MAX_PARTS: usize = 64;
const MAX_KINDS: usize = 64;
const MAX_TRUSTED: usize = 256;
const MAX_USES: usize = 32;
/// Most bytes of a source of the host.
const MAX_SOURCE: usize = 256;
/// Most bytes of what is wrong in a refusal; a longer one does not reach every caller.
const MAX_TOLD: usize = 4 << 10;
/// How long a unit may be away before nobody can tell what became of its actions.
const AWAY_MS: u32 = 15 * 60 * 1000;

/// What a spec says of a body.
pub struct Body {
    /// The agent's name.
    pub name: String,
    /// In the order of the spec.
    pub parts: Vec<Part>,
    /// The part that what the host says goes to. None: no part names a key, and the host names none.
    pub talks: Option<String>,
    /// The sources of the host whose texts may be an instruction.
    pub trusted_sources: Vec<String>,
    /// The kinds that the body brings beside the common ones.
    pub kinds: Vec<Kind>,
    /// How long events are kept.
    pub events: EventLimits,
    /// The organisation shuts the internet to its parts. Who starts one tells it.
    pub internet_limited: bool,
}

/// What a spec says of one part.
#[derive(Clone, PartialEq, Debug)]
pub struct Part {
    /// `[a-z0-9-]`, once in a spec.
    pub name: String,
    /// What runs.
    pub program: Option<Program>,
    /// The container image, for a host that makes a Pod.
    pub image: String,
    /// What its box holds.
    pub contents: Option<Contents>,
    /// What the boxes hold that it opens for commands. None: it opens none.
    pub command_box: Option<Contents>,
    /// For the part alone.
    pub settings: Option<prost_types::Struct>,
    /// The name of the key of a model's API, or empty.
    pub key: String,
    /// The core keeps its state and what it has to take in.
    pub remembers: bool,
    /// Where the spec says that what runs on its units can get to. Unspecified: it does not say.
    pub reach: adam_link::Reach,
    /// It may halt the body.
    pub may_halt: bool,
    /// Whose devices it uses.
    pub uses: Uses,
    /// What of it may be an instruction.
    pub trusted: Vec<String>,
    /// How long a unit of it may be away before nobody can tell what became of its actions.
    pub away_after_ms: u32,
    /// [`Body::internet_limited`], which each part is told at its start. It is here too so that a part that runs is
    /// started anew when it changes.
    pub internet_limited: bool,
}

/// Whose devices a part uses.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Uses {
    /// All that the others give, of the kinds that it can read. No part of the spec says what it uses.
    All,
    /// The part's own word for a thing, and the name of the part behind it.
    Of(Vec<(String, String)>),
}

/// Reads a spec. The error names what does not hold.
pub fn read(bytes: &[u8]) -> Result<Body, String> {
    if bytes.len() > MAX_SPEC {
        return Err("the spec has more than 8 MiB".to_owned());
    }
    let pool = DescriptorPool::decode(DESCRIPTORS).map_err(|error| error.to_string())?;
    let form = pool
        .get_message_by_name("adam.body.v1beta1.Spec")
        .ok_or("the contract has no Spec")?;
    let mut wrong = Wrong(unknown_parts(&form, bytes).map_err(|error| error.to_string())?);
    for field in &mut wrong.0 {
        field.push_str(" is not known");
    }
    let spec = Spec::decode(bytes).map_err(|error| error.to_string())?;
    // Before all else, which takes longer the more there is.
    if spec.plugins.len() > MAX_PARTS {
        return Err(format!("plugins: more than {MAX_PARTS}"));
    }
    if spec.kinds.len() > MAX_KINDS {
        return Err(format!("kinds: more than {MAX_KINDS}"));
    }

    wrong.must(is_name(&spec.name), "name", "is not a name");
    old_form(&spec, &mut wrong);
    let kinds = kinds(&spec, &mut wrong);
    let names = names(&spec, &mut wrong);
    let talks = talks(&spec, &names, &mut wrong);
    one_opens_boxes(&spec, &mut wrong);
    let joined = spec.plugins.iter().any(|plugin| !plugin.uses.is_empty());
    let parts = spec
        .plugins
        .into_iter()
        .enumerate()
        .map(|(at, plugin)| Part {
            internet_limited: spec.internet_limited,
            ..part(at, plugin, joined, &names, &mut wrong)
        })
        .collect();
    let from = spec.host.as_ref().map_or("", |host| host.from.as_str());
    wrong.must(
        from.is_empty() || names.contains(from),
        "host.from",
        &format!("names `{from}`, which is no plugin"),
    );
    let trusted_sources = spec.host.map(|host| host.trusted_sources);
    let trusted_sources = trusted_sources.unwrap_or_default();
    let many = trusted_sources.len() > MAX_TRUSTED;
    let long = trusted_sources.iter().any(|one| one.len() > MAX_SOURCE);
    wrong.must(
        !many && !long,
        "host.trusted_sources",
        "are more than 256, or one has more than 256 bytes",
    );

    wrong.told()?;
    Ok(Body {
        name: spec.name,
        parts,
        talks,
        trusted_sources,
        kinds,
        events: spec.events.unwrap_or_default(),
        internet_limited: spec.internet_limited,
    })
}

/// What is wrong with a spec.
struct Wrong(Vec<String>);

impl Wrong {
    fn must(&mut self, holds: bool, field: &str, problem: &str) {
        if !holds {
            self.0.push(format!("{field} {problem}"));
        }
    }

    /// As much of it as fits, and how much more there is.
    fn told(&self) -> Result<(), String> {
        let mut told = String::new();
        for (at, one) in self.0.iter().enumerate() {
            if told.len() + one.len() > MAX_TOLD {
                return Err(format!("{told}and {} more", self.0.len() - at));
            }
            told.push_str(one);
            if at + 1 < self.0.len() {
                told.push_str("; ");
            }
        }
        if told.is_empty() { Ok(()) } else { Err(told) }
    }
}

/// Refuses what the spec of the old core says in a way that is no more.
fn old_form(spec: &Spec, wrong: &mut Wrong) {
    wrong.must(
        spec.routes.is_empty(),
        "routes",
        "is the old form: under `uses` of a part, write `<its word>: <the part behind it>`, and in \
         `host.to` the part that the host talks with",
    );
    wrong.must(
        spec.seats.is_empty(),
        "seats",
        "is the old form: name the part itself under `uses` and in `host.to`",
    );
    wrong.must(
        spec.host_connections.is_empty(),
        "host_connections",
        "belongs to a later version",
    );
    wrong.must(
        spec.memory.is_none(),
        "memory",
        "belongs to a later version",
    );
    for (at, plugin) in spec.plugins.iter().enumerate() {
        let (role, write) = match &plugin.role {
            None => continue,
            Some(Role::Brain(_)) => (
                "brain",
                "is the old form: write `remembers`, `key` and `settings` on the plugin itself",
            ),
            Some(Role::Connection(_)) => (
                "connection",
                "is the old form: leave it out, and write `trusted` and `away_limit_ms` on the plugin itself",
            ),
            Some(Role::Checker(_)) => ("checker", "belongs to a later version"),
        };
        wrong.must(false, &format!("plugins[{at}].{role}"), write);
    }
}

/// The kinds of the packages of the spec.
fn kinds(spec: &Spec, wrong: &mut Wrong) -> Vec<Kind> {
    let mut kinds: Vec<Kind> = Vec::new();
    for (at, package) in spec.kinds.iter().enumerate() {
        match Kind::parse(&package.package) {
            Ok(kind) => {
                let new = !kinds.iter().any(|one| one.name == kind.name);
                let field = format!("kinds[{at}] ({})", kind.name);
                wrong.must(new, &field, "is there already");
                kinds.push(kind);
            }
            Err(error) => wrong.0.push(format!("kinds[{at}]: {error}")),
        }
    }
    kinds
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The names of the parts.
fn names(spec: &Spec, wrong: &mut Wrong) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (at, plugin) in spec.plugins.iter().enumerate() {
        let field = format!("plugins[{at}].name");
        let reserved = ["host", "core", "launcher"].contains(&plugin.name.as_str());
        wrong.must(
            is_name(&plugin.name) && !reserved,
            &field,
            "is not a name for a plugin",
        );
        wrong.must(names.insert(plugin.name.clone()), &field, "is there twice");
    }
    names
}

/// A launcher opens the boxes for commands for one plugin of a body alone.
fn one_opens_boxes(spec: &Spec, wrong: &mut Wrong) {
    let plugins = spec.plugins.iter().enumerate();
    let mut opening = plugins.filter(|(_, plugin)| plugin.command_box.is_some());
    if let (Some((_, first)), Some((at, _))) = (opening.next(), opening.next()) {
        let why = format!("`{}` has one already: one plugin alone has it", first.name);
        wrong.must(false, &format!("plugins[{at}].command_box"), &why);
    }
}

/// The part that the host talks with.
fn talks(spec: &Spec, names: &BTreeSet<String>, wrong: &mut Wrong) -> Option<String> {
    let to = spec.host.as_ref().map_or("", |host| host.to.as_str());
    if !to.is_empty() {
        wrong.must(
            names.contains(to),
            "host.to",
            &format!("names `{to}`, which is no plugin"),
        );
        return Some(to.to_owned());
    }
    let mut remembering = spec.plugins.iter().filter(|plugin| plugin.remembers);
    let first = remembering.next()?;
    if let Some(second) = remembering.next() {
        let both = format!("is not said: write `{}` or `{}`", first.name, second.name);
        wrong.must(false, "host.to", &both);
    }
    Some(first.name.clone())
}

fn part(
    at: usize,
    plugin: Plugin,
    joined: bool,
    names: &BTreeSet<String>,
    wrong: &mut Wrong,
) -> Part {
    let field = format!("plugins[{at}]");
    let uses = uses(&field, &plugin, names, wrong);
    let key_holds = plugin.key.is_empty() || is_name(&plugin.key);
    wrong.must(key_holds, &format!("{field}.key"), "is not a name");
    wrong.must(
        plugin.trusted.len() <= MAX_TRUSTED,
        &format!("{field}.trusted"),
        "has more than 256",
    );
    for one in plugin.trusted.iter().take(MAX_TRUSTED) {
        let words: Vec<&str> = one.split('.').collect();
        let holds = matches!(words.len(), 2 | 3) && words.iter().all(|word| !word.is_empty());
        let shown = format!("{field}.trusted (`{one}`)");
        wrong.must(
            holds,
            &shown,
            "is not `<unit>.<device>` or `<unit>.<device>.<stream>`",
        );
    }
    let away = match plugin.away_limit_ms {
        0 => AWAY_MS,
        ms => u32::try_from(ms).unwrap_or(u32::MAX),
    };
    Part {
        name: plugin.name,
        program: plugin.program,
        image: plugin.image,
        contents: plugin.r#box,
        command_box: plugin.command_box,
        settings: plugin.settings,
        key: plugin.key,
        remembers: plugin.remembers,
        // The two contracts number them alike.
        reach: adam_link::Reach::try_from(plugin.reach).unwrap_or_default(),
        may_halt: plugin.may_halt,
        uses: if joined { Uses::Of(uses) } else { Uses::All },
        trusted: plugin.trusted,
        away_after_ms: away,
        // Said for the whole body, not for one plugin.
        internet_limited: false,
    }
}

/// The parts behind the words of a part, by word.
fn uses(
    field: &str,
    plugin: &Plugin,
    names: &BTreeSet<String>,
    wrong: &mut Wrong,
) -> Vec<(String, String)> {
    if plugin.uses.len() > MAX_USES {
        wrong.must(false, &format!("{field}.uses"), "has more than 32");
        return Vec::new();
    }
    // A map has no order: by word, so that the same spec always reads the same.
    let sorted: BTreeMap<&String, &String> = plugin.uses.iter().collect();
    for (word, behind) in &sorted {
        let shown = format!("{field}.uses.{word} of `{}`", plugin.name);
        wrong.must(is_name(word), &shown, "is not a word: `[a-z0-9-]`");
        if *behind == &plugin.name {
            wrong.must(false, &shown, "names the part itself");
        } else {
            let known = names.contains(behind.as_str());
            wrong.must(
                known,
                &shown,
                &format!("names `{behind}`, which is no plugin"),
            );
        }
    }
    sorted
        .into_iter()
        .map(|(word, behind)| (word.clone(), behind.clone()))
        .collect()
}
