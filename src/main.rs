// downpat: convert markdown to "Plain Text"
use anyhow::Result;
use argh::FromArgs;
use pulldown_cmark::{
    Event, HeadingLevel, Options, Parser, Tag, TagEnd, TextMergeStream,
    html::write_html_io,
};
use std::io::{IsTerminal, Read, stdin, stdout};
use std::path::PathBuf;

/// Line justification
#[derive(Clone, Copy, Debug)]
enum Justification {
    Left,
    Center,
    Right,
}

impl Justification {
    /// Get justification from a heading level
    fn from_heading(level: HeadingLevel) -> Self {
        match level {
            HeadingLevel::H6 => Justification::Right,
            _ => Justification::Center,
        }
    }

    /// Get indent (number of spaces)
    fn indent(self, width: usize, max_width: usize) -> usize {
        match self {
            Justification::Left => 0,
            Justification::Center => (max_width.saturating_sub(width)) / 2,
            Justification::Right => max_width.saturating_sub(width + 1),
        }
    }
}

/// Text style tags
#[derive(Clone, Copy, Debug)]
enum TextStyle {
    /// `<em>` tag; single `_` or `*`
    Emphasis,
    /// `<strong>` tag; double `__` or `**`
    Strong,
    /// `<del>` tag; single or double `~` (strikethrough)
    Strikethrough,
    /// Verse style; indented or fenced code block
    Verse,
}

impl TextStyle {
    /// Get canonical string slice
    fn as_str(self) -> &'static str {
        match self {
            TextStyle::Emphasis => "_",
            TextStyle::Strong => "**",
            TextStyle::Strikethrough => "~",
            TextStyle::Verse => "",
        }
    }
}

/// Text Delimiter
#[derive(Clone, Copy, Debug)]
enum Delimiter {
    /// Start delimiter (left-flanking)
    Start(TextStyle),
    /// End delimiter (right-flanking)
    End(TextStyle),
}

impl Delimiter {
    /// Check if delimiter is adjacent to previous text
    fn is_adjacent_prev(self, prev: &str) -> bool {
        match self {
            Delimiter::Start(_) => prev.ends_with(['“', '‘', '—']),
            Delimiter::End(_) => {
                !prev.ends_with([',', '”', '’', ')', '"', '\''])
            }
        }
    }

    /// Check if delimiter is adjacent to next text
    fn is_adjacent_next(self, text: &str) -> bool {
        match self {
            Delimiter::Start(_) => !text.starts_with(['”', '’', ')']),
            Delimiter::End(_) => {
                text.starts_with([',', '.', '?', '!', '”', '’', '—'])
            }
        }
    }
}

/// Does a word end with terminal punctuation?
fn is_terminal_punctuation(word: &str) -> bool {
    let word = word.trim_end_matches(['”', '’', ')', '"', '\'', '_']);
    word.ends_with('.') && !is_abbrev(word)
        || word.ends_with('?')
        || word.ends_with('!')
}

/// Check if a word is an abbreviation ending in '.'
fn is_abbrev(word: &str) -> bool {
    word.ends_with('.') && word.chars().count() == 2 && word != "I."
        || word.ends_with("Mr.")
        || word.ends_with("MR.")
        || word.ends_with("Mrs.")
        || word.ends_with("MRS.")
        || word.ends_with("Dr.")
        || word.ends_with("DR.")
        || word.ends_with("St.")
        || word.ends_with("ST.")
}

// Is a word capitalized? (first alphabetic character)
fn is_capitalized(word: &str) -> bool {
    word.chars()
        .find_map(|ch| ch.is_alphabetic().then_some(ch.is_uppercase()))
        .unwrap_or(false)
}

/// Text chunk handler
#[derive(Clone, Debug)]
struct Chunk {
    /// Maximum width to flow text (characters)
    width: usize,
    /// Double-space between sentences
    double: bool,
    /// String value
    val: String,
    /// Delimiter tag
    delimiter: Option<Delimiter>,
}

