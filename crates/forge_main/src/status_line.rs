use std::collections::HashMap;

use derive_setters::Setters;
use forge_domain::{ConversationId, GenerationSpeed, TokenCount};
use forge_spinner::{StatusPart, Tone};

use crate::ui::escape_control_characters;
use crate::utils::humanize_number;

/// Share of the compaction limit, or else of the context window, from which the
/// use of the context is a warning.
const WARNING_PERCENTAGE: usize = 80;

/// Values of the status row below the spinner. Unknown values are left out.
#[derive(Debug, Default, Clone, PartialEq, Setters)]
#[setters(strip_option, into)]
pub struct StatusLine {
    /// Name of the active agent.
    pub agent: Option<String>,
    /// Provider of the agent.
    pub provider: Option<String>,
    /// Model of the agent.
    pub model: Option<String>,
    /// Working directory, formatted for display.
    pub directory: Option<String>,
    /// Git branch of the working directory.
    pub branch: Option<String>,
    /// Tokens in the context of the last request.
    pub tokens: Option<TokenCount>,
    /// Number of tokens at which the automatic compaction starts.
    pub compaction_limit: Option<usize>,
    /// Size of the context window of the model in tokens.
    pub context_window: Option<u64>,
    /// Tokens in the context and context window of each working subagent.
    pub subagents: HashMap<ConversationId, (TokenCount, Option<u64>)>,
    /// Last known speed: of the main agent, the sum over the generating
    /// subagents, or of the last subagent that generated.
    pub speed: Option<GenerationSpeed>,
    /// Tokens per second of each subagent that is generating.
    pub generating: HashMap<ConversationId, f64>,
}

