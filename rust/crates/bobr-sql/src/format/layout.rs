//! The passes of the Java formatter (`SQLFormatterTokenized`) over its token list.

use super::gap::GapList;
use super::indent::{Indenter, Rules};
use super::tokens::{Incomplete, Kind, Lexer, Token};
use super::words::words;
use super::{KeywordCase, Options};
use crate::Dialect;
use crate::profile::profiles;

/// What `SQLFormatterTokenized.format` returns for `sql`, with `\n` as the line separator.
/// `Err` where it throws.
pub(super) fn java_format(
    dialect: Dialect,
    options: &Options,
    sql: &str,
) -> Result<String, Incomplete> {
    let profile = dialect.profile();
    let lexer = Lexer {
        chars: &profiles().chars,
        profile,
        words: words(&profile.name),
    };
    let mut tokens = lexer.tokens(sql)?;
    let newline = if sql.ends_with('\n') { "\n" } else { "" };
    let edge_space = |t: Option<&Token>| t.is_some_and(|t| t.kind == Kind::Space);
    if edge_space(tokens.first()) {
        tokens.remove(0);
    }
    if edge_space(tokens.last()) {
        tokens.pop();
    }
    if tokens.is_empty() {
        return Ok(newline.to_owned());
    }
    for token in tokens.iter_mut().filter(|t| t.kind == Kind::Keyword) {
        match options.keyword_case {
            KeywordCase::Upper => token.text = token.text.to_uppercase(),
            KeywordCase::Lower => token.text = token.text.to_lowercase(),
            KeywordCase::Keep => {}
        }
    }

    let delimiters: Vec<String> = profile
        .delimiters
        .iter()
        .filter(|d| !d.trim().is_empty())
        .map(|d| d.to_uppercase())
        .collect();
    if options.delimiter_on_blank_lines {
        delimit_empty_lines(&mut tokens, &delimiters);
    }
    let mut list = GapList::new(tokens);
    spaces_around_comments(&mut list);
    join_words(&mut list);

    let words = lexer.words;
    let is_function = |name: &str| words.functions.contains(&name.to_uppercase());
    let is_identifier = |name: &str| {
        let quoted = profile.identifier_quotes.iter().any(|[open, close]| {
            name.len() >= open.len() + close.len()
                && name.starts_with(open)
                && name.ends_with(close)
        });
        let part = if quoted {
            &words.quoted_part
        } else {
            &words.identifier_part
        };
        name.encode_utf16()
            .all(|unit| part.contains(i32::from(unit)))
    };
    let rules = Rules {
        indent: &options.indent,
        comma_first: options.comma_first,
        break_before_close_bracket: options.break_before_close_bracket,
        compact: options.compact,
        line_comments: &profile.line_comments,
        block_comment_start: profile.block_comment.as_ref().map(|c| c.0.as_str()),
        block_headers: &profile.block_headers,
        blocks: &profile.blocks,
        redefiner: profile
            .delimiter_redefiner
            .as_ref()
            .map(|r| r.to_uppercase()),
        is_function: &is_function,
        is_identifier: &is_identifier,
    };
    let mut list = Indenter::new(rules, delimiters.clone(), list).run();
    trim_brackets(&mut list);
    insert_spaces(&mut list, &delimiters, &is_function);

    let mut result: String = list.into_vec().into_iter().map(|t| t.text).collect();
    result.push_str(newline);
    Ok(result)
}

fn delimit_empty_lines(tokens: &mut Vec<Token>, delimiters: &[String]) {
    let Some(delimiter) = delimiters.first() else {
        return;
    };
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.kind == Kind::Space
            && token.text.matches('\n').count() > 1
            && !(index > 0 && delimiters.contains(&tokens[index - 1].text))
        {
            tokens.insert(index, Token::new(Kind::Symbol, delimiter.clone()));
            index += 1;
        }
        index += 1;
    }
}

