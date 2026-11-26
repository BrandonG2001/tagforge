//! Format-string / scripting engine.
//!
//! Mp3tag lets the user type "format strings" almost everywhere (converters,
//! columns, export templates, actions). A format string mixes:
//!
//! * literal text:                `Some text - `
//! * placeholders:                `%artist%`, `%_filename%`
//! * scripting functions:         `$upper(%album%)`, `$num(%track%,2)`
//! * quoting with single quotes:  `'50% off, (really)'` is taken literally
//! * escapes:                     `$$` -> `$`, `%%` -> `%`, `''` -> `'`
//!
//! RE notes: the function names below were confirmed as string literals in
//! Mp3tag.exe's `.rdata` section (e.g. "caps" @0x140945928,
//! "cutright" @0x140945a08, "cutleft" @0x140945a20, "left" @0x140945b30,
//! "right" @0x140945c10, "regexp" @0x140945c40, "replace" @0x140945c50,
//! "trim" @0x140945c80, "upper" @0x140945d20). Their behaviour is taken from
//! the observable semantics of Mp3tag, not from its code, so edge cases may
//! differ slightly.
//!
//! The engine works in two phases:
//! 1. [`parse`] turns the string into a small syntax tree ([`Node`]s).
//! 2. [`eval`] walks the tree, resolving placeholders through a callback.
//!    Keeping the resolver as a callback means the engine knows nothing about
//!    audio files and is easy to unit-test.

use regex::RegexBuilder;

/// One element of a parsed format string.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    /// Literal text copied to the output as-is.
    Text(String),
    /// A `%name%` placeholder (name stored without percent signs).
    Var(String),
    /// A `$name(arg1,arg2,...)` function call. Each argument is itself a
    /// sequence of nodes, so calls can be nested arbitrarily.
    Call { name: String, args: Vec<Vec<Node>> },
}

/// Signature of the placeholder lookup used during evaluation.
pub type Resolver<'a> = dyn Fn(&str) -> Option<String> + 'a;

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// A syntax error in a format string.
///
/// `thiserror`'s `#[derive(Error)]` writes the `std::error::Error` and
/// `Display` impls for us; each `#[error("...")]` is the message shown to the
/// user (fields are interpolated like an f-string in Python).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScriptError {
    /// A `%name` with no closing `%`.
    #[error("Unterminated placeholder starting at position {position}")]
    UnterminatedPlaceholder {
        /// Character index just after the opening `%`.
        position: usize,
    },
    /// A `$name(` call with no closing `)`.
    #[error("Missing ')' for function ${name}")]
    MissingParen {
        /// The function name, as written.
        name: String,
    },
}

