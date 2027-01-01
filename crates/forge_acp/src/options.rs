//! What the user can choose for one session: agent, model and reasoning level.

use agent_client_protocol::Error;
use agent_client_protocol::v1::schema::{
    SessionConfigOption, SessionConfigOptionCategory, SessionConfigOptionValue,
    SessionConfigSelectGroup, SessionConfigSelectOption,
};
use forge_domain::{Agent, AgentId, AgentOverride, Effort, ModelId, ProviderId, ProviderModels};

use crate::convert;

const AGENT: &str = "agent";
const MODEL: &str = "model";
const EFFORT: &str = "reasoning";

/// Keeps the reasoning level of the configuration
const DEFAULT_EFFORT: &str = "default";

const EFFORTS: [Effort; 7] = [
    Effort::None,
    Effort::Minimal,
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::XHigh,
    Effort::Max,
];

/// The choices of the user for the next prompts of a session.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Choice {
    /// Agent that answers
    pub agent: AgentId,
    /// Settings that replace the configured ones
    pub settings: AgentOverride,
}

/// The available agents and models of a session, and what is chosen.
#[derive(Debug, Default)]
pub struct Options {
    agents: Vec<Agent>,
    models: Vec<ProviderModels>,
    choice: Choice,
}

impl Options {
    /// Creates the options with nothing changed by the user.
    ///
    /// # Arguments
    /// * `agents` - The available agents with their configured models
    /// * `models` - The known models. Those of the agents are added if they are
    ///   missing, because a provider may not answer
    /// * `active` - The agent that answers until the user chooses another one
    pub fn new(mut agents: Vec<Agent>, mut models: Vec<ProviderModels>, active: AgentId) -> Self {
        agents.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        for agent in &agents {
            add_model(&mut models, &agent.provider, &agent.model);
        }
        models.retain(|provider| !provider.models.is_empty());
        models.sort_by(|a, b| a.provider_id.as_ref().cmp(b.provider_id.as_ref()));
        for provider in &mut models {
            provider
                .models
                .sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        }
        let choice = Choice { agent: active, settings: AgentOverride::default() };
        Self { agents, models, choice }
    }

    /// Returns what is chosen now.
    pub fn choice(&self) -> Choice {
        self.choice.clone()
    }

    /// Changes one option.
    ///
    /// # Arguments
    /// * `id` - Identifies the option
    /// * `value` - The new value, as offered by [`Options::to_config`]
    ///
    /// # Errors
    /// Returns an error if the option or the value is not offered.
    pub fn choose(&mut self, id: &str, value: &SessionConfigOptionValue) -> Result<(), Error> {
        let unknown = || convert::invalid_params("The session does not offer this value");
        let SessionConfigOptionValue::ValueId { value } = value else {
            return Err(unknown());
        };
        let value = value.0.as_ref();
        match id {
            AGENT => {
                let mut agents = self.agents.iter();
                let agent = agents.find(|agent| agent.id.as_str() == value);
                self.choice.agent = agent.ok_or_else(unknown)?.id.clone();
            }
            MODEL => {
                let model = self
                    .models
                    .iter()
                    .flat_map(|provider| {
                        let models = provider.models.iter();
                        models.map(|model| (&provider.provider_id, &model.id))
                    })
                    .find(|(provider, model)| model_value(provider, model) == value)
                    .ok_or_else(unknown)?;
                self.choice.settings.model = Some((model.0.clone(), model.1.clone()));
            }
            EFFORT if value == DEFAULT_EFFORT => self.choice.settings.effort = None,
            EFFORT => {
                let mut efforts = EFFORTS.into_iter();
                let effort = efforts.find(|effort| effort.to_string() == value);
                self.choice.settings.effort = Some(effort.ok_or_else(unknown)?);
            }
            _ => {
                return Err(convert::invalid_params(
                    "The session does not have this option",
                ));
            }
        }
        Ok(())
    }

    /// Converts the options for the client, with the chosen values.
    pub fn to_config(&self) -> Vec<SessionConfigOption> {
        let agents: Vec<_> = self
            .agents
            .iter()
            .map(|agent| {
                let title = agent.title.as_deref().map(one_line);
                SessionConfigSelectOption::new(agent.id.to_string(), agent.id.to_string())
                    .description(title)
            })
            .collect();
        let agent = SessionConfigOption::select(
            AGENT,
            "Agent",
            self.choice.agent.as_str().to_string(),
            agents,
        )
        .category(SessionConfigOptionCategory::Mode);

        let model = self.current_model().map(|(provider, model)| {
            let groups: Vec<_> = self.models.iter().map(model_group).collect();
            SessionConfigOption::select(MODEL, "Model", model_value(provider, model), groups)
                .category(SessionConfigOptionCategory::Model)
        });

        let effort = self.choice.settings.effort.as_ref();
        let effort = effort.map_or_else(|| DEFAULT_EFFORT.to_string(), Effort::to_string);
        let efforts: Vec<_> = std::iter::once(DEFAULT_EFFORT.to_string())
            .chain(EFFORTS.iter().map(Effort::to_string))
            .map(|effort| SessionConfigSelectOption::new(effort.clone(), effort))
            .collect();
        let effort = SessionConfigOption::select(EFFORT, "Reasoning", effort, efforts)
            .category(SessionConfigOptionCategory::ThoughtLevel);

        std::iter::once(agent)
            .chain(model)
            .chain([effort])
            .collect()
    }

