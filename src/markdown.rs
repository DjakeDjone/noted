//! Turns markdown source into lines that know how to display themselves.
//!
//! The source text is never transformed. Each line lists the byte ranges that are syntax
//! (`**`, `# `, `](url)`) and can be hidden while the selection is elsewhere. `Display` is
//! what ends up on screen, plus the mapping between screen and source offsets.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use crate::{
    script::{Language, Script},
    syntax::{self, Token},
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
    pub muted: bool,
    pub syntax: Option<Token>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Block {
    Text,
    Heading(u8),
    Code { first: bool, last: bool },
    Rule,
    Table { header: bool, divider: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Marker {
    Bullet,
    Number(u64),
    Task(bool),
}

/// Syntax that is replaced on screen unless the selection touches `reveal`.
#[derive(Clone, Debug)]
pub struct Hide {
    pub range: Range<usize>,
    pub reveal: Range<usize>,
    pub replace: String,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub start: usize,
    /// `start` in UTF-16 code units, as input methods count.
    pub utf16: usize,
    /// Where editable text begins. `start..content` is list/quote syntax, drawn as decoration
    /// and never entered by the caret.
    pub content: usize,
    /// End of the line, excluding the newline.
    pub end: usize,
    pub block: Block,
    pub quotes: usize,
    pub indent: usize,
    /// The list marker on this line and its source offset.
    pub marker: Option<(Marker, usize)>,
    pub images: Vec<Image>,
    /// Source of the closed ```` ```mermaid ```` block this line closes, drawn beneath it.
    pub diagram: Option<std::sync::Arc<str>>,
    /// Distances to the opening and closing fence, unchanged by edits above the block.
    pub diagram_rows: Option<(usize, usize)>,
    /// Runnable code from the fenced block this line opens.
    pub script: Option<Script>,
    spans: Vec<(Range<usize>, Style)>,
    hides: Vec<Hide>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    /// All of `![alt](target)`.
    pub range: Range<usize>,
    pub target: String,
    /// Width from `![alt|300](target)`, the syntax Obsidian uses.
    pub width: Option<f32>,
    /// Where the width is written: `|300`, or an empty range after the alt text.
    pub width_range: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct Link {
    pub range: Range<usize>,
    pub target: String,
    pub wiki: bool,
}

pub struct Doc {
    pub lines: Vec<Line>,
    pub links: Vec<Link>,
    pub words: usize,
}

/// A run of source text that appears verbatim on screen (tabs are widened, so lengths can differ).
#[derive(Debug)]
struct Segment {
    source: Range<usize>,
    display: Range<usize>,
}

#[derive(Debug, Default)]
pub struct Display {
    pub text: String,
    segments: Vec<Segment>,
}

struct OpenLink {
    range: Range<usize>,
    child: Option<Range<usize>>,
    target: String,
    wiki: bool,
    image: bool,
}

struct TableRow {
    line: usize,
    cells: Vec<Range<usize>>,
}

struct Builder<'a> {
    src: &'a str,
    doc: Doc,
    /// List markers by line, needed to find where a line's content begins.
    markers: Vec<(usize, Range<usize>)>,
    /// Column at which each code block starts, so nested blocks aren't indented twice.
    code_columns: Vec<(Range<usize>, usize)>,
}

pub fn parse(src: &str) -> Doc {
    let mut builder = Builder {
        src,
        doc: plain(src),
        markers: Vec::new(),
        code_columns: Vec::new(),
    };
    builder.doc.words = words(src);
    builder.run();
    builder.doc
}

fn words(src: &str) -> usize {
    src.split_whitespace().filter(|word| word.contains(char::is_alphanumeric)).count()
}

/// Brings `doc`, parsed from the text before an edit, up to date with `src`, in which `edit` now
/// holds what replaced `removed`. Only the blocks around the edit are parsed again: a line that
/// follows a blank line and starts with a letter or `#` starts afresh, unless a code block is open.
pub fn update(doc: &mut Doc, src: &str, edit: Range<usize>, removed: &str) {
    // Reference definitions and some HTML blocks reach across blank lines.
    let global = |text: &str| text.contains("]:") || raw_html(text);
    if global(src) || global(removed) {
        *doc = parse(src);
        return;
    }
    let delta = edit.len() as isize - removed.len() as isize;
    let (first, last) = (doc.line_at(edit.start), doc.line_at(edit.start + removed.len()));
    let code = |line: &Line| matches!(line.block, Block::Code { .. });
    // By the parse before the edit, with the line's text now `by` bytes further on.
    let fresh = |ix: usize, by: isize| {
        let (line, before) = (&doc.lines[ix], &doc.lines[ix - 1]);
        src[before.start.wrapping_add_signed(by)..before.end.wrapping_add_signed(by)].trim().is_empty()
            && !code(before)
            && !code(line)
            && line.quotes == 0
            && line.indent == 0
            && src[line.start.wrapping_add_signed(by)..].starts_with(|c: char| c.is_alphabetic() || c == '#')
    };
    // The first line of the region must keep its first character.
    let mut a = if edit.start == doc.lines[first].start { first.saturating_sub(1) } else { first };
    while a > 0 && !fresh(a, 0) {
        a -= 1;
    }
    let mut b = last + 2;
    while b < doc.lines.len() && !fresh(b, delta) {
        b += 1;
    }
    let start = doc.lines[a].start;
    // Where the region ends before and after the edit. Line `b` is parsed too, to see that nothing
    // above carries on into it, and then dropped.
    let (old_end, end, parsed_end) = match doc.lines.get(b) {
        Some(line) => (line.start, line.start.wrapping_add_signed(delta), line.end.wrapping_add_signed(delta)),
        None => (usize::MAX, src.len(), src.len()),
    };
    let mut region = parse(&src[start..parsed_end]);
    if b < doc.lines.len() {
        let Some(next) = region.lines.pop() else { unreachable!("a parse has at least one line") };
        if code(&next) || next.quotes > 0 || next.indent > 0 {
            *doc = parse(src);
            return;
        }
        region.links.retain(|link| link.range.start < next.start);
    }
    let new = &src[start..end];
    let old = [&src[start..edit.start], removed, &src[edit.end..end]].concat();
    doc.words = doc.words - words(&old) + words(new);
    let delta16 = new.encode_utf16().count() as isize - old.encode_utf16().count() as isize;
    let start16 = doc.lines[a].utf16 as isize;
    for line in &mut region.lines {
        line.shift(start as isize, start16);
    }
    let mut tail = doc.lines.split_off(b.min(doc.lines.len()));
    for line in &mut tail {
        line.shift(delta, delta16);
    }
    doc.lines.truncate(a);
    doc.lines.extend(region.lines.into_iter().chain(tail));
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for mut link in std::mem::take(&mut doc.links) {
        if link.range.start < start {
            before.push(link);
        } else if link.range.start >= old_end {
            link.range = shift(&link.range, delta);
            after.push(link);
        }
    }
    for link in &mut region.links {
        link.range = shift(&link.range, start as isize);
    }
    doc.links = before.into_iter().chain(region.links).chain(after).collect();
}

/// Whether the text has HTML blocks that blank lines don't end: `<!…`, `<?…`, `<script`, `<pre`, `<style`, `<textarea`.
fn raw_html(text: &str) -> bool {
    text.match_indices('<').any(|(ix, _)| {
        let rest = &text.as_bytes()[ix + 1..];
        matches!(rest.first(), Some(b'!' | b'?'))
            || ["script", "pre", "style", "textarea"]
                .iter()
                .any(|tag| rest.get(..tag.len()).is_some_and(|name| name.eq_ignore_ascii_case(tag.as_bytes())))
    })
}

fn shift(range: &Range<usize>, by: isize) -> Range<usize> {
    range.start.wrapping_add_signed(by)..range.end.wrapping_add_signed(by)
}

/// Lines without any markdown.
pub fn plain(src: &str) -> Doc {
    let (mut start, mut utf16) = (0, 0);
    let lines = src.split('\n').map(|text| {
        let line = Line {
            start,
            utf16,
            content: start,
            end: start + text.len(),
            block: Block::Text,
            quotes: 0,
            indent: 0,
            marker: None,
            images: Vec::new(),
            diagram: None,
            diagram_rows: None,
            script: None,
            spans: Vec::new(),
            hides: Vec::new(),
        };
        start = line.end + 1;
        utf16 += text.encode_utf16().count() + 1;
        line
    });
    Doc { lines: lines.collect(), links: Vec::new(), words: 0 }
}

impl Builder<'_> {
    fn run(&mut self) {
        let src = self.src;
        let options = Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TABLES
            | Options::ENABLE_WIKILINKS
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
        let mut lists: Vec<Option<u64>> = Vec::new();
        let mut open: Vec<OpenLink> = Vec::new();
        let mut table: Option<(Range<usize>, Vec<Alignment>, Vec<TableRow>)> = None;
        let mut in_code = false;
        let mut script = None;
        let mut text_end = usize::MAX;

        for (event, range) in Parser::new_ext(src, options).into_offset_iter() {
            if !matches!(event, Event::End(_)) {
                for link in &mut open {
                    let child = link.child.get_or_insert(range.clone());
                    *child = child.start.min(range.start)..child.end.max(range.end);
                }
            }
            match event {
                Event::Start(Tag::BlockQuote(_)) => {
                    for ix in self.covered(&range) {
                        self.doc.lines[ix].quotes += 1;
                    }
                }
                Event::Start(Tag::List(first)) => lists.push(first),
                Event::End(TagEnd::List(_)) => {
                    lists.pop();
                }
                Event::Start(Tag::Item) => self.item(&range, lists.last_mut()),
                Event::Start(Tag::Heading { level, .. }) => self.heading(&range, level as u8),
                Event::Start(Tag::CodeBlock(kind)) => {
                    in_code = true;
                    let lang = match &kind {
                        CodeBlockKind::Fenced(info) => Some(info.split(|c: char| c.is_whitespace() || c == ',').next().unwrap_or("")),
                        CodeBlockKind::Indented => None,
                    };
                    if let Some((first, last)) = self.code_block(&range, lang)
                        && let Some(language) = lang.and_then(Language::from_fence)
                    {
                        script = Some((first, self.doc.lines[last].start, Script { language, source: String::new() }));
                    }
                }
                Event::Start(Tag::MetadataBlock(_)) => {
                    in_code = true;
                    self.code_block(&range, Some("yaml"));
                }
                Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => {
                    in_code = false;
                    if let Some((first, _, script)) = script.take() {
                        self.doc.lines[first].script = Some(script);
                    }
                }
                Event::Start(Tag::HtmlBlock) => self.style(&range, |style| style.muted = true),
                Event::InlineHtml(_) => self.style(&range, |style| style.muted = true),
                Event::Rule => {
                    let ix = self.line_at(range.start);
                    self.doc.lines[ix].block = Block::Rule;
                    let line = range.start..self.doc.lines[ix].end;
                    self.hide(line.clone(), line, "");
                }
                Event::Start(Tag::Table(alignments)) => table = Some((range, alignments, Vec::new())),
                Event::Start(Tag::TableHead | Tag::TableRow) => {
                    let line = self.line_at(range.start);
                    if let Some((_, _, rows)) = &mut table {
                        rows.push(TableRow { line, cells: Vec::new() });
                    }
                }
                Event::Start(Tag::TableCell) => {
                    if let Some(row) = table.as_mut().and_then(|(_, _, rows)| rows.last_mut()) {
                        let text = &src[range.clone()];
                        let start = range.start + text.len() - text.trim_start().len();
                        let end = range.start + text.trim_end().len();
                        row.cells.push(if text.trim().is_empty() {
                            range.start..range.start
                        } else {
                            start..end
                        });
                    }
                }
                Event::End(TagEnd::Table) => {
                    if let Some((range, alignments, rows)) = table.take() {
                        self.table(range, &alignments, &rows);
                    }
                }
                Event::Start(Tag::Strong) => self.delimited(&range, 2, |style| style.bold = true),
                Event::Start(Tag::Emphasis) => self.delimited(&range, 1, |style| style.italic = true),
                Event::Start(Tag::Strikethrough) => {
                    let width = leading(&src[range.clone()], '~');
                    self.delimited(&range, width, |style| style.strike = true);
                }
                Event::Code(_) => {
                    let width = leading(&src[range.clone()], '`');
                    self.delimited(&range, width, |style| style.code = true);
                }
                Event::Start(
                    Tag::Link { link_type, dest_url, .. } | Tag::Image { link_type, dest_url, .. },
                ) => open.push(OpenLink {
                    // Only an image starts with `!`.
                    image: src.as_bytes()[range.start] == b'!',
                    range,
                    child: None,
                    target: dest_url.into_string(),
                    wiki: matches!(link_type, LinkType::WikiLink { .. }),
                }),
                Event::End(TagEnd::Link | TagEnd::Image) => {
                    if let Some(link) = open.pop() {
                        self.link(link);
                    }
                }
                Event::Text(text) if in_code => {
                    if let Some((_, closing, body)) = &mut script {
                        // The parser removes quote and list prefixes and the fence's indentation.
                        // A fence-like suffix on a code line is still part of the body.
                        if range.end <= *closing {
                            body.source.push_str(&text);
                        } else {
                            script = None;
                        }
                    }
                }
                Event::Text(_) => {
                    // A gap before a text event that ends in a backslash is an escape.
                    if range.start > 0
                        && src.as_bytes()[range.start - 1] == b'\\'
                        && text_end != range.start
                    {
                        self.hide(range.start - 1..range.start, range.start - 1..range.start + 1, "");
                    }
                    text_end = range.end;
                    if open.is_empty() {
                        self.bare_urls(&range);
                    }
                }
                _ => {}
            }
        }
        for ix in 0..self.doc.lines.len() {
            self.find_content(ix);
            self.doc.lines[ix].hides.sort_by_key(|hide| hide.range.start);
        }
    }

    fn line_at(&self, offset: usize) -> usize {
        self.doc.line_at(offset)
    }

    /// Indices of the lines a block spans, ignoring trailing blank lines.
    fn covered(&self, range: &Range<usize>) -> Range<usize> {
        let end = range.start + self.src[range.clone()].trim_end().len();
        self.line_at(range.start)..self.line_at(end) + 1
    }

    /// Splits a range at line breaks and hands each non-empty part to `f`.
    fn per_line(&mut self, range: &Range<usize>, mut f: impl FnMut(&mut Line, Range<usize>)) {
        for ix in self.line_at(range.start)..=self.line_at(range.end) {
            let line = &mut self.doc.lines[ix];
            let part = range.start.max(line.start)..range.end.min(line.end);
            if part.start < part.end {
                f(line, part);
            }
        }
    }

    fn style(&mut self, range: &Range<usize>, set: impl Fn(&mut Style)) {
        let mut style = Style::default();
        set(&mut style);
        self.per_line(range, |line, part| line.spans.push((part, style)));
    }

    fn hide(&mut self, range: Range<usize>, reveal: Range<usize>, replace: &str) {
        self.style(&range, |style| style.muted = true);
        self.per_line(&range, |line, part| {
            line.hides.push(Hide {
                range: part,
                reveal: reveal.clone(),
                replace: replace.to_string(),
            })
        });
    }

    fn delimited(&mut self, range: &Range<usize>, width: usize, set: impl Fn(&mut Style)) {
        self.style(range, set);
        self.hide(range.start..range.start + width, range.clone(), "");
        self.hide(range.end - width..range.end, range.clone(), "");
    }

    fn item(&mut self, range: &Range<usize>, list: Option<&mut Option<u64>>) {
        let text = &self.src[range.clone()];
        let start = range.start + text.len() - text.trim_start().len();
        let rest = &self.src[start..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let end = start + digits + 1;
        let marker = match list {
            Some(Some(number)) => {
                *number += 1;
                Marker::Number(*number - 1)
            }
            _ => Marker::Bullet,
        };
        // A lone "-" stays plain text until a space follows, so typing doesn't flicker.
        if !matches!(self.src.as_bytes().get(end), Some(b' ' | b'\t')) {
            return;
        }
        let covered = self.covered(range);
        self.markers.push((covered.start, start..end));
        self.doc.lines[covered.start].marker = Some((marker, start));
        for ix in covered {
            self.doc.lines[ix].indent += 1;
        }
    }

    fn heading(&mut self, range: &Range<usize>, level: u8) {
        let text = &self.src[range.clone()];
        let covered = self.covered(range);
        if text.starts_with('#') {
            let hashes = leading(text, '#');
            let width = hashes + leading(&text[hashes..], ' ');
            if width == hashes {
                return;
            }
            let line = &mut self.doc.lines[covered.start];
            line.block = Block::Heading(level);
            let reveal = line.start..line.end;
            self.hide(range.start..range.start + width, reveal, "");
        } else {
            let underline = covered.end - 1;
            let line = &self.doc.lines[underline];
            let text = self.src[line.start..line.end].trim_end();
            let bar = text.len() - text.trim_end_matches(['-', '=']).len();
            // Shorter underlines are valid, but usually a list being typed under a paragraph.
            if bar < 3 {
                return;
            }
            let hide = line.start + text.len() - bar..line.end;
            for ix in covered.start..underline {
                self.doc.lines[ix].block = Block::Heading(level);
            }
            self.hide(hide, range.start..range.start + self.src[range.clone()].trim_end().len(), "");
        }
    }

    /// Styles the block and returns the opening and closing lines of a fenced block.
    fn code_block(&mut self, range: &Range<usize>, lang: Option<&str>) -> Option<(usize, usize)> {
        let covered = self.covered(range);
        let (first, last) = (covered.start, covered.end - 1);
        self.code_columns
            .push((covered.clone(), range.start - self.doc.lines[first].start));
        for ix in covered {
            self.doc.lines[ix].block = Block::Code { first: ix == first, last: ix == last };
        }
        let lang = lang?;
        let reveal = range.start..self.doc.lines[last].end;
        let opening = &self.src[range.start..self.doc.lines[first].end];
        let fence = opening.chars().next().unwrap_or('`');
        let width = leading(opening, fence);
        self.style(&(range.start..self.doc.lines[first].end), |style| style.muted = true);
        self.hide(range.start..range.start + width, reveal.clone(), "");
        let closing = self.doc.lines[last].start..self.doc.lines[last].end;
        let text = self.src[closing.clone()].trim_end();
        let bar = text.len() - text.trim_end_matches(fence).len();
        let closed = last > first && bar >= 3;
        if closed {
            self.hide(closing.start + text.len() - bar..closing.end, reveal, "");
            if lang == "mermaid" {
                let body = self.src[self.doc.lines[first].end + 1..closing.start].trim_end();
                if !body.trim().is_empty() {
                    self.doc.lines[last].diagram = Some(body.into());
                    for (before, line) in self.doc.lines[first..=last].iter_mut().enumerate() {
                        line.diagram_rows = Some((before, last - first - before));
                    }
                }
            }
        }
        let src = self.src;
        let mut in_comment = false;
        for ix in first + 1..if closed { last } else { last + 1 } {
            let line = self.doc.lines[ix].start..self.doc.lines[ix].end;
            for (part, token) in syntax::highlight(&src[line.clone()], lang, &mut in_comment) {
                self.style(&shift(&part, line.start as isize), |style| style.syntax = Some(token));
            }
        }
        (closed && bar >= width).then_some((first, last))
    }

    fn link(&mut self, link: OpenLink) {
        // An image without alt text still shows; an empty link stays as typed.
        let empty = link.image.then(|| link.range.start + 2..link.range.start + 2);
        let Some(mut child) = link.child.or(empty) else { return };
        let mut width = None;
        let mut width_range = child.end..child.end;
        if let Some(pipe) = self.src[child.clone()].rfind('|').filter(|_| link.image) {
            let pipe = child.start + pipe;
            if let Ok(pixels) = self.src[pipe + 1..child.end].parse::<u16>() {
                width = Some(f32::from(pixels));
                width_range = pipe..child.end;
                child.end = pipe;
            }
        }
        self.hide(link.range.start..child.start, link.range.clone(), "");
        self.hide(child.end..link.range.end, link.range.clone(), "");
        if link.image {
            self.style(&child, |style| style.muted = true);
            let ix = self.line_at(link.range.start);
            self.doc.lines[ix].images.push(Image { range: link.range, target: link.target, width, width_range });
        } else {
            self.style(&child, |style| style.link = true);
            self.doc.links.push(Link {
                range: link.range,
                target: link.target,
                wiki: link.wiki,
            });
        }
    }

    fn bare_urls(&mut self, text: &Range<usize>) {
        let mut from = text.start;
        while let Some(found) = self.src[from..text.end].find("http") {
            let start = from + found;
            let rest = &self.src[start..];
            let url = rest
                .split(|c: char| c.is_whitespace() || "<>\"`|".contains(c))
                .next()
                .unwrap_or("")
                .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '\'', '*', '_']);
            from = start + url.len().max(4);
            if url.starts_with("http://") || url.starts_with("https://") {
                let range = start..start + url.len();
                self.style(&range, |style| style.link = true);
                self.doc.links.push(Link { range, target: url.to_string(), wiki: false });
            }
            if from >= text.end {
                break;
            }
        }
    }

    /// Tables are drawn in a monospace font with the pipes replaced by padding.
    // shortcut: padding counts characters, so full-width CJK cells drift; needs real column layout.
    fn table(&mut self, range: Range<usize>, alignments: &[Alignment], rows: &[TableRow]) {
        let covered = self.covered(&range);
        let range = range.start..self.doc.lines[covered.end - 1].end;
        let divider = covered.start + 1;
        for ix in covered.clone() {
            let line = &mut self.doc.lines[ix];
            line.block = Block::Table { header: ix == covered.start, divider: ix == divider };
            for hide in &mut line.hides {
                hide.reveal = range.start..range.end;
            }
        }
        let line = &self.doc.lines[divider];
        let text = &self.src[line.start..line.end];
        let bar = line.start + text.find(['|', '-', ':']).unwrap_or(0)..line.end;
        self.hide(bar, range.clone(), "");

        let width = |line: &Line, cell: &Range<usize>| {
            let hidden: usize = line
                .hides
                .iter()
                .filter(|hide| cell.start <= hide.range.start && hide.range.end <= cell.end)
                .map(|hide| self.src[hide.range.clone()].chars().count())
                .sum();
            self.src[cell.clone()].chars().count() - hidden
        };
        let mut columns = vec![0; alignments.len()];
        for row in rows {
            for (column, cell) in columns.iter_mut().zip(&row.cells) {
                *column = width(&self.doc.lines[row.line], cell).max(*column);
            }
        }
        for row in rows {
            let line = &self.doc.lines[row.line];
            let mut gaps = Vec::new();
            let mut end = row.cells.first().map_or(line.start, |cell| {
                let before = &self.src[line.start..cell.start];
                line.start + before.trim_end().trim_end_matches('|').len()
            });
            let mut pad = 0;
            for (ix, cell) in row.cells.iter().enumerate() {
                if cell.start < end || cell.end > line.end {
                    break;
                }
                let free = columns[ix] - width(line, cell);
                let left = match alignments[ix] {
                    Alignment::Right => free,
                    Alignment::Center => free / 2,
                    _ => 0,
                };
                let between = if ix == 0 { 0 } else { 4 };
                gaps.push((end..cell.start, " ".repeat(pad + between + left)));
                pad = free - left;
                end = cell.end;
            }
            gaps.push((end..line.end, String::new()));
            let line = &mut self.doc.lines[row.line];
            for (gap, replace) in gaps {
                line.spans.push((gap.clone(), Style { muted: true, ..Style::default() }));
                line.hides.push(Hide { range: gap, reveal: range.clone(), replace });
            }
        }
    }

    /// Skips the quote and list syntax at the start of a line.
    fn find_content(&mut self, ix: usize) {
        let line = &self.doc.lines[ix];
        let (start, end, mut quotes) = (line.start, line.end, line.quotes);
        if quotes == 0 && line.indent == 0 {
            return;
        }
        let bytes = self.src.as_bytes();
        let first = self.markers.partition_point(|(line, _)| *line < ix);
        let markers = &self.markers[first..self.markers.partition_point(|(line, _)| *line <= ix)];
        // Inside code, whitespace beyond the block's own indentation is content.
        let limit = match line.block {
            Block::Code { .. } => self
                .code_columns
                .iter()
                .rev()
                .find(|(lines, _)| lines.contains(&ix))
                .map_or(end, |(_, column)| end.min(start + column)),
            _ => end,
        };
        let mut task = None;
        let mut pos = start;
        while pos < limit {
            if let Some((_, marker)) = markers.iter().find(|(_, marker)| marker.start == pos) {
                pos = marker.end;
                let gap = leading(&self.src[pos..end], ' ');
                let rest = &self.src[pos + gap..end];
                let done = rest.starts_with("[x] ") || rest.starts_with("[X] ");
                if done || rest.starts_with("[ ] ") {
                    pos += gap + 4;
                    task = Some(done);
                    break;
                }
            } else if matches!(bytes[pos], b' ' | b'\t') {
                pos += 1;
            } else if bytes[pos] == b'>' && quotes > 0 {
                quotes -= 1;
                pos += 1;
            } else {
                break;
            }
        }
        let line = &mut self.doc.lines[ix];
        line.content = pos;
        if let (Some(done), Some((marker, _))) = (task, &mut line.marker) {
            *marker = Marker::Task(done);
        }
    }
}

