use std::path::Path;

use anyhow::{Context, Result};
use bstr::ByteSlice;
use forge_domain::{LineText, ReadLinesOutput};
use sha2::{Digest, Sha256};
use tokio::fs::File;
use tokio::io::AsyncReadExt;

/// Size of one chunk read from the file at a time
const CHUNK_BYTES: usize = 64 * 1024;

/// Buffers the bytes of one line up to `cap` and counts the bytes discarded
/// past the cap
struct LineBuffer {
    cap: usize,
    bytes: Vec<u8>,
    discarded: u64,
    last_discarded: u8,
}

impl LineBuffer {
    fn new(cap: usize) -> Self {
        Self { cap, bytes: Vec::new(), discarded: 0, last_discarded: 0 }
    }

    fn reset(&mut self) {
        self.bytes.clear();
        self.discarded = 0;
    }

    /// Appends the bytes of one line segment, dropping anything past the cap
    fn extend(&mut self, segment: &[u8]) {
        let take = segment.len().min(self.cap.saturating_sub(self.bytes.len()));
        let (kept_bytes, dropped) = segment.split_at(take);
        self.bytes.extend_from_slice(kept_bytes);
        if let Some(&last) = dropped.last() {
            self.discarded += dropped.len() as u64;
            self.last_discarded = last;
        }
    }

    /// Whether content bytes were lost. The carriage return of a `\r\n`
    /// terminator is not content, so losing exactly that byte does not count.
    fn overflowed(&self, newline_terminated: bool) -> bool {
        if self.discarded == 0 {
            return false;
        }
        !(newline_terminated && self.discarded == 1 && self.last_discarded == b'\r')
    }

    /// Turns the buffered bytes into the finished line: strips the carriage
    /// return of a `\r\n` terminator, cuts at a character boundary and reports
    /// whether content bytes were lost
    fn finish(&self, newline_terminated: bool) -> (String, bool) {
        let truncated = self.overflowed(newline_terminated);
        let bytes = match self.bytes.split_last() {
            Some((&b'\r', rest)) if newline_terminated && self.discarded == 0 => rest,
            _ => self.bytes.as_slice(),
        };
        let text_end = cut_at_char_boundary(bytes, self.cap);
        let text = decode_validated(bytes.get(..text_end).expect("the cut stays in the buffer"));
        (text, truncated)
    }
}

/// Largest end position at or before `cap` that only holds complete
/// characters: walks from the front over characters that fit entirely
fn cut_at_char_boundary(bytes: &[u8], cap: usize) -> usize {
    let mut end = 0;
    while end < bytes.len().min(cap) {
        let Some(&byte) = bytes.get(end) else { break };
        let span = utf8_span(byte);
        if end + span > cap {
            break; // this character would cross the cap
        }
        end += span;
    }
    end
}

