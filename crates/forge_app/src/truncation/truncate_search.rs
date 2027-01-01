use std::path::Path;

use crate::Match;
use crate::utils::format_match;

#[derive(PartialEq, Eq, Debug)]
pub enum TruncationMode {
    /// Truncation applied by number of lines
    Line,
    /// Truncation applied by number of bytes
    Byte,
    /// No truncation applied
    Full,
}

#[derive(PartialEq, Eq, Debug)]
pub struct TruncatedSearchOutput {
    pub data: Vec<String>,
    pub start: usize,
    pub total: usize,
    pub end: usize,
    pub strategy: TruncationMode,
}

impl From<Vec<String>> for TruncatedSearchOutput {
    fn from(value: Vec<String>) -> Self {
        TruncatedSearchOutput {
            start: 0,
            end: value.len(),
            total: value.len(),
            data: value,
            strategy: TruncationMode::Full,
        }
    }
}

impl TruncatedSearchOutput {
    /// Keeps the page of `max_lines` entries that begins after `start` entries
    fn truncate_by_lines(mut self, start: usize, max_lines: usize) -> Self {
        self.data = self.data.into_iter().skip(start).take(max_lines).collect();
        self.start = start;
        self.end = start.saturating_add(self.data.len());
        if self.end < self.total {
            self.strategy = TruncationMode::Line;
        }

        self
    }

    fn truncate_by_bytes(mut self, max_bytes: usize) -> Self {
        let mut total_bytes = 0;
        let fitting = self
            .data
            .iter()
            .take_while(|item| {
                total_bytes += item.len();
                total_bytes < max_bytes
            })
            .count();
        if fitting == self.data.len() {
            return self;
        }

        // Without an entry on the page, the next page would be the same
        if fitting == 0
            && let Some(entry) = self.data.first_mut()
        {
            entry.truncate(entry.floor_char_boundary(max_bytes));
            entry.push_str("...[truncated]");
        }
        self.data.truncate(fitting.max(1));
        self.end = self.start.saturating_add(self.data.len());
        self.strategy = TruncationMode::Byte;

        self
    }
}

/// Truncates search output based on line limit, using search directory for
/// relative paths
pub fn truncate_search_output(
    output: &[Match],
    start_line: usize,
    max_lines: usize,
    max_bytes: usize,
    search_dir: &Path,
) -> TruncatedSearchOutput {
    let output = output
        .iter()
        .map(|v| format_match(v, search_dir))
        .collect::<Vec<_>>();

    // Apply truncation strategies
    TruncatedSearchOutput::from(output)
        .truncate_by_lines(start_line, max_lines)
        .truncate_by_bytes(max_bytes)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    impl TruncatedSearchOutput {
        pub fn with_start(mut self, start: usize) -> Self {
            self.start = start;
            self
        }

        pub fn with_end(mut self, end: usize) -> Self {
            self.end = end;
            self
        }

        pub fn with_total(mut self, total: usize) -> Self {
            self.total = total;
            self
        }

        pub fn with_strategy(mut self, strategy: TruncationMode) -> Self {
            self.strategy = strategy;
            self
        }
    }

    #[test]
    fn test_line_based_truncation() {
        let data = vec![
            "line 1".to_string(),
            "line 2".to_string(),
            "line 3".to_string(),
            "line 4".to_string(),
            "line 5".to_string(),
        ];

        let actual = TruncatedSearchOutput::from(data.clone()).truncate_by_lines(1, 3);
        let expected =
            TruncatedSearchOutput::from(data.into_iter().skip(1).take(3).collect::<Vec<_>>())
                .with_start(1)
                .with_end(4)
                .with_total(5)
                .with_strategy(TruncationMode::Line);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_bytes_based_truncation() {
        // total entries = 5
        // each entry 5 bytes long
        // total size = 25 bytes
        let data = vec![
            "A".repeat(5),
            "B".repeat(5),
            "C".repeat(5),
            "D".repeat(5),
            "E".repeat(5),
        ];

        let actual = TruncatedSearchOutput::from(data.clone()).truncate_by_bytes(20);
        let expected = TruncatedSearchOutput::from(data.into_iter().take(3).collect::<Vec<_>>())
            .with_end(3)
            .with_total(5)
            .with_strategy(TruncationMode::Byte);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_both_truncation_strategies() {
        let data = vec![
            "A".repeat(900),
            "B".repeat(10),
            "C".repeat(25),
            "D".repeat(35),
            "E".repeat(45),
        ];
        let actual = TruncatedSearchOutput::from(data.clone())
            .truncate_by_lines(0, 10)
            .truncate_by_bytes(925);

        let expected = TruncatedSearchOutput::from(data.into_iter().take(2).collect::<Vec<_>>())
            .with_end(2)
            .with_total(5)
            .with_strategy(TruncationMode::Byte);

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_both_truncation_strategies_with_lower_byte_limit() {
        let data = vec![
            "A".repeat(900),
            "B".repeat(10),
            "C".repeat(25),
            "D".repeat(35),
            "E".repeat(45),
        ];
        let actual = TruncatedSearchOutput::from(data.clone())
            .truncate_by_lines(0, 10)
            .truncate_by_bytes(120);
        let expected =
            TruncatedSearchOutput::from(vec![format!("{}...[truncated]", "A".repeat(120))])
                .with_end(1)
                .with_total(5)
                .with_strategy(TruncationMode::Byte);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_pages_have_their_offset_and_range() {
        let fixture =
            || TruncatedSearchOutput::from((0..30).map(|n| n.to_string()).collect::<Vec<_>>());
        let cases = [
            // (offset, limit, returned range, is there more)
            (0, 100, 0..30, TruncationMode::Full),
            (20, 100, 20..30, TruncationMode::Full),
            (20, 20, 20..30, TruncationMode::Full),
            (10, 10, 10..20, TruncationMode::Line),
            (100, 10, 100..100, TruncationMode::Full),
        ];

        for (offset, limit, range, strategy) in cases {
            let actual = fixture().truncate_by_lines(offset, limit);

            let data = range.clone().map(|n| n.to_string()).collect::<Vec<_>>();
            let expected = TruncatedSearchOutput::from(data)
                .with_start(range.start)
                .with_end(range.end)
                .with_total(30)
                .with_strategy(strategy);
            assert_eq!(actual, expected, "offset {offset}, limit {limit}");
        }
    }

    #[test]
    fn test_single_entry_over_the_byte_limit_is_cut() {
        let fixture = vec!["ż".repeat(10)];

        let actual = TruncatedSearchOutput::from(fixture).truncate_by_bytes(5);

        let expected = TruncatedSearchOutput::from(vec!["żż...[truncated]".to_string()])
            .with_strategy(TruncationMode::Byte);
        assert_eq!(actual, expected);
    }
}