impl Doc {
    pub fn line_at(&self, offset: usize) -> usize {
        self.lines.partition_point(|line| line.start <= offset).saturating_sub(1)
    }
}

impl Line {
    /// Moves every offset by `by` bytes and `start` also by `by16` UTF-16 units.
    fn shift(&mut self, by: isize, by16: isize) {
        let move_range = |range: &mut Range<usize>| *range = shift(range, by);
        self.start = self.start.wrapping_add_signed(by);
        self.utf16 = self.utf16.wrapping_add_signed(by16);
        self.content = self.content.wrapping_add_signed(by);
        self.end = self.end.wrapping_add_signed(by);
        if let Some((_, at)) = &mut self.marker {
            *at = at.wrapping_add_signed(by);
        }
        for image in &mut self.images {
            move_range(&mut image.range);
            move_range(&mut image.width_range);
        }
        for (span, _) in &mut self.spans {
            move_range(span);
        }
        for hide in &mut self.hides {
            move_range(&mut hide.range);
            move_range(&mut hide.reveal);
        }
    }

    /// The text to show for this line, given the selection that reveals syntax.
    pub fn display(&self, src: &str, selection: Option<&Range<usize>>) -> Display {
        let mut display = Display::default();
        let mut pos = self.content;
        for hide in &self.hides {
            let revealed = selection.is_some_and(|selection| {
                selection.start <= hide.reveal.end && selection.end >= hide.reveal.start
            });
            if revealed || hide.range.start < pos {
                continue;
            }
            display.copy(src, pos..hide.range.start);
            display.text.push_str(&hide.replace);
            pos = hide.range.end;
        }
        display.copy(src, pos..self.end);
        if display.segments.is_empty() {
            let end = display.text.len();
            display.segments.push(Segment { source: pos..pos, display: end..end });
        }
        display
    }

