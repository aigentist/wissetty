use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub path: String,
    pub is_dir: bool,
}

/// Information about a file or file range read operation
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    /// Starting line position of the read operation
    pub start_line: u64,

    /// Ending line position of the read operation
    pub end_line: u64,

    /// Total number of lines in the file
    pub total_lines: u64,

    /// SHA-256 hash of the **full** file content.
    /// Stored so callers have a stable hash that matches what a subsequent
    /// whole-file read produces (used by the external-change detector).
    pub content_hash: String,
}

impl FileInfo {
    /// Creates a new FileInfo with the specified parameters.
    pub fn new(start_line: u64, end_line: u64, total_lines: u64, content_hash: String) -> Self {
        Self { start_line, end_line, total_lines, content_hash }
    }

    /// Returns true if this represents a partial file read
    pub fn is_partial(&self) -> bool {
        self.start_line > 0 || self.end_line < self.total_lines
    }
}

/// One line of a streamed file read. The text is cut at a character boundary
/// when the line was longer than the cap the reader was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineText {
    /// The text of the line, without its line terminator
    pub text: String,

    /// Whether bytes of the line content were discarded past the cap. The
    /// carriage return of a `\r\n` terminator never counts, so a line that
    /// fits completely is never marked.
    pub truncated: bool,
}

/// Result of streaming only the requested lines of a file. Reading the file
/// to the end still yields the hash of the whole content and the total number
/// of lines, while only the requested lines are kept in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadLinesOutput {
    /// The requested lines, in file order
    pub lines: Vec<LineText>,

    /// Total number of lines in the file
    pub total_lines: u64,

    /// SHA-256 hash of the full raw file content, matching what a whole-file
    /// read produces (used by the external-change detector)
    pub content_hash: String,
}
