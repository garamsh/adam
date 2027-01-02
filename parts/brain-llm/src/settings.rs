//! What the spec says of the brain in its settings, as a part of the Link contract is started.
//! A name that the brain does not know is refused, so that no word of the spec is passed over.

use std::collections::BTreeMap;

use adam_sdk::given::{Brain, Given, Model, Part, Price, TaskLimits, Value};

/// A setting that is not taken.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// No setting of the brain has this name.
    #[error("the setting {0} is not one of the brain")]
    Unknown(String),
    /// The value is not of the sort that the setting takes.
    #[error("the setting {0} has no value of its sort")]
    Value(String),
}

/// The settings below one name, with each taken at most once.
struct Map<'a> {
    at: String,
    left: BTreeMap<&'a str, &'a Value>,
}

impl<'a> Map<'a> {
    fn new(at: String, map: &'a BTreeMap<String, Value>) -> Self {
        let left = map.iter().map(|(name, value)| (name.as_str(), value));
        Self {
            at,
            left: left.collect(),
        }
    }

    fn name(&self, name: &str) -> String {
        format!("{}{name}", self.at)
    }

    fn text(&mut self, name: &str) -> Result<String, SettingsError> {
        match self.left.remove(name) {
            None => Ok(String::new()),
            Some(Value::Text(text)) => Ok(text.clone()),
            Some(_) => Err(SettingsError::Value(self.name(name))),
        }
    }

    /// A whole number of zero or more, or zero where it is not named.
    fn number<N: TryFrom<u64>>(&mut self, name: &str) -> Result<N, SettingsError> {
        // The largest number up to which every whole one has its own form.
        const EXACT: f64 = 9_007_199_254_740_992.0;
        let number = match self.left.remove(name) {
            None => Some(0),
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the number is whole and in range"
            )]
            Some(Value::Number(n)) if n.fract() == 0.0 && (0.0..=EXACT).contains(n) => {
                Some(*n as u64)
            }
            Some(_) => None,
        };
        let number = number.and_then(|n| N::try_from(n).ok());
        number.ok_or_else(|| SettingsError::Value(self.name(name)))
    }

    fn map(&mut self, name: &str) -> Result<Option<Map<'a>>, SettingsError> {
        match self.left.remove(name) {
            None => Ok(None),
            Some(Value::Map(map)) => Ok(Some(Map::new(format!("{}.", self.name(name)), map))),
            Some(_) => Err(SettingsError::Value(self.name(name))),
        }
    }

    fn end(self) -> Result<(), SettingsError> {
        match self.left.keys().next() {
            None => Ok(()),
            Some(name) => Err(SettingsError::Unknown(self.name(name))),
        }
    }
}

fn model(mut map: Map<'_>) -> Result<Model, SettingsError> {
    let price = match map.map("price")? {
        None => None,
        Some(mut price) => {
            let read = Price {
                input: price.number("input")?,
                cache_write: price.number("cache_write")?,
                cache_read: price.number("cache_read")?,
                output: price.number("output")?,
            };
            price.end()?;
            Some(read)
        }
    };
    let model = Model {
        provider: map.text("provider")?,
        name: map.text("name")?,
        window_tokens: map.number("window_tokens")?,
        max_answer_tokens: map.number("max_answer_tokens")?,
        price,
    };
    map.end()?;
    Ok(model)
}

/// What [`crate::serve`] takes, made of what the part was started with.
///
/// # Errors
///
/// When a setting has a name that the brain does not know, or a value of another sort.
pub fn given(part: Part) -> Result<Given, SettingsError> {
    let mut settings = Map::new(String::new(), &part.settings);
    let instructions = settings.text("instructions")?;
    let results_folder = settings.text("results_folder")?;
    let models = match settings.left.remove("models") {
        None => Vec::new(),
        Some(Value::List(list)) => {
            let each = list.iter().enumerate().map(|(at, value)| match value {
                Value::Map(map) => model(Map::new(format!("models[{at}]."), map)),
                _ => Err(SettingsError::Value(format!("models[{at}]"))),
            });
            each.collect::<Result<_, _>>()?
        }
        Some(_) => return Err(SettingsError::Value("models".to_owned())),
    };
    let mut limits = TaskLimits::default();
    if let Some(mut map) = settings.map("limits")? {
        limits = TaskLimits {
            max_steps: map.number("max_steps")?,
            max_cost_microusd: map.number("max_cost_microusd")?,
            max_time_ms: map.number("max_time_ms")?,
            max_command_ms: map.number("max_command_ms")?,
        };
        map.end()?;
    }
    // The address of the model's API is read where the API is set up, and the names where the mind is.
    let named: Vec<(String, Value)> = ["base_url", "programs", "visible_tools"]
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), settings.left.remove(name)?.clone())))
        .collect();
    // How long the brain waits for its parts is read where it is set up. 0: not said.
    let parts_wait = settings.number::<u32>("parts_wait_ms")?;
    settings.end()?;
    let parts_wait = (parts_wait > 0).then(|| {
        let ms = Value::Number(f64::from(parts_wait));
        ("parts_wait_ms".to_owned(), ms)
    });
    let rest = named.into_iter().chain(parts_wait);
    Ok(Given {
        plugin: part.name,
        settings: rest.collect(),
        endpoints: part.endpoints,
        secrets: part.secrets,
        brain: Some(Brain {
            instructions,
            models,
            limits,
            internet_limited: part.internet_limited,
            results_folder,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map<const N: usize>(entries: [(&str, Value); N]) -> BTreeMap<String, Value> {
        let entries = entries.map(|(name, value)| (name.to_owned(), value));
        entries.into_iter().collect()
    }

    fn part(settings: BTreeMap<String, Value>) -> Part {
        Part {
            name: "mind".to_owned(),
            settings,
            ..Part::default()
        }
    }

    #[test]
    fn the_wait_for_the_parts_is_handed_on_where_it_is_said() {
        let said = part(map([("parts_wait_ms", Value::Number(3000.0))]));
        let given = given(said).unwrap();
        assert_eq!(
            given.settings.get("parts_wait_ms"),
            Some(&Value::Number(3000.0))
        );
    }

    #[test]
    fn the_settings_say_the_instructions_the_models_and_the_limits() {
        let model = map([
            ("provider", Value::Text("anthropic".to_owned())),
            ("name", Value::Text("m".to_owned())),
            ("window_tokens", Value::Number(1000.0)),
        ]);
        let settings = map([
            ("instructions", Value::Text("be brief".to_owned())),
            ("models", Value::List(vec![Value::Map(model)])),
            (
                "limits",
                Value::Map(map([("max_steps", Value::Number(3.0))])),
            ),
        ]);
        let brain = given(part(settings)).ok().and_then(|given| given.brain);
        let read = brain.map(|brain| {
            let model = brain.models.first().map(|m| m.window_tokens);
            (brain.instructions, model, brain.limits.max_steps)
        });
        assert_eq!(read, Some(("be brief".to_owned(), Some(1000), 3)));
    }

    #[test]
    fn a_name_the_brain_does_not_know_and_a_value_of_another_sort_are_refused() {
        let unknown = map([(
            "limits",
            Value::Map(map([("max_stpes", Value::Number(3.0))])),
        )]);
        let refused = given(part(unknown));
        assert_eq!(
            refused,
            Err(SettingsError::Unknown("limits.max_stpes".to_owned()))
        );
        let half = map([(
            "limits",
            Value::Map(map([("max_steps", Value::Number(0.5))])),
        )]);
        let refused = given(part(half));
        assert_eq!(
            refused,
            Err(SettingsError::Value("limits.max_steps".to_owned()))
        );
    }
}