impl Chunk {
    /// Create a new chunk
    fn new(double: bool, width: usize) -> Self {
        Chunk {
            double,
            width,
            val: String::with_capacity(80),
            delimiter: None,
        }
    }

    /// Handle a markdown event
    fn event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Start(Tag::Heading { level, .. }) => {
                self.heading_start(level);
                true
            }
            Event::End(TagEnd::Heading(level)) => {
                self.heading_end(level);
                true
            }
            Event::HardBreak => {
                self.append_delimiter(None);
                true
            }
            Event::Text(text) => {
                self.append_text(&text);
                false
            }
            Event::Start(Tag::CodeBlock(_)) => {
                self.append_delimiter(Some(Delimiter::Start(TextStyle::Verse)));
                false
            }
            Event::End(TagEnd::CodeBlock) => {
                self.append_delimiter(Some(Delimiter::End(TextStyle::Verse)));
                true
            }
            Event::Start(Tag::Emphasis) => {
                self.append_delimiter(Some(Delimiter::Start(
                    TextStyle::Emphasis,
                )));
                false
            }
            Event::End(TagEnd::Emphasis) => {
                self.append_delimiter(Some(Delimiter::End(
                    TextStyle::Emphasis,
                )));
                false
            }
            Event::Start(Tag::Strong) => {
                self.append_delimiter(Some(Delimiter::Start(
                    TextStyle::Strong,
                )));
                false
            }
            Event::End(TagEnd::Strong) => {
                self.append_delimiter(Some(Delimiter::End(TextStyle::Strong)));
                false
            }
            Event::Start(Tag::Strikethrough) => {
                self.append_delimiter(Some(Delimiter::Start(
                    TextStyle::Strikethrough,
                )));
                false
            }
            Event::End(TagEnd::Strikethrough) => {
                self.append_delimiter(Some(Delimiter::End(
                    TextStyle::Strikethrough,
                )));
                false
            }
            Event::Start(Tag::Paragraph) => {
                self.append_delimiter(None);
                true
            }
            Event::End(TagEnd::Paragraph) => {
                self.append_delimiter(None);
                true
            }
            _ => false,
        }
    }

    /// Start a heading
    fn heading_start(&mut self, level: HeadingLevel) {
        let lines = match level {
            HeadingLevel::H1 => 3,
            HeadingLevel::H2 => 4,
            HeadingLevel::H3 => 1,
            _ => 0,
        };
        for _ in 0..lines {
            println!();
        }
    }

    /// End a heading
    fn heading_end(&mut self, level: HeadingLevel) {
        self.append_delimiter(None);
        while self.is_line_complete() {
            let line = self.build_line();
            let just = Justification::from_heading(level);
            self.finish_line(&line, just);
        }
    }

    /// Finish a line
    fn finish_line(&self, line: &str, just: Justification) {
        if !line.is_empty() {
            let width = line.chars().count();
            let indent = just.indent(width, self.width);
            for _ in 0..indent {
                print!(" ");
            }
            println!("{line}");
        }
    }

    /// Append a delimiter
    fn append_delimiter(&mut self, delim: Option<Delimiter>) {
        match delim {
            Some(delim) => {
                if !delim.is_adjacent_prev(&self.val) {
                    self.val.push(' ');
                }
            }
            None => self.val.push('\n'),
        }
        self.delimiter = delim;
    }

    /// Append text to the chunk
    fn append_text(&mut self, text: &str) {
        if let Some(Delimiter::Start(TextStyle::Verse)) = self.delimiter {
            if !self.val.is_empty() {
                self.val.push('\n');
            }
            self.val.push_str(text);
            return;
        }
        for word in text.split_whitespace() {
            match self.delimiter {
                Some(Delimiter::Start(sty)) | Some(Delimiter::End(sty)) => {
                    self.val.push_str(sty.as_str());
                }
                None => (),
            }
            let spaces = match self.delimiter {
                Some(delim) if delim.is_adjacent_next(word) => 0,
                _ => 1,
            };
            for _ in 0..spaces {
                self.val.push(' ');
            }
            self.delimiter = None;
            self.val.push_str(word);
        }
    }

    /// Finish current chunk
    fn finish(&mut self) {
        if let Some(Delimiter::End(TextStyle::Verse)) = self.delimiter {
            self.finish_verse();
            return;
        }
        while self.is_line_complete() {
            let line = self.build_line();
            println!("{line}");
        }
    }

    /// Finish a verse (code block)
    fn finish_verse(&mut self) {
        let width = self
            .val
            .split('\n')
            .map(|ln| ln.chars().count())
            .max()
            .unwrap_or(0);
        for line in self.val.split('\n') {
            if !line.trim().is_empty() {
                let indent = Justification::Center.indent(width, self.width);
                for _ in 0..indent {
                    print!(" ");
                }
                self.finish_line(line, Justification::Left);
            }
        }
        self.val.clear();
        self.delimiter = None;
    }

    /// Build current line
    fn build_line(&mut self) -> String {
        let mut line = String::new();
        let mut last_word = "";
        let mut idx = 0;
        let mut width = 0;
        for (i, ch) in self.val.char_indices() {
            if ch.is_whitespace() {
                let word = self.val[idx..i].trim();
                if !word.is_empty() {
                    width += word.chars().count();
                    let mut spacing = 0;
                    if !last_word.is_empty() {
                        if self.is_double_space(last_word, word) {
                            spacing = 2;
                        } else {
                            spacing = 1;
                        }
                    }
                    width += spacing;
                    if width >= self.width {
                        break;
                    }
                    for _ in 0..spacing {
                        line.push(' ');
                    }
                    line.push_str(word);
                    last_word = word;
                }
                idx = i + 1;
                if ch == '\n' {
                    break;
                }
            }
        }
        self.val.replace_range(..idx, "");
        while self.val.starts_with(' ') {
            self.val.remove(0);
        }
        line
    }

    /// Is the line complete?
    fn is_line_complete(&self) -> bool {
        let mut chars = 0;
        for ch in self.val.chars() {
            chars += 1;
            if chars > self.width || ch == '\n' {
                return true;
            }
        }
        false
    }

    /// Check if spacing between two words should be double
    ///
    /// If the second word is not capitalized, assume that the punctuation is for
    /// an interjection in the middle of a sentence.
    fn is_double_space(&self, word1: &str, word2: &str) -> bool {
        self.double && is_terminal_punctuation(word1) && is_capitalized(word2)
    }
}

