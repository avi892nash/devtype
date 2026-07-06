//! The [`SourceMap`]: a registry of source files with byte-offset → line/column
//! lookup and snippet extraction.

use crate::span::{FileId, Span};

/// A 1-based line and column position within a file.
///
/// `column` counts Unicode scalar values (`char`s) from the start of the line,
/// not bytes and not grapheme clusters — matching the rustc-style renderer's
/// caret placement well enough for ASCII-heavy source while staying simple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: u32,
    pub column: u32,
}

/// A single registered source file: its display path, full text, and a
/// precomputed table of line-start byte offsets.
struct SourceFile {
    path: String,
    text: String,
    /// Byte offset of the first character of each line. `line_starts[0] == 0`;
    /// there is one entry per line, so `line_starts.len()` is the line count.
    line_starts: Vec<u32>,
}

impl SourceFile {
    /// Floor a byte offset to the nearest char boundary at or before it, then
    /// clamp to the file length. Slicing at the result is always UTF-8 safe.
    /// Spans whose endpoints land mid-`char` (malformed input) thus render at
    /// the enclosing char boundary rather than panicking.
    fn floor_boundary(&self, offset: u32) -> u32 {
        let mut o = (offset as usize).min(self.text.len());
        while o > 0 && !self.text.is_char_boundary(o) {
            o -= 1;
        }
        o as u32
    }

    fn new(path: String, text: String) -> Self {
        let mut line_starts = vec![0u32];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                // The next line starts just after this newline.
                line_starts.push((i + 1) as u32);
            }
        }
        SourceFile {
            path,
            text,
            line_starts,
        }
    }

    /// The 0-based line index containing `offset` (clamped to the file length).
    fn line_index(&self, offset: u32) -> usize {
        // `partition_point` finds the first line-start strictly greater than
        // `offset`; the line we want is the one before it.
        match self.line_starts.partition_point(|&s| s <= offset) {
            0 => 0,
            n => n - 1,
        }
    }

    /// Byte range `[start, end)` of the given 0-based line, excluding its
    /// trailing `\n` (but including a trailing `\r` if present — callers that
    /// care can trim it).
    fn line_byte_range(&self, line_index: usize) -> (u32, u32) {
        let start = self.line_starts[line_index];
        let end = self
            .line_starts
            .get(line_index + 1)
            .map(|&next| next - 1) // drop the '\n' that begins the next line
            .unwrap_or(self.text.len() as u32);
        (start, end)
    }
}

/// A collection of registered source files, addressed by [`FileId`].
#[derive(Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    /// Create an empty source map.
    pub fn new() -> Self {
        SourceMap { files: Vec::new() }
    }

    /// Register a file and return its identifier. The path is a display label
    /// (typically a relative path) and need not be unique.
    pub fn add_file(&mut self, path: impl Into<String>, text: impl Into<String>) -> FileId {
        let text = text.into();
        // Byte offsets (and thus every `Span`) are `u32`, so a file must fit in
        // 4 GiB. Reject anything larger up front rather than silently truncating
        // offsets on the `as u32` casts below.
        assert!(
            text.len() as u64 <= u32::MAX as u64,
            "source file exceeds u32::MAX bytes"
        );
        let id = FileId(self.files.len() as u32);
        self.files.push(SourceFile::new(path.into(), text));
        id
    }

    /// Number of registered files.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether no files are registered.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    /// The display path of a file.
    pub fn path(&self, id: FileId) -> &str {
        &self.file(id).path
    }

    /// The full text of a file.
    pub fn text(&self, id: FileId) -> &str {
        &self.file(id).text
    }

    /// The number of lines in a file (always at least 1).
    pub fn line_count(&self, id: FileId) -> u32 {
        self.file(id).line_starts.len() as u32
    }

    /// Convert a byte offset into a 1-based line/column position.
    ///
    /// Offsets past the end of the file clamp to the final position. An offset
    /// that lands mid-`char` (e.g. inside a multibyte sequence) is floored to
    /// the previous char boundary so slicing stays UTF-8 safe rather than
    /// panicking. The column counts `char`s from the line start.
    pub fn line_col(&self, file: FileId, offset: u32) -> LineCol {
        let f = self.file(file);
        let clamped = f.floor_boundary(offset);
        let line_index = f.line_index(clamped);
        let line_start = f.line_starts[line_index];
        // Column = number of chars between the line start and the offset, +1.
        let column = f.text[line_start as usize..clamped as usize]
            .chars()
            .count() as u32
            + 1;
        LineCol {
            line: line_index as u32 + 1,
            column,
        }
    }

    /// The 1-based line/column of a span's start.
    pub fn start_of(&self, span: Span) -> LineCol {
        self.line_col(span.file, span.start)
    }

    /// The text of the (0-based) `line_index`-th line, with any trailing
    /// `\r`/`\n` trimmed.
    pub fn line_text(&self, file: FileId, line_index: u32) -> &str {
        let f = self.file(file);
        let (start, end) = f.line_byte_range(line_index as usize);
        f.text[start as usize..end as usize].trim_end_matches('\r')
    }

    /// Byte offset of the start of the (0-based) `line_index`-th line.
    pub fn line_start_offset(&self, file: FileId, line_index: u32) -> u32 {
        self.file(file).line_starts[line_index as usize]
    }

    /// Byte offset just past the end of the (0-based) `line_index`-th line,
    /// excluding the trailing `\n` but *including* any trailing `\r`. This is
    /// the untrimmed line end — use it (not `line_text().len()`) when comparing
    /// a raw span end against the end of a line, so a CRLF `\r` is not miscounted
    /// as being off the line.
    pub fn line_end_offset(&self, file: FileId, line_index: u32) -> u32 {
        self.file(file).line_byte_range(line_index as usize).1
    }

    /// Extract the raw text covered by a span.
    ///
    /// Endpoints that land mid-`char` (malformed spans) are floored to the
    /// previous char boundary so slicing stays UTF-8 safe rather than panicking.
    pub fn snippet(&self, span: Span) -> &str {
        let f = self.file(span.file);
        let end = f.floor_boundary(span.end);
        let start = f.floor_boundary(span.start.min(end));
        &f.text[start as usize..end as usize]
    }
}