/// Parse a format string into nodes.
///
/// # Errors
///
/// Returns a [`ScriptError`] on syntax problems (e.g. a missing closing
/// parenthesis).
pub fn parse(input: &str) -> Result<Vec<Node>, ScriptError> {
    let mut p = Parser {
        chars: input.chars().collect(),
        pos: 0,
    };
    let nodes = p.parse_sequence(false)?;
    // A stray ')' at top level is just literal text in Mp3tag, but our
    // sequence parser only stops on it inside arguments, so nothing to do.
    Ok(nodes)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    /// Parse nodes until end of input, or - when `in_args` is true - until
    /// an argument separator `,` or the closing `)` of a function call.
    fn parse_sequence(&mut self, in_args: bool) -> Result<Vec<Node>, ScriptError> {
        let mut nodes = Vec::new();
        // Literal characters are collected here and flushed as one Text node.
        let mut text = String::new();

        fn flush(text: &mut String, nodes: &mut Vec<Node>) {
            if !text.is_empty() {
                nodes.push(Node::Text(std::mem::take(text)));
            }
        }

        while let Some(c) = self.peek() {
            match c {
                // End of the current function argument.
                ',' | ')' if in_args => break,

                // %placeholder% (or %% -> literal percent sign)
                '%' => {
                    self.pos += 1;
                    let start = self.pos;
                    while self.peek().is_some_and(|ch| ch != '%') {
                        self.pos += 1;
                    }
                    if self.peek().is_none() {
                        return Err(ScriptError::UnterminatedPlaceholder { position: start });
                    }
                    let name: String = self.chars[start..self.pos].iter().collect();
                    self.pos += 1; // closing '%'
                    if name.is_empty() {
                        text.push('%');
                    } else {
                        flush(&mut text, &mut nodes);
                        nodes.push(Node::Var(name));
                    }
                }

                // $function(...) (or $$ -> literal dollar sign)
                '$' => {
                    if self.peek_at(1) == Some('$') {
                        text.push('$');
                        self.pos += 2;
                        continue;
                    }
                    self.pos += 1;
                    let start = self.pos;
                    while self
                        .peek()
                        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                    {
                        self.pos += 1;
                    }
                    let name: String = self.chars[start..self.pos].iter().collect();
                    if name.is_empty() || self.peek() != Some('(') {
                        // Not a function call: keep the text literally.
                        text.push('$');
                        text.push_str(&name);
                        continue;
                    }
                    self.pos += 1; // '('
                    let mut args = Vec::new();
                    loop {
                        let arg = self.parse_sequence(true)?;
                        args.push(arg);
                        match self.peek() {
                            Some(',') => self.pos += 1,
                            Some(')') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return Err(ScriptError::MissingParen { name }),
                        }
                    }
                    // `$f()` has no arguments rather than one empty argument.
                    if args.len() == 1 && args[0].is_empty() {
                        args.clear();
                    }
                    flush(&mut text, &mut nodes);
                    nodes.push(Node::Call {
                        name: name.to_ascii_lowercase(),
                        args,
                    });
                }

                // 'quoted literal' (or '' -> literal single quote)
                '\'' => {
                    if self.peek_at(1) == Some('\'') {
                        text.push('\'');
                        self.pos += 2;
                        continue;
                    }
                    self.pos += 1;
                    while let Some(ch) = self.peek() {
                        self.pos += 1;
                        if ch == '\'' {
                            break;
                        }
                        text.push(ch);
                    }
                }

                _ => {
                    text.push(c);
                    self.pos += 1;
                }
            }
        }
        flush(&mut text, &mut nodes);
        Ok(nodes)
    }
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

/// Convenience: parse + evaluate.
///
/// # Errors
///
/// Returns a [`ScriptError`] if `format` has a syntax error.
pub fn render(format: &str, resolve: &Resolver<'_>) -> Result<String, ScriptError> {
    Ok(eval(&parse(format)?, resolve))
}

/// Evaluate parsed nodes. Unknown placeholders evaluate to "".
pub fn eval(nodes: &[Node], resolve: &Resolver<'_>) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Var(name) => out.push_str(&resolve(name).unwrap_or_default()),
            Node::Call { name, args } => out.push_str(&call(name, args, resolve)),
        }
    }
    out
}

/// Mp3tag's notion of "true": a non-empty string that is not "0".
fn is_true(s: &str) -> bool {
    !s.is_empty() && s != "0"
}

/// Boolean results are encoded as "1" (true) and "" (false).
fn bool_str(b: bool) -> String {
    if b { "1".into() } else { String::new() }
}