/// Command-line arguments
#[derive(FromArgs, Debug, PartialEq)]
struct Args {
    /// output to HTML
    #[argh(switch, short = 'h')]
    html: bool,
    /// maximum width to flow text (characters)
    #[argh(option, short = 'w', default = "72")]
    width: usize,
    /// double-space between sentences
    #[argh(switch, short = 'd')]
    double: bool,
    /// markdown file path (stdin if not specified)
    #[argh(positional)]
    path: Option<PathBuf>,
}

impl Args {
    /// Get markdown as a string
    fn markdown(&self) -> Result<String> {
        match &self.path {
            Some(path) => Ok(std::fs::read_to_string(path)?),
            None => {
                let mut stdin = stdin();
                if stdin.is_terminal() {
                    let early_exit =
                        Args::from_args(&["downpat"], &["--help"]).unwrap_err();
                    eprintln!("{}", early_exit.output);
                    anyhow::bail!("Specify path or redirect stdin");
                }
                let mut md = String::new();
                stdin.read_to_string(&mut md)?;
                Ok(md)
            }
        }
    }
}

/// Main entry point
fn main() -> Result<()> {
    let args: Args = argh::from_env();
    let md = args.markdown()?;
    let mut opt = Options::empty();
    opt.insert(Options::ENABLE_SMART_PUNCTUATION);
    opt.insert(Options::ENABLE_STRIKETHROUGH);
    let stream = TextMergeStream::new(Parser::new_ext(&md, opt));
    if args.html {
        write_html_io(stdout(), stream)?;
    } else {
        let mut chunk = Chunk::new(args.double, args.width);
        for ev in stream {
            if chunk.event(ev) {
                chunk.finish();
            }
        }
    }
    Ok(())
}
