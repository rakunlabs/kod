//! The colors of the text, from a highlighter that Rune has or from the rules of a language pack.

use std::rc::Rc;

use kod_core::rules;
use kod_lang::{Language, RuleColor};
use rune::Span;
use rune_kit::syntax::{Highlight, Highlighter, Syntax, SyntaxTheme};

/// Rune doesn't color more than this either.
const MAX_BYTES: usize = 128 * 1024;

pub fn highlight(language: Option<&Language>, text: &str) -> Rc<[Highlight]> {
    match language {
        Some(language) if !language.rule.is_empty() => by_rules(language, text).into(),
        Some(Language {
            highlight: Some(name),
            ..
        }) => Highlighter::builtin().highlight(Some(name), text),
        _ => Rc::new([]),
    }
}

pub fn spans(language: Option<&Language>, text: &str, theme: &SyntaxTheme) -> Vec<Span> {
    theme.spans(&highlight(language, text), 0)
}

fn by_rules(language: &Language, text: &str) -> Vec<Highlight> {
    let text = &text[..text.floor_char_boundary(MAX_BYTES)];
    let patterns = language.rule.iter().map(|rule| rule.pattern.as_str());
    let found = rules::find(text, patterns).into_iter();
    let color = |index: usize| match language.rule[index].color {
        RuleColor::Keyword => Syntax::Keyword,
        RuleColor::String => Syntax::String,
        RuleColor::Number => Syntax::Number,
        RuleColor::Comment => Syntax::Comment,
        RuleColor::Type => Syntax::Type,
        RuleColor::Function => Syntax::Function,
        RuleColor::Property => Syntax::Property,
        RuleColor::Punctuation => Syntax::Punctuation,
        RuleColor::Operator => Syntax::Operator,
    };
    found
        .map(|(range, index)| (range, color(index).into()))
        .collect()
}