    /// Splits the displayed text into consecutive `(byte length, style)` runs.
    pub fn runs(&self, display: &Display) -> Vec<(usize, Style)> {
        let mut runs: Vec<(usize, Style)> = Vec::new();
        let mut push = |len: usize, style: Style| match runs.last_mut() {
            Some(last) if last.1 == style => last.0 += len,
            _ if len > 0 => runs.push((len, style)),
            _ => {}
        };
        let mut pos = 0;
        for segment in &display.segments {
            push(segment.display.start - pos, Style::default());
            pos = segment.display.end;
            let source = &segment.source;
            let mut cuts = vec![source.start, source.end];
            for (span, _) in &self.spans {
                cuts.extend([span.start, span.end].iter().filter(|cut| source.contains(cut)));
            }
            cuts.sort_unstable();
            cuts.dedup();
            for pair in cuts.windows(2) {
                let mut style = Style::default();
                for (span, other) in &self.spans {
                    if span.start <= pair[0] && pair[1] <= span.end {
                        style.bold |= other.bold;
                        style.italic |= other.italic;
                        style.strike |= other.strike;
                        style.code |= other.code;
                        style.link |= other.link;
                        style.muted |= other.muted;
                        style.syntax = style.syntax.or(other.syntax);
                    }
                }
                push(display.to_display(pair[1]) - display.to_display(pair[0]), style);
            }
        }
        push(display.text.len() - pos, Style::default());
        runs
    }
}

