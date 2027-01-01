use derive_setters::Setters;

use crate::{Agent, Effort, ModelId, ProviderId, ReasoningConfig};

/// Settings that replace those of the agents in one application instance. The
/// configuration files stay as they are.
#[derive(Debug, Default, Clone, PartialEq, Setters)]
#[setters(strip_option, into)]
pub struct AgentOverride {
    /// Provider and model to use
    pub model: Option<(ProviderId, ModelId)>,
    /// Reasoning level to use
    pub effort: Option<Effort>,
}

impl AgentOverride {
    /// Applies the settings to the active agent, and to another agent only
    /// where it uses a default, so an agent with an own model keeps it.
    ///
    /// # Arguments
    /// * `agent` - The agent to change
    /// * `is_active` - Whether the user works with this agent
    /// * `default` - The configured provider and model
    pub fn apply(
        &self,
        mut agent: Agent,
        is_active: bool,
        default: Option<&(ProviderId, ModelId)>,
    ) -> Agent {
        let uses_default = default
            .is_some_and(|(provider, model)| agent.provider == *provider && agent.model == *model);
        if let Some((provider, model)) = &self.model
            && (is_active || uses_default)
        {
            agent.provider = provider.clone();
            agent.model = model.clone();
        }

        let has_effort = agent
            .reasoning
            .as_ref()
            .is_some_and(|reasoning| reasoning.effort.is_some());
        if let Some(effort) = &self.effort
            && (is_active || !has_effort)
        {
            let mut reasoning = agent
                .reasoning
                .take()
                .unwrap_or_else(ReasoningConfig::default)
                .effort(effort.clone());
            if *effort != Effort::None {
                // `enabled = false` would win over the level
                reasoning.enabled = Some(true);
            }
            agent.reasoning = Some(reasoning);
        }
        agent
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::AgentId;

    fn default() -> (ProviderId, ModelId) {
        (ProviderId::ANTHROPIC, ModelId::new("default"))
    }

    fn agent(model: &str) -> Agent {
        Agent::new(
            AgentId::new("test"),
            ProviderId::ANTHROPIC,
            ModelId::new(model),
        )
    }

    fn fixture() -> AgentOverride {
        AgentOverride::default()
            .model((ProviderId::OPENAI, ModelId::new("chosen")))
            .effort(Effort::High)
    }

    fn chosen(reasoning: ReasoningConfig) -> Agent {
        agent("chosen")
            .provider(ProviderId::OPENAI)
            .reasoning(reasoning)
    }

    #[test]
    fn test_active_agent_gets_all_settings() {
        let own = ReasoningConfig::default()
            .enabled(false)
            .effort(Effort::Low);

        let actual = fixture().apply(agent("own").reasoning(own), true, Some(&default()));

        let expected = chosen(
            ReasoningConfig::default()
                .enabled(true)
                .effort(Effort::High),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_other_agent_keeps_its_own_settings() {
        let own = ReasoningConfig::default().effort(Effort::Low);
        let fixture_agent = agent("own").reasoning(own);

        let actual = fixture().apply(fixture_agent.clone(), false, Some(&default()));

        let expected = fixture_agent;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_other_agent_with_defaults_gets_all_settings() {
        let actual = fixture().apply(agent("default"), false, Some(&default()));

        let expected = chosen(
            ReasoningConfig::default()
                .enabled(true)
                .effort(Effort::High),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_no_reasoning_does_not_enable_it() {
        let fixture = AgentOverride::default().effort(Effort::None);

        let actual = fixture.apply(agent("own"), true, None);

        let expected = agent("own").reasoning(ReasoningConfig::default().effort(Effort::None));
        assert_eq!(actual, expected);
    }
}
