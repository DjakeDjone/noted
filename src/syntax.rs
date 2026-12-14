//! Highlighting for fenced code blocks: keywords, strings, comments and numbers, by a few rules
//! that fit most languages rather than a grammar per language.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Token {
    Keyword,
    String,
    Comment,
    Number,
}

const KEYWORDS: &[&str] = &[
    "False", "None", "Self", "True", "and", "as", "async", "await", "break", "case", "catch", "class", "const",
    "continue", "def", "default", "defer", "del", "do", "done", "elif", "else", "enum", "esac", "except", "export",
    "extends", "false", "fi", "finally", "fn", "for", "from", "func", "function", "go", "if", "impl", "import", "in",
    "interface", "is", "lambda", "let", "local", "loop", "match", "mod", "module", "mut", "new", "nil", "not", "null",
    "or", "package", "pass", "pub", "raise", "return", "self", "static", "struct", "super", "switch", "then", "this",
    "throw", "trait", "true", "try", "type", "typeof", "undefined", "use", "var", "void", "where", "while", "with",
    "yield",
];

/// SQL's keywords, matched without regard to case.
const SQL: &[&str] = &[
    "and", "as", "by", "create", "delete", "desc", "distinct", "drop", "from", "group", "having", "insert", "into",
    "is", "join", "left", "limit", "not", "null", "on", "or", "order", "select", "set", "table", "update", "values",
    "where", "with",
];

/// The line comment of a fenced block's language and whether it has `/* */` comments too;
/// `None` for languages left plain.
pub fn comments(lang: &str) -> Option<(&'static str, bool)> {
    Some(match lang.to_ascii_lowercase().as_str() {
        "" | "text" | "txt" | "plain" | "md" | "markdown" | "html" | "xml" | "svg" | "diff" | "csv" => return None,
        "python" | "py" | "sh" | "bash" | "zsh" | "fish" | "shell" | "console" | "ruby" | "rb" | "yaml" | "yml"
        | "toml" | "perl" | "r" | "nix" | "make" | "makefile" | "dockerfile" | "powershell" | "ps1" | "elixir"
        | "ex" | "julia" | "jl" | "conf" => ("#", false),
        "sql" | "lua" | "haskell" | "hs" | "elm" => ("--", false),
        "lisp" | "clojure" | "clj" | "scheme" | "elisp" | "ini" | "asm" | "nasm" => (";", false),
        _ => ("//", true),
    })
}

/// Tokens of one line of code in `lang`. `in_comment` carries a `/* */` comment over to the next line.
pub fn highlight(line: &str, lang: &str, in_comment: &mut bool) -> Vec<(Range<usize>, Token)> {
    let Some((comment, blocks)) = comments(lang) else { return Vec::new() };
    let sql = lang.eq_ignore_ascii_case("sql");
    let rust = matches!(lang, "rust" | "rs");
    let bytes = line.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut tokens = Vec::new();
    let mut i = 0;
    if *in_comment {
        i = line.find("*/").map_or(line.len(), |end| end + 2);
        *in_comment = i == line.len() && !line.ends_with("*/");
        tokens.push((0..i, Token::Comment));
    }
    while i < bytes.len() {
        let rest = &line[i..];
        let start = i;
        let b = bytes[i];
        if rest.starts_with(comment) {
            tokens.push((i..line.len(), Token::Comment));
            break;
        } else if blocks && rest.starts_with("/*") {
            i = rest[2..].find("*/").map_or(line.len(), |end| i + end + 4);
            *in_comment = i == line.len() && !rest[2..].ends_with("*/");
            tokens.push((start..i, Token::Comment));
        } else if matches!(b, b'"' | b'\'' | b'`') {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            // Rust's lifetimes (`'a`) open no string: only `'x'` and `'\n'` are characters.
            let char_literal = || rest[1..].starts_with('\\') || rest[1..].chars().nth(1) == Some('\'');
            if j < bytes.len() && (b != b'\'' || !rust || char_literal()) {
                i = j + 1;
                tokens.push((start..i, Token::String));
            } else {
                i += 1;
            }
        } else if b.is_ascii_digit() {
            while i < bytes.len() && (word(bytes[i]) || bytes[i] == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
                i += 1;
            }
            tokens.push((start..i, Token::Number));
        } else if word(b) {
            while i < bytes.len() && word(bytes[i]) {
                i += 1;
            }
            let name = &line[start..i];
            if KEYWORDS.contains(&name) || sql && SQL.contains(&name.to_ascii_lowercase().as_str()) {
                tokens.push((start..i, Token::Keyword));
            }
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens<'a>(line: &'a str, lang: &str) -> Vec<(&'a str, Token)> {
        highlight(line, lang, &mut false).into_iter().map(|(range, token)| (&line[range], token)).collect()
    }

    #[test]
    fn finds_keywords_strings_numbers_and_comments() {
        use Token::*;
        assert_eq!(
            tokens(r#"let s = "a \" // b"; x2 = 1.5; // done"#, "rust"),
            [("let", Keyword), (r#""a \" // b""#, String), ("1.5", Number), ("// done", Comment)]
        );
        assert_eq!(tokens("fn f<'a>(c: char) { 'x' }", "rs"), [("fn", Keyword), ("'x'", String)]);
        assert_eq!(tokens("SELECT 'it' -- why", "sql"), [("SELECT", Keyword), ("'it'", String), ("-- why", Comment)]);
        assert_eq!(tokens("x = 1 # ü", "python"), [("1", Number), ("# ü", Comment)]);
        assert!(tokens("let x = 1", "text").is_empty());
    }

    #[test]
    fn block_comments_span_lines() {
        let mut open = false;
        assert_eq!(highlight("a /* b", "c", &mut open), [(2..6, Token::Comment)]);
        assert!(open);
        assert_eq!(highlight("c */ if", "c", &mut open), [(0..4, Token::Comment), (5..7, Token::Keyword)]);
        assert!(!open);
        assert_eq!(highlight("/**/ x", "c", &mut open), [(0..4, Token::Comment)]);
        assert!(!open);
    }
}