impl StatusLine {
    /// Builds the parts in display order. The rank sets what a narrow terminal
    /// loses first: directory, branch, model, speed (its average before its
    /// sum), agent, compaction limit, use of the context and at last the
    /// subagents, because the use of their context is the only one that changes
    /// while they work.
    pub fn parts(&self) -> Vec<StatusPart> {
        let model = match (&self.provider, &self.model) {
            (Some(provider), Some(model)) => Some(format!("{provider}/{model}")),
            (provider, model) => model.clone().or_else(|| provider.clone()),
        };

        let part = |text: Option<String>, tone, rank| {
            text.map(|text| StatusPart::with_tone(escape_control_characters(&text), tone, rank))
        };

        [
            part(self.agent.clone(), Tone::Normal, 5),
            part(model, Tone::Muted, 3),
            part(self.directory.clone(), Tone::Muted, 1),
            part(self.branch.clone(), Tone::Muted, 2),
            self.context(),
            part(self.compaction(), Tone::Muted, 6),
            self.subagent_context(),
            self.speed_part(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Takes over the speed of the main agent. An unknown speed keeps the last
    /// one.
    ///
    /// # Arguments
    ///
    /// * `speed` - Its speed, `None` when it is not known
    pub fn set_speed(&mut self, speed: Option<GenerationSpeed>) {
        self.speed = speed.filter(is_visible).or(self.speed);
    }

    /// Takes over the speed of a subagent. At the end of its answer, or when
    /// its speed is not known, it leaves the sum. When no other subagent
    /// generates, the speed of the answer stays, or else the last one shown.
    ///
    /// # Arguments
    ///
    /// * `id` - Conversation of the subagent
    /// * `speed` - Its speed, `None` when it is not known
    pub fn set_subagent_speed(&mut self, id: ConversationId, speed: Option<GenerationSpeed>) {
        match speed.filter(is_visible) {
            Some(GenerationSpeed::Live(speed)) => {
                self.generating.insert(id, speed);
            }
            speed => {
                self.generating.remove(&id);
                self.set_speed(speed);
            }
        }
        self.update_sum();
    }

    /// Removes a subagent that has ended.
    pub fn remove_subagent(&mut self, id: &ConversationId) {
        self.subagents.remove(id);
        self.generating.remove(id);
        self.update_sum();
    }

    /// Removes all subagents.
    pub fn clear_subagents(&mut self) {
        self.subagents.clear();
        self.generating.clear();
    }

    /// Sets the speed to the sum over the generating subagents. Without any,
    /// the last speed stays.
    fn update_sum(&mut self) {
        if !self.generating.is_empty() {
            self.speed = Some(GenerationSpeed::Live(self.generating.values().sum()));
        }
    }

    fn context(&self) -> Option<StatusPart> {
        let tokens = self.tokens.as_ref()?;
        let part = StatusPart::new("ctx ", 7);
        Some(with_context(
            part,
            tokens,
            self.context_window,
            self.compaction_limit,
        ))
    }

    /// Number of working subagents and the largest of their contexts.
    fn subagent_context(&self) -> Option<StatusPart> {
        let (tokens, window) = self.subagents.values().max_by_key(|(tokens, _)| **tokens)?;
        let label = match self.subagents.len() {
            1 => "1 subagent · ctx ".to_string(),
            count => format!("{count} subagents · max ctx "),
        };
        Some(with_context(
            StatusPart::new(label, 8),
            tokens,
            *window,
            None,
        ))
    }

    /// The speed; a narrow terminal loses the average before the sum.
    fn speed_part(&self) -> Option<StatusPart> {
        let speed = self.speed.filter(is_visible)?;
        let part = StatusPart::with_tone(format_speed(speed), Tone::Normal, 4);
        Some(match self.average_speed(&speed) {
            Some(average) => part.clone().then(average, Tone::Muted).short(part),
            None => part,
        })
    }

    /// The average while several subagents generate.
    fn average_speed(&self, speed: &GenerationSpeed) -> Option<String> {
        let count = self.generating.len();
        (count > 1).then(|| {
            let average = tokens_per_second(speed) / count as f64;
            format!(" (~{average:.0} per agent)")
        })
    }

    fn compaction(&self) -> Option<String> {
        let limit = self.compaction_limit?;
        let text = format!("compact at {}", humanize_number(limit));
        // Rounded to the nearest whole number; a limit of 0 has no percentage.
        let percentage = self.tokens.as_ref().and_then(|tokens| {
            (**tokens)
                .saturating_mul(100)
                .saturating_add(limit / 2)
                .checked_div(limit)
        });
        Some(match percentage {
            Some(percentage) => format!("{text} ({percentage}%)"),
            None => text,
        })
    }
}

fn tokens_per_second(speed: &GenerationSpeed) -> f64 {
    match speed {
        GenerationSpeed::Live(speed) | GenerationSpeed::Exact(speed) => *speed,
    }
}

/// Returns whether the speed does not round to 0. Otherwise it counts as
/// unknown, for example at the end of a stalled stream.
fn is_visible(speed: &GenerationSpeed) -> bool {
    tokens_per_second(speed).round() >= 1.0
}

/// Formats a speed; `~` marks an estimate.
fn format_speed(speed: GenerationSpeed) -> String {
    match speed {
        GenerationSpeed::Live(speed) => format!("~{speed:.0} tok/s"),
        GenerationSpeed::Exact(speed) => format!("{speed:.0} tok/s"),
    }
}

/// Appends the use of a context; `~` marks an estimate.
fn with_context(
    part: StatusPart,
    tokens: &TokenCount,
    window: Option<u64>,
    compaction_limit: Option<usize>,
) -> StatusPart {
    let limit = compaction_limit.or(window.map(|window| window as usize));
    let is_near = limit.is_some_and(|limit| {
        limit > 0 && tokens.saturating_mul(100) >= limit.saturating_mul(WARNING_PERCENTAGE)
    });
    let tone = if is_near { Tone::Warning } else { Tone::Normal };
    let tokens = match tokens {
        TokenCount::Actual(count) => humanize_number(*count),
        TokenCount::Approx(count) => format!("~{}", humanize_number(*count)),
    };
    let part = part.then(tokens, tone);
    match window {
        Some(window) => part.then(
            format!("/{}", humanize_number(window as usize)),
            Tone::Muted,
        ),
        None => part,
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn fixture() -> StatusLine {
        StatusLine::default()
            .agent("WISSETTY")
            .provider("anthropic")
            .model("claude-opus-5-6")
            .directory("~/projects/app")
            .branch("main")
            .tokens(TokenCount::Approx(123_844))
            .compaction_limit(185_000_usize)
            .context_window(1_000_000_u64)
            .speed(GenerationSpeed::Exact(62.0))
    }

    fn context(label: &str, tokens: &str, rank: u8) -> StatusPart {
        StatusPart::new(label, rank).then(tokens, Tone::Normal)
    }

    /// The speed as text, without its tones.
    fn speed_text(status: &StatusLine) -> Option<String> {
        let part = status.speed_part()?;
        let text = forge_spinner::join_parts(&[part], usize::MAX);
        Some(console::strip_ansi_codes(&text).into_owned())
    }

    #[test]
    fn test_context_near_the_limit_is_a_warning() {
        let fixture = |tokens, limit: Option<usize>| StatusLine {
            compaction_limit: limit,
            ..StatusLine::default()
                .tokens(TokenCount::Actual(tokens))
                .context_window(200_000_u64)
        };

        let actual = [
            fixture(79_999, Some(100_000)),
            fixture(80_000, Some(100_000)),
            fixture(80_000, None),
            fixture(160_000, None),
        ]
        .map(|status| status.context().unwrap());

        let context = |tokens, tone| {
            StatusPart::new("ctx ", 7)
                .then(tokens, tone)
                .then("/200.0k", Tone::Muted)
        };
        let expected = [
            context("80.0k", Tone::Normal),
            context("80.0k", Tone::Warning),
            context("80.0k", Tone::Normal),
            context("160.0k", Tone::Warning),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parts_with_all_values() {
        let fixture = fixture();

        let actual = fixture.parts();

        let expected = vec![
            StatusPart::with_tone("WISSETTY", Tone::Normal, 5),
            StatusPart::new("anthropic/claude-opus-5-6", 3),
            StatusPart::new("~/projects/app", 1),
            StatusPart::new("main", 2),
            context("ctx ", "~123.8k", 7).then("/1.0M", Tone::Muted),
            StatusPart::new("compact at 185.0k (67%)", 6),
            StatusPart::with_tone("62 tok/s", Tone::Normal, 4),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parts_leave_out_unknown_values() {
        let fixture = StatusLine::default()
            .agent("SAGE")
            .tokens(TokenCount::Actual(900));

        let actual = fixture.parts();

        let expected = vec![
            StatusPart::with_tone("SAGE", Tone::Normal, 5),
            context("ctx ", "900", 7),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parts_without_percentage_for_limit_zero() {
        let fixture = StatusLine::default()
            .tokens(TokenCount::Actual(900))
            .compaction_limit(0_usize);

        let actual = fixture.parts();

        let expected = vec![
            context("ctx ", "900", 7),
            StatusPart::new("compact at 0", 6),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parts_show_the_largest_context_of_the_subagents() {
        let subagent = |tokens| (ConversationId::generate(), (tokens, Some(262_144)));
        let first = subagent(TokenCount::Actual(12_000));
        let second = subagent(TokenCount::Approx(182_400));

        let actual = [vec![first], vec![first, second]].map(|subagents| {
            StatusLine::default()
                .subagents(subagents.into_iter().collect::<HashMap<_, _>>())
                .parts()
        });

        let expected = [
            vec![context("1 subagent · ctx ", "12.0k", 8).then("/262.1k", Tone::Muted)],
            vec![context("2 subagents · max ctx ", "~182.4k", 8).then("/262.1k", Tone::Muted)],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_speed_of_the_main_agent() {
        let fixture = [
            GenerationSpeed::Live(61.8),
            GenerationSpeed::Exact(62.3),
            GenerationSpeed::Live(0.2),
        ];

        let actual = fixture.map(|speed| StatusLine::default().speed(speed).parts());

        let expected = [
            vec![StatusPart::with_tone("~62 tok/s", Tone::Normal, 4)],
            vec![StatusPart::with_tone("62 tok/s", Tone::Normal, 4)],
            vec![],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_speed_is_the_sum_and_average_of_the_generating_subagents() {
        let [first, second, third] = [(); 3].map(|_| ConversationId::generate());
        let live = |speed| Some(GenerationSpeed::Live(speed));
        let mut fixture = StatusLine::default().speed(GenerationSpeed::Exact(90.0));

        let actual = [
            (first, live(60.0)),
            (second, live(70.0)),
            (third, live(55.0)),
            // The end of an answer and a failed one
            (second, Some(GenerationSpeed::Exact(75.0))),
            (third, None),
            (first, Some(GenerationSpeed::Exact(64.0))),
        ]
        .map(|(id, speed)| {
            fixture.set_subagent_speed(id, speed);
            speed_text(&fixture).unwrap()
        });

        let expected = [
            "~60 tok/s",
            "~130 tok/s (~65 per agent)",
            "~185 tok/s (~62 per agent)",
            "~115 tok/s (~58 per agent)",
            "~60 tok/s",
            "64 tok/s",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_speed_without_subagents_that_have_ended() {
        let [first, second] = [(); 2].map(|_| ConversationId::generate());
        let mut fixture = StatusLine::default()
            .speed(GenerationSpeed::Exact(90.0))
            .generating(HashMap::from([(first, 60.0), (second, 70.0)]));

        fixture.remove_subagent(&first);
        let one_left = speed_text(&fixture);
        fixture.clear_subagents();
        let actual = [one_left, speed_text(&fixture)];

        let expected = ["~70 tok/s", "~70 tok/s"].map(|text| Some(text.to_string()));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_unknown_speed_of_the_main_agent_keeps_the_last_one() {
        let mut fixture = StatusLine::default();

        let actual = [
            None,
            Some(GenerationSpeed::Live(61.8)),
            // A stalled stream, first with a speed that rounds to 0
            Some(GenerationSpeed::Live(0.2)),
            None,
            Some(GenerationSpeed::Exact(64.0)),
            // A short answer
            None,
        ]
        .map(|speed| {
            fixture.set_speed(speed);
            speed_text(&fixture)
        });

        let expected = [
            None,
            Some("~62 tok/s".to_string()),
            Some("~62 tok/s".to_string()),
            Some("~62 tok/s".to_string()),
            Some("64 tok/s".to_string()),
            Some("64 tok/s".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_unknown_speed_of_a_subagent_keeps_the_last_one() {
        let [first, second] = [(); 2].map(|_| ConversationId::generate());
        let live = |speed| Some(GenerationSpeed::Live(speed));
        let mut fixture = StatusLine::default();

        let actual = [
            (first, None),
            (first, live(60.0)),
            (second, live(70.0)),
            (second, live(0.2)),
            (first, None),
            (second, None),
            (second, live(50.0)),
            (second, Some(GenerationSpeed::Exact(55.0))),
            (first, None),
        ]
        .map(|(id, speed)| {
            fixture.set_subagent_speed(id, speed);
            speed_text(&fixture)
        });

        let expected = [
            None,
            Some("~60 tok/s".to_string()),
            Some("~130 tok/s (~65 per agent)".to_string()),
            Some("~60 tok/s".to_string()),
            Some("~60 tok/s".to_string()),
            Some("~60 tok/s".to_string()),
            Some("~50 tok/s".to_string()),
            Some("55 tok/s".to_string()),
            Some("55 tok/s".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_speed_stays_when_all_generating_subagents_are_removed() {
        let live = Some(GenerationSpeed::Live(60.0));
        let id = ConversationId::generate();
        let mut removed = StatusLine::default().speed(GenerationSpeed::Exact(90.0));
        removed.set_subagent_speed(id, live);
        let mut cleared = removed.clone();
        cleared.set_subagent_speed(ConversationId::generate(), live);

        removed.remove_subagent(&id);
        cleared.clear_subagents();
        let actual = [removed, cleared].map(|status| speed_text(&status));

        let expected = ["~60 tok/s", "~120 tok/s"].map(|text| Some(text.to_string()));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parts_shorten_the_speed_of_several_subagents_to_the_sum() {
        let mut fixture = StatusLine::default();
        for speed in [60.0, 70.0] {
            let speed = Some(GenerationSpeed::Live(speed));
            fixture.set_subagent_speed(ConversationId::generate(), speed);
        }

        let actual = fixture.parts();

        let sum = StatusPart::with_tone("~130 tok/s", Tone::Normal, 4);
        let expected = vec![sum.clone().then(" (~65 per agent)", Tone::Muted).short(sum)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parts_escape_control_characters() {
        let fixture = StatusLine::default().directory("/tmp/a\x1b[2Jb");

        let actual = fixture.parts();

        let expected = vec![StatusPart::new("/tmp/a\\u{1b}[2Jb", 1)];
        assert_eq!(actual, expected);
    }
}
