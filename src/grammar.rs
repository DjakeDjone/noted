//! Finds grammar and spelling mistakes, all on this computer: English with Harper (https://writewithharper.com),
//! German with nlprule's port of LanguageTool's rules and the igerman98 Hunspell dictionary. Each paragraph is
//! checked in the language whatlang finds in it.
//!
//! Harper takes about 0.2 ms per sentence, so the note is checked paragraph by paragraph and only paragraphs
//! whose text changed are linted again: an edit costs one paragraph, not the whole note.

use flate2::read::GzDecoder;
use harper_core::{
    Dialect, Document,
    linting::{LintGroup, Suggestion},
    parsers::MarkdownOptions,
    spell::FstDictionary,
};
use nlprule::{Rules, Tokenizer};
use pulldown_cmark::{Event, Parser};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    ops::Range,
    path::PathBuf,
    sync::{LazyLock, Mutex},
};
use whatlang::{Detector, Lang};

/// A mistake in the note and how to fix it.
#[derive(Clone, Debug, PartialEq)]
pub struct Mistake {
    pub range: Range<usize>,
    /// The rule that found it, like `AnA` or `RELATIVPRONOMEN_STATT_DASS`.
    pub rule: String,
    pub message: String,
    /// Texts to put in place of `range`, best first. German spelling takes about 50 ms a word, so those are `None`
    /// until `spell` looks them up for the word at the caret.
    pub fixes: Option<Vec<String>>,
}

/// The rule of German spelling mistakes.
const GERMAN_SPELLING: &str = "Rechtschreibung";

impl Mistake {
    /// Whether it's an unknown word, which can be ignored, rather than grammar.
    pub fn spelling(&self) -> bool {
        self.rule == "SpellCheck" || self.rule == GERMAN_SPELLING
    }
}

/// Words never marked as misspelled, in lowercase: the file has one per line.
static IGNORED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| {
    let words = ignored_file().and_then(|file| fs::read_to_string(file).ok()).unwrap_or_default();
    Mutex::new(words.lines().map(str::to_lowercase).collect())
});

/// Tests leave the real file alone.
fn ignored_file() -> Option<PathBuf> {
    (!cfg!(test)).then(|| crate::notes::drafts_folder().with_file_name("ignored words"))
}

/// Stops marking `word` as misspelled, in any case, from now on.
pub fn ignore(word: &str) -> io::Result<()> {
    let word = word.to_lowercase();
    if !IGNORED.lock().map_err(|_| io::Error::other("ignored words are poisoned"))?.insert(word.clone()) {
        return Ok(());
    }
    let Some(file) = ignored_file() else { return Ok(()) };
    fs::create_dir_all(file.parent().unwrap_or(&file))?;
    writeln!(fs::OpenOptions::new().create(true).append(true).open(file)?, "{word}")
}

/// Whether `word` was ignored.
pub fn ignored(word: &str) -> bool {
    IGNORED.lock().is_ok_and(|ignored| ignored.contains(&word.to_lowercase()))
}

struct State {
    linter: LintGroup,
    /// The mistakes in each paragraph of the last check, relative to the paragraph, by the language it was checked in.
    checked: HashMap<(Lang, String), Vec<Mistake>>,
}

struct German {
    tokenizer: Tokenizer,
    rules: Rules,
    dictionary: spellbook::Dictionary,
}

/// Loaded on the first German paragraph: unpacking the rules takes about a second.
static GERMAN: LazyLock<German> = LazyLock::new(|| {
    let tokenizer = include_bytes!(concat!(env!("OUT_DIR"), "/de_tokenizer.bin.gz"));
    let rules = include_bytes!(concat!(env!("OUT_DIR"), "/de_rules.bin.gz"));
    let aff = include_str!(concat!(env!("OUT_DIR"), "/de.aff"));
    let dic = include_str!(concat!(env!("OUT_DIR"), "/de.dic"));
    German {
        tokenizer: Tokenizer::from_reader(GzDecoder::new(&tokenizer[..])).expect("nlprule's German tokenizer is built in"),
        rules: Rules::from_reader(GzDecoder::new(&rules[..])).expect("nlprule's German rules are built in"),
        dictionary: spellbook::Dictionary::new(aff, dic).expect("the German dictionary is built in"),
    }
});

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    let linter = LintGroup::new_curated(FstDictionary::curated(), Dialect::American);
    Mutex::new(State { linter, checked: HashMap::new() })
});