    /// The chosen model, or that of the agent.
    fn current_model(&self) -> Option<(&ProviderId, &ModelId)> {
        if let Some((provider, model)) = &self.choice.settings.model {
            return Some((provider, model));
        }
        let mut agents = self.agents.iter();
        let agent = agents.find(|agent| agent.id == self.choice.agent)?;
        Some((&agent.provider, &agent.model))
    }
}

fn add_model(models: &mut Vec<ProviderModels>, provider: &ProviderId, model: &ModelId) {
    let missing = || forge_domain::Model::new(model.clone());
    match models.iter_mut().find(|it| it.provider_id == *provider) {
        Some(known) if known.models.iter().any(|it| it.id == *model) => {}
        Some(known) => known.models.push(missing()),
        None => {
            models.push(ProviderModels { provider_id: provider.clone(), models: vec![missing()] })
        }
    }
}

fn model_group(provider: &ProviderModels) -> SessionConfigSelectGroup {
    let id = &provider.provider_id;
    let models: Vec<_> = provider
        .models
        .iter()
        .map(|model| {
            let name = model.name.as_deref().unwrap_or(model.id.as_str());
            SessionConfigSelectOption::new(model_value(id, &model.id), one_line(name))
        })
        .collect();
    SessionConfigSelectGroup::new(id.as_ref().to_string(), id.to_string(), models)
}

/// Names the provider too, because several can offer the same model.
fn model_value(provider: &ProviderId, model: &ModelId) -> String {
    format!("{}/{}", provider.as_ref(), model.as_str())
}

fn one_line(text: &str) -> String {
    convert::plain_text(text).replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use forge_domain::Model;
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    use super::*;

    fn agent(id: &str, model: &str) -> Agent {
        Agent::new(AgentId::new(id), ProviderId::ANTHROPIC, ModelId::new(model))
    }

    fn fixture() -> Options {
        let agents = vec![
            agent("wissetty", "opus").title("Works\non code"),
            agent("muse", "own"),
        ];
        let models = [ProviderId::OPENAI, ProviderId::ANTHROPIC].map(|provider_id| {
            let models = vec![Model::new("opus").name("Opus".to_string())];
            ProviderModels { provider_id, models }
        });
        Options::new(agents, models.into(), AgentId::WISSETTY)
    }

    fn choose(options: &mut Options, id: &str, value: &str) -> bool {
        options
            .choose(id, &SessionConfigOptionValue::from(value))
            .is_ok()
    }

    /// The chosen values, in the order of the options
    fn current(options: &Options) -> Vec<Value> {
        let config = serde_json::to_value(options.to_config()).unwrap();
        let options = config.as_array().unwrap();
        options
            .iter()
            .map(|option| option["currentValue"].clone())
            .collect()
    }

    #[test]
    fn test_options_have_all_agents_and_models() {
        let config = serde_json::to_value(fixture().to_config()).unwrap();

        let actual = (
            config[0]["options"].clone(),
            config[1]["options"].clone(),
            config[2]["options"].as_array().unwrap().len(),
        );

        let expected = (
            json!([
                { "value": "muse", "name": "muse" },
                { "value": "wissetty", "name": "wissetty", "description": "Works on code" },
            ]),
            json!([
                { "group": "anthropic", "name": "Anthropic", "options": [
                    { "value": "anthropic/opus", "name": "Opus" },
                    { "value": "anthropic/own", "name": "own" },
                ] },
                { "group": "openai", "name": "OpenAI", "options": [
                    { "value": "openai/opus", "name": "Opus" },
                ] },
            ]),
            8,
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_current_model_is_that_of_the_agent_until_one_is_chosen() {
        let mut fixture = fixture();

        let mut actual = vec![current(&fixture)];
        choose(&mut fixture, "agent", "muse");
        actual.push(current(&fixture));
        choose(&mut fixture, "model", "openai/opus");
        choose(&mut fixture, "reasoning", "high");
        actual.push(current(&fixture));

        let expected = vec![
            vec![json!("wissetty"), json!("anthropic/opus"), json!("default")],
            vec![json!("muse"), json!("anthropic/own"), json!("default")],
            vec![json!("muse"), json!("openai/opus"), json!("high")],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_choice_has_only_what_the_user_changed() {
        let mut fixture = fixture();
        choose(&mut fixture, "reasoning", "high");
        choose(&mut fixture, "reasoning", "default");
        choose(&mut fixture, "model", "openai/opus");

        let actual = fixture.choice();

        let expected = Choice {
            agent: AgentId::WISSETTY,
            settings: AgentOverride::default().model((ProviderId::OPENAI, ModelId::new("opus"))),
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_unknown_values_change_nothing() {
        let mut fixture = fixture();

        let accepted = [
            choose(&mut fixture, "agent", "else"),
            choose(&mut fixture, "model", "opus"),
            choose(&mut fixture, "reasoning", "HIGH"),
            choose(&mut fixture, "else", "high"),
            fixture.choose("agent", &true.into()).is_ok(),
        ];
        let actual = (accepted, fixture.choice());

        let expected = (
            [false; 5],
            Choice { agent: AgentId::WISSETTY, settings: AgentOverride::default() },
        );
        assert_eq!(actual, expected);
    }
}