/// Number of bytes of the UTF-8 character starting with this byte
fn utf8_span(byte: u8) -> usize {
    match byte {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

impl crate::ForgeFS {
    /// Streams a UTF-8 file and returns only the lines in
    /// `[start_line, end_line]` (1-based, inclusive) with `str::lines`
    /// semantics: the file is split on `\n`, one `\r` before a `\n` is
    /// stripped, an unterminated final line counts, and a trailing newline
    /// adds no extra line. A start past the end of a non-empty file yields
    /// the last line, like the read tool does.
    ///
    /// The whole file is validated as UTF-8 and hashed, so any invalid byte,
    /// also outside the range, and an incomplete sequence at the end fail.
    /// Memory stays bounded by `max_line_bytes` per kept line, not by the
    /// file size; kept lines longer than the cap are cut at a character
    /// boundary and marked with `LineText::truncated`.
    ///
    /// # Arguments
    /// * `path` - Path to the file to read
    /// * `start_line` - First line to return (1-based, inclusive)
    /// * `end_line` - Last line to return (1-based, inclusive)
    /// * `max_line_bytes` - Cap on the bytes buffered per kept line
    ///
    /// # Errors
    /// Returns an error if the file cannot be read, is not valid UTF-8, or
    /// the range is empty or not 1-based.
    pub async fn read_lines_utf8<T: AsRef<Path>>(
        path: T,
        start_line: u64,
        end_line: u64,
        max_line_bytes: usize,
    ) -> Result<ReadLinesOutput> {
        let path = path.as_ref();

        if start_line > end_line {
            return Err(
                crate::Error::StartGreaterThanEnd { start: start_line, end: end_line }.into(),
            );
        }
        if start_line == 0 || end_line == 0 {
            return Err(
                crate::Error::IndexStartingWithZero { start: start_line, end: end_line }.into(),
            );
        }

        let file = File::open(path)
            .await
            .with_context(|| format!("Failed to read file content from {}", path.display()))?;
        let mut reader = tokio::io::BufReader::with_capacity(CHUNK_BYTES, file);

        let mut hasher = Sha256::new();
        let mut chunk = vec![0u8; CHUNK_BYTES];
        let mut utf8_tail: Vec<u8> = Vec::new();

        let start_pos = start_line - 1;
        let end_pos = end_line - 1;
        let mut line = LineBuffer::new(max_line_bytes);
        let mut sink = LineSink {
            start_pos,
            end_pos,
            cap: max_line_bytes,
            kept: Vec::new(),
            last_raw: Vec::new(),
            last_truncated: false,
        };
        let mut line_index: u64 = 0;
        let mut line_pending = false;
        let mut total_lines: u64 = 0;

        loop {
            let read = reader
                .read(&mut chunk)
                .await
                .with_context(|| format!("Failed to read file content from {}", path.display()))?;
            if read == 0 {
                break;
            }
            let (bytes, _) = chunk.split_at(read);
            hasher.update(bytes);

            // Strict validation: keep an incomplete sequence for the next
            // chunk, fail on anything invalid
            utf8_tail.extend_from_slice(bytes);
            match std::str::from_utf8(&utf8_tail) {
                Ok(_) => utf8_tail.clear(),
                Err(error) => {
                    if error.error_len().is_some() {
                        return Err(anyhow::anyhow!(
                            "Failed to read file as UTF-8 from {}",
                            path.display()
                        ));
                    }
                    utf8_tail.drain(..error.valid_up_to());
                }
            }

            let mut offset = 0;
            for newline in bytes.find_iter(b"\n") {
                if newline > offset {
                    let content = bytes
                        .get(offset..newline)
                        .expect("find_iter yields ascending positions in the chunk");
                    line.extend(content);
                }
                total_lines += 1;
                sink.remember(&mut line, line_index, true);
                line_pending = false;
                line_index += 1;
                line.reset();
                offset = newline + 1;
            }
            if offset < bytes.len() {
                let content = bytes
                    .get(offset..)
                    .expect("find_iter yields positions in the chunk");
                line.extend(content);
                line_pending = true;
            }
        }

        // An incomplete sequence at the end of the file is invalid UTF-8 too
        if !utf8_tail.is_empty() {
            std::str::from_utf8(&utf8_tail).map_err(|_| {
                anyhow::anyhow!("Failed to read file as UTF-8 from {}", path.display())
            })?;
        }

        // A final line without a newline still counts and is still returned
        if line_pending {
            total_lines += 1;
            sink.remember(&mut line, line_index, false);
        }

        // Start past the end of the file clamps to the last line
        Ok(ReadLinesOutput {
            lines: sink.clamp_candidate(total_lines),
            total_lines,
            content_hash: hex::encode(hasher.finalize()),
        })
    }
}

/// Collects the lines of the requested range and the bounded candidate for
/// the last line before the range
struct LineSink {
    start_pos: u64,
    end_pos: u64,
    cap: usize,
    kept: Vec<LineText>,
    last_raw: Vec<u8>,
    last_truncated: bool,
}

impl LineSink {
    /// Moves a finished line into the result, or into the candidate for the
    /// last line before the range
    fn remember(&mut self, line: &mut LineBuffer, index: u64, newline_terminated: bool) {
        let (text, truncated) = line.finish(newline_terminated);
        if index >= self.start_pos && index <= self.end_pos {
            self.kept.push(LineText { text, truncated });
        } else if index < self.start_pos {
            self.last_raw = std::mem::take(&mut line.bytes);
            self.last_truncated = truncated;
        }
    }

    /// A start past the end of a non-empty file clamps to the last line; an
    /// empty file has no line to clamp to
    fn clamp_candidate(mut self, total_lines: u64) -> Vec<LineText> {
        if self.kept.is_empty() && total_lines > 0 {
            let text_end = cut_at_char_boundary(&self.last_raw, self.cap);
            let text = decode_validated(
                self.last_raw
                    .get(..text_end)
                    .expect("the cut stays in the buffer"),
            );
            self.kept
                .push(LineText { text, truncated: self.last_truncated });
        }
        self.kept
    }
}

/// Decodes bytes that the whole-file validation already proved valid
fn decode_validated(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec())
        .expect("whole-file validation and the boundary cut guarantee valid UTF-8")
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use forge_domain::LineText;
    use pretty_assertions::assert_eq;
    use sha2::{Digest, Sha256};
    use tempfile::NamedTempFile;

    use super::*;
    use crate::ForgeFS;

    /// Writes the fixture to a real file so the streaming path runs against
    /// the actual filesystem
    fn write_fixture(content: &[u8]) -> NamedTempFile {
        let mut file = NamedTempFile::new().expect("temp file should be created");
        file.write_all(content)
            .expect("temp file should be written");
        file
    }

    fn text(line: &LineText) -> String {
        line.text.clone()
    }

    fn whole_file_hash(content: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(content);
        hex::encode(hasher.finalize())
    }

    #[tokio::test]
    async fn test_lines_range_middle() {
        let fixture = write_fixture(b"l1\nl2\nl3\nl4\nl5");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 2, 4, 1024)
            .await
            .expect("should read");
        let expected = ReadLinesOutput {
            lines: vec![
                LineText { text: "l2".into(), truncated: false },
                LineText { text: "l3".into(), truncated: false },
                LineText { text: "l4".into(), truncated: false },
            ],
            total_lines: 5,
            content_hash: whole_file_hash(b"l1\nl2\nl3\nl4\nl5"),
        };
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_lines_start_beyond_file_clamps_to_last_line() {
        let fixture = write_fixture(b"l1\nl2\nl3");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 10, 12, 1024)
            .await
            .expect("should read");
        let expected = ReadLinesOutput {
            lines: vec![LineText { text: "l3".into(), truncated: false }],
            total_lines: 3,
            content_hash: whole_file_hash(b"l1\nl2\nl3"),
        };
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_lines_empty_file() {
        let fixture = write_fixture(b"");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 10, 1024)
            .await
            .expect("should read");
        let expected = ReadLinesOutput {
            lines: vec![],
            total_lines: 0,
            content_hash: whole_file_hash(b""),
        };
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_lines_trailing_newline_adds_no_line() {
        let fixture = write_fixture(b"a\n\n");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 10, 1024)
            .await
            .expect("should read");
        let expected = ReadLinesOutput {
            lines: vec![
                LineText { text: "a".into(), truncated: false },
                LineText { text: "".into(), truncated: false },
            ],
            total_lines: 2,
            content_hash: whole_file_hash(b"a\n\n"),
        };
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_lines_unterminated_final_line() {
        let fixture = write_fixture(b"a\nlast");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 10, 1024)
            .await
            .expect("should read");
        let expected = ReadLinesOutput {
            lines: vec![
                LineText { text: "a".into(), truncated: false },
                LineText { text: "last".into(), truncated: false },
            ],
            total_lines: 2,
            content_hash: whole_file_hash(b"a\nlast"),
        };
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_lines_crlf_and_double_cr() {
        let fixture = write_fixture(b"a\r\nb\r\r\nlast\r");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 10, 1024)
            .await
            .expect("should read");
        let expected = ReadLinesOutput {
            lines: vec![
                LineText { text: "a".into(), truncated: false },
                LineText { text: "b\r".into(), truncated: false },
                LineText { text: "last\r".into(), truncated: false },
            ],
            total_lines: 3,
            content_hash: whole_file_hash(b"a\r\nb\r\r\nlast\r"),
        };
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_lines_nul_bytes_are_valid_text() {
        let fixture = write_fixture(b"\x00\x00hello\n");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 10, 1024)
            .await
            .expect("NULs are text");
        assert_eq!(actual.lines.len(), 1);
        assert_eq!(text(&actual.lines[0]), "\x00\x00hello");
    }

    #[tokio::test]
    async fn test_lines_invalid_utf8_inside_range_fails() {
        let fixture = write_fixture(b"a\nb\xFFc\nd");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 10, 1024).await;
        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_lines_invalid_utf8_outside_range_fails() {
        let fixture = write_fixture(b"\xFF\na\nb");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 2, 3, 1024).await;
        assert!(actual.is_err());

        let fixture = write_fixture(b"a\nb\n\xFF");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 2, 1024).await;
        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_lines_incomplete_utf8_at_eof_fails() {
        let fixture = write_fixture(b"a\nb\xCE");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 1, 1024).await;
        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_lines_multibyte_char_split_across_chunks() {
        // "a" repeated to just before the chunk end, then a three-byte char
        // that spans the 64 KiB boundary
        let mut content = "a".repeat(CHUNK_BYTES - 2);
        content.push('€'); // three bytes: last in chunk one, rest in chunk two
        content.push('\n');
        content.push_str("after");
        let fixture = write_fixture(content.as_bytes());

        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 2, 70_000)
            .await
            .expect("split char should validate");
        assert_eq!(actual.total_lines, 2);
        assert_eq!(text(&actual.lines[0]), content.lines().next().unwrap());
        assert_eq!(text(&actual.lines[1]), "after");
        assert_eq!(actual.content_hash, whole_file_hash(content.as_bytes()));
    }

    #[tokio::test]
    async fn test_lines_crlf_split_across_chunks() {
        // The carriage return is the last byte of chunk one, the newline the
        // first of chunk two; it must still be stripped as a terminator
        let mut content = "a".repeat(CHUNK_BYTES - 1);
        content.push_str("\r\nsecond");
        let fixture = write_fixture(content.as_bytes());

        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 2, 70_000)
            .await
            .expect("should read");
        let first_line_length = CHUNK_BYTES - 1;
        assert_eq!(text(&actual.lines[0]), "a".repeat(first_line_length));
        assert_eq!(text(&actual.lines[1]), "second");
        assert!(!actual.lines[0].truncated);
    }

    #[tokio::test]
    async fn test_lines_cap_cuts_at_char_boundary_and_marks_truncated() {
        let fixture = write_fixture(b"ab\xF0\x9F\x9A\x80c"); // "ab🚀c", seven bytes
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 1, 4)
            .await
            .expect("should read");
        let expected = LineText { text: "ab".into(), truncated: true };
        assert_eq!(actual.lines[0], expected);
    }

    #[tokio::test]
    async fn test_lines_cap_keeps_complete_multibyte_char_at_limit() {
        // "€€" is six bytes; a three-byte cap keeps the first euro whole and
        // must not shrink the text further
        let fixture = write_fixture("€€".as_bytes());
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 1, 3)
            .await
            .expect("should read");
        let expected = LineText { text: "€".into(), truncated: true };
        assert_eq!(actual.lines[0], expected);
    }

    #[tokio::test]
    async fn test_lines_cap_zero_marks_every_nonempty_line() {
        let fixture = write_fixture(b"x\n\ny");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 10, 0)
            .await
            .expect("should read");
        let expected = vec![
            LineText { text: "".into(), truncated: true },
            LineText { text: "".into(), truncated: false },
            LineText { text: "".into(), truncated: true },
        ];
        assert_eq!(actual.lines, expected);
    }

    #[tokio::test]
    async fn test_lines_crlf_carriage_return_beyond_cap_is_no_content_loss() {
        // Only the carriage return of the terminator was dropped, so the line
        // is complete and must not be marked truncated
        let fixture = write_fixture(b"abc\r\n");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 1, 3)
            .await
            .expect("should read");
        let expected = LineText { text: "abc".into(), truncated: false };
        assert_eq!(actual.lines[0], expected);
    }

    #[tokio::test]
    async fn test_lines_content_carriage_return_beyond_cap_is_truncated() {
        // "abc\r\r\n": one carriage return is content, the other the
        // terminator; losing the content one marks the line
        let fixture = write_fixture(b"abc\r\r\n");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 1, 3)
            .await
            .expect("should read");
        let expected = LineText { text: "abc".into(), truncated: true };
        assert_eq!(actual.lines[0], expected);
    }

    #[tokio::test]
    async fn test_lines_hash_matches_raw_bytes_for_crlf_file() {
        let fixture = write_fixture(b"a\r\nb\r\n");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 2, 1024)
            .await
            .expect("should read");
        assert_eq!(actual.content_hash, whole_file_hash(b"a\r\nb\r\n"));
    }

    #[tokio::test]
    async fn test_lines_range_after_window_is_not_buffered() {
        // A long file with the requested range at the top still streams the
        // rest for the count and the hash
        let content = "one\ntwo\n".to_string() + &"filler\n".repeat(50_000);
        let fixture = write_fixture(content.as_bytes());
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 1, 2, 1024)
            .await
            .expect("should read");
        assert_eq!(actual.total_lines, 50_002);
        assert_eq!(actual.lines.len(), 2);
        assert_eq!(actual.content_hash, whole_file_hash(content.as_bytes()));
    }

    #[tokio::test]
    async fn test_lines_invalid_range_errors() {
        let fixture = write_fixture(b"a\nb");
        let actual = ForgeFS::read_lines_utf8(fixture.path(), 5, 2, 1024).await;
        assert!(actual.is_err());

        let actual = ForgeFS::read_lines_utf8(fixture.path(), 0, 2, 1024).await;
        assert!(actual.is_err());
    }

    /// The regression from issue #361: a small range of a text file larger
    /// than the default 100 MiB file-size limit. Ignored because it writes
    /// and streams over 100 MiB; run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn test_lines_range_of_oversized_file() {
        let file = NamedTempFile::new().expect("temp file should be created");
        let line = "filler text\n";
        let mut buffer = std::io::BufWriter::new(std::fs::File::create(file.path()).unwrap());
        let mut expected_line_number = 0;
        let mut written = 0;
        while written < 100 * 1024 * 1024 {
            buffer.write_all(line.as_bytes()).unwrap();
            written += line.len() as u64;
            expected_line_number += 1;
        }
        buffer.flush().unwrap();
        drop(buffer);

        // Lines 4005..=4010 (1-based) sit right in the middle of the file
        let start = 4005;
        let end = 4010;
        let actual = ForgeFS::read_lines_utf8(file.path(), start, end, 8192)
            .await
            .expect("a range of an oversized file should stream");

        assert_eq!(actual.lines.len(), 6);
        for (offset, line_text) in actual.lines.iter().enumerate() {
            assert_eq!(line_text.text, line.trim_end());
            assert_eq!(line_text.truncated, false);
            let _ = offset;
        }
        assert_eq!(actual.total_lines, expected_line_number);
        assert_eq!(
            actual.content_hash,
            whole_file_hash(&std::fs::read(file.path()).unwrap())
        );
    }
}