/// The mistakes in a note's paragraphs, given as markdown and the byte offset where each starts.
pub fn check(paragraphs: &[(usize, String)]) -> Vec<Mistake> {
    let Ok(mut state) = STATE.lock() else { return Vec::new() };
    let State { linter, checked } = &mut *state;
    // Keeping only the paragraphs of the last check stops the cache from growing.
    let before = std::mem::take(checked);
    let plain: Vec<String> = paragraphs.iter().map(|(_, text)| plain(text)).collect();
    let detector = Detector::with_allowlist(vec![Lang::Eng, Lang::Deu]);
    // Paragraphs too short to tell, like a heading, take the language of the one before; the first takes the note's.
    let opening: String = plain.iter().flat_map(|text| [text.as_str(), "\n"]).take(40).collect();
    let mut language = detector.detect_lang(&opening).unwrap_or(Lang::Eng);
    let mut mistakes = Vec::new();
    for ((offset, text), plain) in paragraphs.iter().zip(&plain) {
        language = detector.detect(plain).filter(|info| info.is_reliable()).map_or(language, |info| info.lang());
        let key = (language, text.clone());
        let found = match checked.get(&key).or_else(|| before.get(&key)) {
            Some(found) => found.clone(),
            None if language == Lang::Deu => german(plain),
            None => lint(linter, text),
        };
        let ignore = |mistake: &&Mistake| mistake.spelling() && ignored(&text[mistake.range.clone()]);
        mistakes.extend(found.iter().filter(|mistake| !ignore(mistake)).map(|mistake| Mistake {
            range: mistake.range.start + offset..mistake.range.end + offset,
            ..mistake.clone()
        }));
        checked.insert(key, found);
    }
    mistakes
}

/// The markdown with everything but its prose blanked out, so offsets in it are offsets in the markdown.
fn plain(markdown: &str) -> String {
    let mut prose = vec![false; markdown.len()];
    for (event, range) in Parser::new_ext(markdown, crate::markdown::OPTIONS).into_offset_iter() {
        if let Event::Text(_) = event {
            prose[range].fill(true);
        }
    }
    // Tags are names, not words.
    for (ix, _) in markdown.match_indices('#') {
        if let Some(end) = crate::markdown::tag_end(markdown, ix) {
            prose[ix..end].fill(false);
        }
    }
    let mut bytes = markdown.as_bytes().to_vec();
    for (ix, char) in markdown.char_indices().filter(|&(ix, char)| !prose[ix] && char != '\n') {
        bytes[ix..ix + char.len_utf8()].fill(b' ');
    }
    String::from_utf8(bytes).expect("whole chars were blanked")
}

/// Grammar mistakes nlprule finds and words the dictionary doesn't know, in prose from `plain`.
fn german(plain: &str) -> Vec<Mistake> {
    let German { tokenizer, rules, dictionary } = &*GERMAN;
    let mut found: Vec<_> = rules
        .suggest(plain, tokenizer)
        .iter()
        .map(|found| Mistake {
            range: found.span().byte().clone(),
            // Like `CONFUSED_WORDS/RELATIVPRONOMEN_STATT_DASS/0`: the middle names the rule.
            rule: found.source().split('/').nth(1).unwrap_or(found.source()).into(),
            message: found.message().into(),
            fixes: Some(found.replacements().to_vec()),
        })
        .collect();
    for (start, token) in plain.split_ascii_whitespace().map(|token| (token.as_ptr() as usize - plain.as_ptr() as usize, token)) {
        // Addresses, paths, numbers and names in code aren't words.
        if token.contains(|char: char| char.is_ascii_digit() || "/@_\\=<>{}|".contains(char)) {
            continue;
        }
        for word in token.split(|char: char| !char.is_alphabetic()) {
            let at = start + (word.as_ptr() as usize - token.as_ptr() as usize);
            // Acronyms and CamelCase names are left alone, as are single letters.
            let unusual = word.chars().skip(1).any(char::is_uppercase) || word.chars().nth(1).is_none();
            if !unusual && !dictionary.check(word) {
                found.push(Mistake {
                    range: at..at + word.len(),
                    rule: GERMAN_SPELLING.into(),
                    message: format!("„{word}“ steht nicht im Wörterbuch."),
                    fixes: None,
                });
            }
        }
    }
    found.sort_by_key(|mistake| mistake.range.start);
    found
}