fn spaces_around_comments(list: &mut GapList<Token>) {
    let mut index = list.len().saturating_sub(1);
    while index >= 1 {
        let inline_space = |t: &Token| t.kind == Kind::Space && !t.text.contains('\n');
        let (current, previous) = (&list[index], &list[index - 1]);
        if previous.kind == Kind::Comment && inline_space(current) {
            list.remove(index);
        } else if inline_space(previous) && current.kind == Kind::Comment {
            list.remove(index - 1);
        } else if inline_space(current) {
            list[index].text = " ".to_owned();
        }
        index -= 1;
    }
}

/// `ORDER BY` and the like become one keyword, `( + )` the Oracle join mark.
fn join_words(list: &mut GapList<Token>) {
    let mut index = 0;
    while index + 2 < list.len() {
        let first = list[index].text.to_uppercase();
        let third = list[index + 2].text.to_uppercase();
        if list[index].kind == Kind::Keyword
            && list[index + 1].kind == Kind::Space
            && list[index + 2].kind == Kind::Keyword
            && matches!(
                (first.as_str(), third.as_str()),
                ("ORDER" | "GROUP" | "CONNECT", "BY") | ("START", "WITH")
            )
        {
            list.remove(index + 1);
            let second = list.remove(index + 1).text;
            let token = &mut list[index];
            token.text.push(' ');
            token.text.push_str(&second);
        }
        if first == "(" && index + 2 < list.len() && list[index + 1].text == "+" && third == ")" {
            list[index].text = "(+)".to_owned();
            list.remove(index + 1);
            list.remove(index + 1);
        }
        index += 1;
    }
}

/// Removes the line breaks around the only token of a pair of brackets.
fn trim_brackets(list: &mut GapList<Token>) {
    // Java's `trim` drops everything up to the space character.
    let blank = |t: &Token| t.text.chars().all(|c| c <= ' ');
    let mut index = list.len().saturating_sub(1);
    while index >= 4 {
        if index < list.len() {
            // Offset of the opening bracket, then of the token it takes in.
            let found = if list[index].text != ")" {
                None
            } else if list[index - 4].text == "("
                && blank(&list[index - 3])
                && blank(&list[index - 1])
            {
                Some((4, 2))
            } else if list[index - 3].text == "(" && blank(&list[index - 2]) {
                Some((3, 1))
            } else if list[index - 3].text == "(" && blank(&list[index - 1]) {
                Some((3, 2))
            } else {
                None
            };
            if let Some((open, inner)) = found {
                let text = [
                    list[index - open].text.as_str(),
                    &list[index - inner].text,
                    &list[index].text,
                ]
                .concat();
                list[index - open].text = text;
                for offset in 0..open {
                    list.remove(index - offset);
                }
            }
        }
        index -= 1;
    }
}

fn insert_spaces(
    list: &mut GapList<Token>,
    delimiters: &[String],
    is_function: &dyn Fn(&str) -> bool,
) {
    let embedded = |t: &Token| {
        matches!(
            t.text.as_str(),
            ":" | "." | ">" | "<" | "[" | "]" | "#" | "-" | "'" | "%" | "\"" | "`"
        )
    };
    let mut index = 1;
    while index < list.len() {
        let (previous, token) = (&list[index - 1], &list[index]);
        let (before, current) = (previous.text.as_str(), token.text.as_str());
        let apart = previous.kind != Kind::Space
            && token.kind != Kind::Space
            && before != "("
            && !current.starts_with('(')
            && before != ")"
            && current != ")"
            && current != ","
            && !delimiters.iter().any(|d| d == current)
            && !(is_function(before) && current == "(")
            && !(token.kind == Kind::Value && previous.kind == Kind::Name)
            && !(token.kind == Kind::Symbol && embedded(token))
            && !(previous.kind == Kind::Symbol && embedded(previous))
            && !(token.kind == Kind::Symbol && previous.kind == Kind::Symbol);
        if apart {
            // Possibly an exponent such as 5E+6.
            let exponent = current == "+"
                && before.len() > 1
                && before.starts_with(|c: char| c.is_numeric())
                && before.ends_with(['E', 'e']);
            if exponent {
                index += 1;
            } else {
                list.insert(index, Token::new(Kind::Space, " "));
            }
        }
        index += 1;
    }
}