/// Parse the leading integer of a string ("03/12" -> 3, "abc" -> 0).
/// Mp3tag's numeric functions behave this way, e.g. `$num(3/12,2)` -> `03`.
pub fn leading_int(s: &str) -> i64 {
    let s = s.trim();
    let mut end = 0;
    for (i, c) in s.char_indices() {
        if c.is_ascii_digit() || (i == 0 && c == '-') {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    s[..end].parse().unwrap_or(0)
}

/// "Mixed Case": first letter of each word upper-case, the rest lower-case.
/// `separators` lists extra characters (besides whitespace) that start a new
/// word. Used by `$caps()` and by the Case conversion action.
pub fn mixed_case(s: &str, separators: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut new_word = true;
    for c in s.chars() {
        if new_word {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        new_word = c.is_whitespace() || separators.contains(c);
    }
    out
}

/// Like [`mixed_case`] but leaves the rest of each word untouched (`$caps2`).
fn caps_first_only(s: &str, separators: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut new_word = true;
    for c in s.chars() {
        if new_word {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        new_word = c.is_whitespace() || separators.contains(c);
    }
    out
}

/// "Sentence case": only the very first letter upper-case.
pub fn sentence_case(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Characters that may not appear in Windows file names.
pub const INVALID_FILENAME_CHARS: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// Word separators used by `$caps()` in addition to whitespace.
const DEFAULT_CAPS_SEPARATORS: &str = "([{-/\"";

/// Execute one function call. Arguments are evaluated lazily so `$if`
/// only evaluates the branch it needs.
fn call(name: &str, args: &[Vec<Node>], resolve: &Resolver<'_>) -> String {
    // Evaluate argument `i` (missing arguments are "").
    let arg = |i: usize| -> String { args.get(i).map(|a| eval(a, resolve)).unwrap_or_default() };
    let int = |i: usize| -> i64 { leading_int(&arg(i)) };

    match name {
        // --- case ---------------------------------------------------------
        "upper" => arg(0).to_uppercase(),
        "lower" => arg(0).to_lowercase(),
        "caps" => mixed_case(&arg(0), DEFAULT_CAPS_SEPARATORS),
        "caps2" => caps_first_only(&arg(0), DEFAULT_CAPS_SEPARATORS),
        "caps3" => sentence_case(&arg(0)),

        // --- substrings (character based, not byte based!) ---------------
        "left" => arg(0).chars().take(int(1).max(0) as usize).collect(),
        "right" => {
            let s: Vec<char> = arg(0).chars().collect();
            let n = (int(1).max(0) as usize).min(s.len());
            s[s.len() - n..].iter().collect()
        }
        // $mid(x,start,n) - start is 1-based like in Mp3tag.
        "mid" => {
            let start = (int(1).max(1) - 1) as usize;
            arg(0)
                .chars()
                .skip(start)
                .take(int(2).max(0) as usize)
                .collect()
        }
        // $cutLeft(x,n) removes the first n characters.
        "cutleft" => arg(0).chars().skip(int(1).max(0) as usize).collect(),
        // $cutRight(x,n) removes the last n characters.
        "cutright" => {
            let s: Vec<char> = arg(0).chars().collect();
            let n = (int(1).max(0) as usize).min(s.len());
            s[..s.len() - n].iter().collect()
        }
        "len" => arg(0).chars().count().to_string(),
        "trim" => arg(0).trim().to_string(),
        // $strstr(x,y): 1-based position of y in x, 0 if not found.
        "strstr" => {
            let hay = arg(0);
            match hay.find(&arg(1)) {
                Some(byte) => (hay[..byte].chars().count() + 1).to_string(),
                None => "0".into(),
            }
        }
        "repeat" => arg(0).repeat(int(1).max(0) as usize),

        // --- numbers --------------------------------------------------------
        // $num(x,n): zero-pad the leading number of x to n digits.
        "num" => format!(
            "{:0width$}",
            leading_int(&arg(0)),
            width = int(1).max(0) as usize
        ),
        "add" => (int(0) + int(1)).to_string(),
        "sub" => (int(0) - int(1)).to_string(),
        "mul" => (int(0) * int(1)).to_string(),
        "div" => match int(1) {
            0 => String::new(),
            d => (int(0) / d).to_string(),
        },
        "mod" => match int(1) {
            0 => String::new(),
            d => (int(0) % d).to_string(),
        },

        // --- replacing ------------------------------------------------------
        // $replace(x,from1,to1,from2,to2,...)
        "replace" => {
            let mut s = arg(0);
            // Walk the (from, to) pairs; a trailing unpaired "from" replaces with "".
            let mut i = 1;
            while i < args.len() {
                let from = arg(i);
                let to = arg(i + 1);
                if !from.is_empty() {
                    s = s.replace(&from, &to);
                }
                i += 2;
            }
            s
        }
        // $regexp(x,expr,replacement[,ignorecase]) - `$1` style backrefs.
        "regexp" => {
            let input = arg(0);
            match RegexBuilder::new(&arg(1))
                .case_insensitive(is_true(&arg(3)))
                .build()
            {
                Ok(re) => re.replace_all(&input, arg(2).as_str()).into_owned(),
                Err(_) => input, // invalid pattern: leave text untouched
            }
        }
        // $validate(x,c): replace characters not allowed in file names.
        "validate" => {
            let repl = arg(1);
            arg(0)
                .chars()
                .map(|c| {
                    if INVALID_FILENAME_CHARS.contains(&c) {
                        repl.clone()
                    } else {
                        c.to_string()
                    }
                })
                .collect()
        }

        // --- conditions -----------------------------------------------------
        "if" => {
            if is_true(&arg(0)) {
                arg(1)
            } else {
                arg(2)
            }
        }
        // $if2(a,b): a if not empty, otherwise b.
        "if2" => {
            let a = arg(0);
            if a.is_empty() { arg(1) } else { a }
        }
        // $if3(a1,a2,...,else): first non-empty argument, else the last one.
        "if3" => {
            for i in 0..args.len().saturating_sub(1) {
                let v = arg(i);
                if !v.is_empty() {
                    return v;
                }
            }
            args.last().map(|a| eval(a, resolve)).unwrap_or_default()
        }
        "ifgreater" => {
            if int(0) > int(1) {
                arg(2)
            } else {
                arg(3)
            }
        }
        "eql" => bool_str(arg(0) == arg(1)),
        "neql" => bool_str(arg(0) != arg(1)),
        "greater" => bool_str(int(0) > int(1)),
        "not" => bool_str(!is_true(&arg(0))),
        "and" => bool_str((0..args.len()).all(|i| is_true(&arg(i)))),
        "or" => bool_str((0..args.len()).any(|i| is_true(&arg(i)))),

        // Unknown functions produce nothing, mirroring Mp3tag's lenient
        // behaviour for typos inside converters.
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Small resolver for tests: artist=Queen, title=bohemian rhapsody, track=3/12.
    fn r(name: &str) -> Option<String> {
        match name {
            "artist" => Some("Queen".into()),
            "title" => Some("bohemian rhapsody".into()),
            "track" => Some("3/12".into()),
            _ => None,
        }
    }

    fn run(f: &str) -> String {
        render(f, &r).unwrap()
    }

    #[test]
    fn placeholders_and_text() {
        assert_eq!(run("%artist% - %title%"), "Queen - bohemian rhapsody");
        assert_eq!(run("%unknown%x"), "x");
        assert_eq!(run("100%% sure"), "100% sure");
    }

    #[test]
    fn functions() {
        assert_eq!(run("$num(%track%,2)"), "03");
        assert_eq!(run("$caps(%title%)"), "Bohemian Rhapsody");
        assert_eq!(run("$upper($left(%artist%,2))"), "QU");
        assert_eq!(run("$right(%artist%,3)"), "een");
        assert_eq!(run("$cutLeft(%artist%,1)"), "ueen");
        assert_eq!(run("$cutRight(%artist%,1)"), "Quee");
        assert_eq!(run("$mid(%artist%,2,3)"), "uee");
        assert_eq!(run("$replace(%artist%,Q,K,ee,i)"), "Kuin");
        // Regex parentheses/commas must be 'quoted', exactly as in Mp3tag,
        // otherwise they would be read as function-call syntax.
        assert_eq!(
            run("$regexp(%title%,'(\\w+) (\\w+)',$2 $1)"),
            "rhapsody bohemian"
        );
        assert_eq!(run("$len(%artist%)"), "5");
    }

    #[test]
    fn conditions() {
        assert_eq!(run("$if(%artist%,yes,no)"), "yes");
        assert_eq!(run("$if(%missing%,yes,no)"), "no");
        assert_eq!(run("$if2(%missing%,fallback)"), "fallback");
        assert_eq!(run("$if($eql(%artist%,Queen),1,0)"), "1");
    }

    #[test]
    fn quoting_and_escapes() {
        assert_eq!(run("'%artist%, (x)'"), "%artist%, (x)");
        assert_eq!(run("it''s $$5"), "it's $5");
        // Commas outside function calls are plain text.
        assert_eq!(run("a, b"), "a, b");
    }

    #[test]
    fn syntax_errors() {
        assert_eq!(
            parse("$upper(%artist%"),
            Err(ScriptError::MissingParen {
                name: "upper".into()
            })
        );
        assert_eq!(
            parse("%artist"),
            Err(ScriptError::UnterminatedPlaceholder { position: 1 })
        );
    }
}