/// Words in the German dictionary spelled like `word`, best first.
pub fn spell(word: &str) -> Vec<String> {
    let mut found = Vec::new();
    GERMAN.dictionary.suggest(word, &mut found);
    // Hunspell also offers compound parts, like "Wett-" for "Wettr".
    found.retain(|fix| !fix.starts_with('-') && !fix.ends_with('-'));
    found
}

fn lint(linter: &mut LintGroup, text: &str) -> Vec<Mistake> {
    let lints = linter.organized_lints(&Document::new_markdown_curated(text, MarkdownOptions::default()));
    // Harper counts chars; the editor counts bytes.
    let bytes: Vec<usize> = text.char_indices().map(|(ix, _)| ix).chain([text.len()]).collect();
    let mut found: Vec<_> = lints
        .iter()
        .flat_map(|(rule, lints)| lints.iter().map(move |lint| (rule, lint)))
        .filter_map(|(rule, lint)| {
            let range = *bytes.get(lint.span.start)?..*bytes.get(lint.span.end)?;
            let fixes = lint.suggestions.iter().map(|fix| match fix {
                Suggestion::ReplaceWith(chars) => chars.iter().collect(),
                Suggestion::InsertAfter(chars) => text[range.clone()].chars().chain(chars.iter().copied()).collect(),
                Suggestion::Remove => String::new(),
            });
            let fixes = Some(fixes.collect());
            (!range.is_empty()).then(|| Mistake { range, rule: rule.clone(), message: lint.message.clone(), fixes })
        })
        .collect();
    found.sort_by_key(|mistake| mistake.range.start);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_mistakes_as_byte_ranges_in_each_paragraph() {
        let first = "Grüße, this is an test.";
        let second = "A fine sentence with a `cde` span.";
        let paragraphs = [(0, first.into()), (100, second.into()), (200, first.into())];
        // "Grüße" isn't English; the ranges are bytes, after its two-byte letters.
        let found = check(&paragraphs);
        let ranges: Vec<_> = found.iter().map(|mistake| mistake.range.clone()).collect();
        assert_eq!(ranges, [0..7, 17..19, 200..207, 217..219]);
        assert_eq!((found[1].rule.as_str(), found[1].fixes.as_deref()), ("AnA", Some(&["a".to_string()][..])));
    }

    #[test]
    fn checks_german_paragraphs_in_german() {
        let note = [
            (0, "# Einkauf".into()),
            (20, "Ich glaube, das er morgen kommt, aber das Wettr ist schlecht.".into()),
            (100, "Siehe **wichtig** und `Codewort` auf https://example.com/pfad.".into()),
        ];
        let found = check(&note);
        let words: Vec<_> = found.iter().map(|mistake| mistake.range.start).collect();
        // "das" should be "dass"; "Wettr" is misspelled. Markup, code and addresses aren't German.
        assert_eq!(words, [20 + 12, 20 + 42], "{found:?}");
        assert_eq!(found[0].fixes.as_deref(), Some(&["dass".to_string()][..]));
        assert_eq!((found[1].fixes.as_ref(), spell("Wettr").first().map(String::as_str)), (None, Some("Wetter")));
    }

    #[test]
    fn ignored_words_are_not_misspelled_in_any_case() {
        let note = [(0, "Das Qwertzwort ist da, und das qwertzwort auch.".to_string())];
        assert_eq!(check(&note).len(), 2);
        ignore("Qwertzwort").unwrap();
        assert_eq!(check(&note), []);
    }
}