impl Display {
    fn copy(&mut self, src: &str, range: Range<usize>) {
        let mut pos = range.start;
        for part in src[range].split_inclusive('\t') {
            let text = part.trim_end_matches('\t');
            for (source, shown) in [(text.len(), text), (part.len() - text.len(), "    ")] {
                if source > 0 {
                    let start = self.text.len();
                    self.text.push_str(shown);
                    self.segments.push(Segment {
                        source: pos..pos + source,
                        display: start..self.text.len(),
                    });
                    pos += source;
                }
            }
        }
    }

    pub fn to_display(&self, offset: usize) -> usize {
        let ix = self.segments.partition_point(|segment| segment.source.start <= offset);
        let Some(segment) = ix.checked_sub(1).map(|ix| &self.segments[ix]) else {
            return self.segments[0].display.start;
        };
        if offset >= segment.source.end {
            segment.display.end
        } else {
            segment.display.start + offset - segment.source.start
        }
    }

    pub fn to_source(&self, offset: usize) -> usize {
        let ix = self.segments.partition_point(|segment| segment.display.end < offset);
        let Some(segment) = self.segments.get(ix) else {
            return self.segments[self.segments.len() - 1].source.end;
        };
        let into = offset.saturating_sub(segment.display.start);
        if segment.source.len() == segment.display.len() {
            segment.source.start + into
        } else if into * 2 > segment.display.len() {
            segment.source.end
        } else {
            segment.source.start
        }
    }
}

fn leading(text: &str, c: char) -> usize {
    text.len() - text.trim_start_matches(c).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(src: &str, caret: Option<usize>) -> Vec<String> {
        let caret = caret.map(|caret| caret..caret);
        let doc = parse(src);
        doc.lines.iter().map(|line| line.display(src, caret.as_ref()).text).collect()
    }

    #[test]
    fn hides_inline_syntax_until_the_caret_touches_it() {
        let src = "a **b** *c* ~~d~~ `e` [f](g) [[h|i]] \\*j";
        assert_eq!(shown(src, None), ["a b c d e f i *j"]);
        assert_eq!(shown(src, Some(4)), ["a **b** c d e f i *j"]);
        assert_eq!(shown(src, Some(7)), ["a **b** c d e f i *j"]);
        assert_eq!(shown(src, Some(0)), ["a b c d e f i *j"]);
        assert_eq!(shown("***x***", None), ["x"]);
        assert_eq!(shown("![alt](a.png)", None), ["alt"]);
        assert_eq!(shown("![](a.png)", None), [""]);
        assert_eq!(shown("![](a.png)", Some(0)), ["![](a.png)"]);
        assert_eq!(shown("![alt|300](a.png)", None), ["alt"]);
        assert_eq!(shown("![a|b](a.png)", None), ["a|b"]);
        let image = |src| parse(src).lines[0].images[0].clone();
        let plain = Image { range: 0..10, target: "a.png".into(), width: None, width_range: 2..2 };
        assert_eq!(image("![](a.png)"), plain);
        assert_eq!(image("x ![a|300](b)").width, Some(300.));
        assert_eq!(image("x ![a|300](b)").width_range, 5..9);
    }

    #[test]
    fn fenced_code_is_highlighted_up_to_the_closing_fence() {
        let src = "```rust\nlet x = 1;\n```\n\n    let y";
        let doc = parse(src);
        let tokens = |ix: usize| {
            let line = &doc.lines[ix];
            line.runs(&line.display(src, None)).into_iter().filter_map(|(_, style)| style.syntax).collect::<Vec<_>>()
        };
        assert_eq!(tokens(1), [Token::Keyword, Token::Number]);
        assert!(tokens(2).is_empty() && tokens(4).is_empty());
    }

    #[test]
    fn runnable_fences_use_the_parsed_code_body() {
        let src = "> ~~~PY\r\n> if True:\r\n>     print('ok')\r\n> ~~~\r\n\r\n```javascript\nconsole.log(42);\n```";
        let doc = parse(src);
        let scripts: Vec<_> = doc.lines.iter().filter_map(|line| line.script.as_ref()).collect();
        assert_eq!(scripts.len(), 2);
        assert_eq!(scripts[0].language, Language::Python);
        assert_eq!(scripts[0].source, "if True:\n    print('ok')\n");
        assert_eq!(scripts[1].language, Language::JavaScript);
        assert_eq!(scripts[1].source, "console.log(42);\n");
        for src in ["```sh\necho hi\n```", "````js\nconsole.log(42);\n```", "```js\n// Unclosed ```"] {
            assert!(parse(src).lines.iter().all(|line| line.script.is_none()));
        }
    }

    #[test]
    fn closed_mermaid_blocks_carry_their_diagram() {
        let diagram = |src| parse(src).lines.iter().find_map(|line| line.diagram.clone());
        assert_eq!(diagram("```mermaid\ngraph TD\n  A-->B\n```\nx"), Some("graph TD\n  A-->B".into()));
        assert_eq!(parse("```mermaid\ngraph TD\n```").lines[2].diagram.as_deref(), Some("graph TD"));
        assert_eq!(diagram("```mermaid\ngraph TD\n"), None);
        assert_eq!(diagram("```mermaid\n```"), None);
        assert_eq!(diagram("```js\nx\n```"), None);
    }

    #[test]
    fn headings_rules_and_code_reveal_as_blocks() {
        let src = "# T\n---\n```rs\nlet *a*;\n```\nx";
        assert_eq!(shown(src, None), ["T", "", "rs", "let *a*;", "", "x"]);
        assert_eq!(shown(src, Some(2)), ["# T", "", "rs", "let *a*;", "", "x"]);
        assert_eq!(shown(src, Some(16)), ["T", "", "```rs", "let *a*;", "```", "x"]);
        assert_eq!(shown("Title\n===\n\nb", None), ["Title", "", "", "b"]);
        assert_eq!(parse("a\n-").lines[0].block, Block::Text);
        assert_eq!(parse("#tag").lines[0].block, Block::Text);
    }

    #[test]
    fn list_and_quote_syntax_becomes_decoration() {
        let src = "- a\n  - [x] b\n    c\n3. d\n3. e\n\n> > q\n> - r";
        let doc = parse(src);
        assert_eq!(shown(src, Some(0)), ["a", "b", "c", "d", "e", "", "q", "r"]);
        let facts: Vec<_> = doc
            .lines
            .iter()
            .map(|line| (line.quotes, line.indent, line.marker.map(|marker| marker.0)))
            .collect();
        assert_eq!(
            facts,
            [
                (0, 1, Some(Marker::Bullet)),
                (0, 2, Some(Marker::Task(true))),
                (0, 2, None),
                (0, 1, Some(Marker::Number(3))),
                (0, 1, Some(Marker::Number(4))),
                (0, 0, None),
                (2, 0, None),
                (1, 1, Some(Marker::Bullet)),
            ]
        );
        assert_eq!(shown("- a\n  ```\n  x\n    y\n  ```", None), ["a", "", "x", "  y", ""]);
    }

    #[test]
    fn tables_align_and_reveal_whole() {
        let src = "| a | **num** |\n|---|--:|\n| long | 1 |\n| | 22 |";
        assert_eq!(shown(src, None), ["a       num", "", "long      1", "         22"]);
        assert_eq!(shown(src, Some(30)), src.split('\n').collect::<Vec<_>>());
        assert_eq!(shown("|a|\n|-|\n\n", Some(8))[0], "a");
    }

    #[test]
    fn finds_link_targets() {
        let src = "[a](b.md) [[Note]] see https://x.org/a_b_c. <https://y.org>";
        let links = parse(src).links;
        let targets: Vec<_> = links.iter().map(|link| (link.target.as_str(), link.wiki)).collect();
        assert_eq!(
            targets,
            [("b.md", false), ("Note", true), ("https://x.org/a_b_c", false), ("https://y.org", false)]
        );
    }

    /// Updating after an edit must give exactly what parsing the whole text gives.
    #[test]
    fn updates_match_a_full_parse() {
        let src = "# Title\n\nSome *text* with [a](b) and https://x.org.\nMore text\n===\n\n- item one\n\
                   - [ ] task `code`\n\n    indented\n\nfirst para\n\n1. first\n\n2. second\n\nafter\n\n> quote\n\
                   > more\n\nnext\n\n```rs\nlet a = 1;\n\nb\n```\n\n```mermaid\ngraph TD\nA-->B\n```\n\nc\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
                   Last para ![img|20](i.png) é🙂\n\nTail line\nEnd\n---\n\nz";
        let same = |updated: &Doc, src: &str| {
            let full = parse(src);
            assert_eq!(format!("{:?}", updated.lines), format!("{:?}", full.lines), "{src:?}");
            assert_eq!(format!("{:?}", updated.links), format!("{:?}", full.links), "{src:?}");
            assert_eq!(updated.words, full.words, "{src:?}");
        };
        let boundaries: Vec<usize> = (0..=src.len()).filter(|ix| src.is_char_boundary(*ix)).collect();
        let inserts = ["x", "\n", "\n\n", "```", "```\n", "- ", "# ", "> ", "|", "\t", "    ", "===\n", "a\n\nb", "🙂", "<pre>"];
        for &at in &boundaries {
            for insert in inserts {
                let mut doc = parse(src);
                let new = format!("{}{insert}{}", &src[..at], &src[at..]);
                update(&mut doc, &new, at..at + insert.len(), "");
                same(&doc, &new);
            }
            for &end in boundaries.iter().filter(|end| (at + 1..=at + 6).contains(*end)) {
                for with in ["", "y\n"] {
                    let mut doc = parse(src);
                    let new = format!("{}{with}{}", &src[..at], &src[end..]);
                    update(&mut doc, &new, at..at + with.len(), &src[at..end]);
                    same(&doc, &new);
                }
            }
        }
    }

    #[test]
    fn lines_know_their_utf16_offset() {
        let starts: Vec<_> = parse("a🙂\né\n\nb").lines.iter().map(|line| line.utf16).collect();
        assert_eq!(starts, [0, 4, 6, 7]);
    }

    /// Every half-typed state of a document must parse, and offsets must survive a round trip.
    #[test]
    fn every_prefix_is_consistent() {
        let src = "---\na: b\n---\n# Hé *x*\n\n- [ ] **b** `c`\n\t1. ~~é~~\n\n> - q\n> ```js\n>   a\n> ```\n\n\
                   | a | b |\n|:-:|---|\n| `x` | [l](u) |\n| 🙂 |\n\nT\n===\n<div>\n\n![[i.png]] [[a|b]] [r][z] \\\\*\r\n***\n[z]: u";
        for end in (0..=src.len()).filter(|end| src.is_char_boundary(*end)) {
            let src = &src[..end];
            let doc = parse(src);
            assert_eq!(doc.lines.last().unwrap().end, src.len());
            for caret in (0..=src.len()).step_by(7).map(Some).chain([None]) {
                let caret = caret.map(|caret| caret..caret);
                for line in &doc.lines {
                    let display = line.display(src, caret.as_ref());
                    let runs = line.runs(&display);
                    let total: usize = runs.iter().map(|run| run.0).sum();
                    assert_eq!(total, display.text.len(), "{src:?}");
                    for (ix, _) in display.text.char_indices() {
                        let source = display.to_source(ix);
                        assert!(src.is_char_boundary(source), "{src:?}");
                        assert!((line.content..=line.end).contains(&source), "{src:?}");
                        assert!(display.text.is_char_boundary(display.to_display(source)));
                    }
                }
            }
        }
    }
}
