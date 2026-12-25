use crate::diag::Diagnostic;
use crate::span::{FileId, LineIndex, Span};
use crate::token::{Token, TokenKind};

pub struct LexResult {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn lex(file: FileId, src: &str) -> LexResult {
    let mut lexer = Lexer::new(file, src);
    lexer.lex_all();
    LexResult {
        tokens: lexer.tokens,
        diagnostics: lexer.diagnostics,
    }
}

struct InterpFrame {
    paren_depth: usize,
}

struct Lexer<'a> {
    file: FileId,
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line_index: LineIndex,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
    interp_stack: Vec<InterpFrame>,
}

impl<'a> Lexer<'a> {
    fn new(file: FileId, src: &'a str) -> Self {
        Self {
            file,
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line_index: LineIndex::new(src),
            tokens: Vec::new(),
            diagnostics: Vec::new(),
            interp_stack: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn push_token(
        &mut self,
        kind: TokenKind,
        start: usize,
        end: usize,
        preceded_by_newline: bool,
        preceded_by_space: bool,
    ) {
        let lc = self.line_index.line_col(start as u32);
        self.tokens.push(Token {
            kind,
            span: Span::new(self.file, start as u32, end as u32),
            line: lc.line,
            col: lc.col,
            preceded_by_newline,
            preceded_by_space,
        });
    }

    fn lex_all(&mut self) {
        loop {
            let (preceded_by_newline, preceded_by_space) = self.skip_trivia();
            let start = self.pos;

            let Some(b) = self.peek() else {
                self.push_token(
                    TokenKind::Eof,
                    start,
                    start,
                    preceded_by_newline,
                    preceded_by_space,
                );
                break;
            };

            // Check if closing `)` ends an active string interpolation `$(...)`
            if b == b')' {
                if let Some(frame) = self.interp_stack.last_mut() {
                    if frame.paren_depth == 0 {
                        self.pos += 1;
                        self.interp_stack.pop();
                        self.lex_string_segment(start, false, preceded_by_newline, preceded_by_space);
                        continue;
                    } else {
                        frame.paren_depth -= 1;
                    }
                }
            } else if b == b'(' {
                if let Some(frame) = self.interp_stack.last_mut() {
                    frame.paren_depth += 1;
                }
            }

            // Doc comment `///` (not `////`)
            if b == b'/' && self.peek_at(1) == Some(b'/') && self.peek_at(2) == Some(b'/')
                && self.peek_at(3) != Some(b'/')
            {
                self.pos += 3;
                if self.peek() == Some(b' ') {
                    self.pos += 1;
                }
                let text_start = self.pos;
                while let Some(c) = self.peek() {
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                    self.pos += 1;
                }
                let text = self.src[text_start..self.pos].to_string();
                self.push_token(
                    TokenKind::DocComment(text),
                    start,
                    self.pos,
                    preceded_by_newline,
                    preceded_by_space,
                );
                continue;
            }

            // String literal
            if b == b'"' {
                self.pos += 1;
                self.lex_string_segment(start, true, preceded_by_newline, preceded_by_space);
                continue;
            }

            // Number literal
            if b.is_ascii_digit() {
                self.lex_number(start, preceded_by_newline, preceded_by_space);
                continue;
            }

            // Atom `$name`
            if b == b'$' {
                self.pos += 1;
                let name_start = self.pos;
                if self.peek().is_some_and(|c| c.is_ascii_alphabetic() || c == b'_') {
                    while self
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        self.pos += 1;
                    }
                    let name = self.src[name_start..self.pos].to_string();
                    self.push_token(
                        TokenKind::Atom(name),
                        start,
                        self.pos,
                        preceded_by_newline,
                        preceded_by_space,
                    );
                } else {
                    self.diagnostics.push(Diagnostic::error(
                        "$invalidAtom",
                        "expected an atom name after `$`",
                        Span::new(self.file, start as u32, self.pos as u32),
                    ));
                }
                continue;
            }

            // Type variable `'Name`
            if b == b'\'' {
                self.pos += 1;
                let name_start = self.pos;
                if self.peek().is_some_and(|c| c.is_ascii_uppercase()) {
                    while self
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        self.pos += 1;
                    }
                    let name = self.src[name_start..self.pos].to_string();
                    self.push_token(
                        TokenKind::TypeVar(name),
                        start,
                        self.pos,
                        preceded_by_newline,
                        preceded_by_space,
                    );
                } else {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "$invalidTypeVar",
                            "expected an uppercase type variable name after `'` (e.g. `'T`)",
                            Span::new(self.file, start as u32, self.pos as u32),
                        )
                        .with_help("atoms use `$name`; `'Name` is only for generic type variables"),
                    );
                }
                continue;
            }

            // Identifiers, keywords, constructors, wildcard `_`
            if b.is_ascii_alphabetic() || b == b'_' {
                while self
                    .peek()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
                {
                    self.pos += 1;
                }
                let text = &self.src[start..self.pos];
                let kind = match text {
                    "_" => TokenKind::Underscore,
                    "case" => TokenKind::Case,
                    "of" => TokenKind::Of,
                    "with" => TokenKind::With,
                    "if" => TokenKind::If,
                    "then" => TokenKind::Then,
                    "else" => TokenKind::Else,
                    "is" => TokenKind::Is,
                    "for" => TokenKind::For,
                    "in" => TokenKind::In,
                    "use" => TokenKind::Use,
                    "import" => TokenKind::Import,
                    "implicit" => TokenKind::Implicit,
                    "deriving" => TokenKind::Deriving,
                    "except" => TokenKind::Except,
                    "as" => TokenKind::As,
                    "and" => TokenKind::And,
                    "or" => TokenKind::Or,
                    "not" => TokenKind::Not,
                    "todo" => TokenKind::Todo,
                    _ if b.is_ascii_uppercase() => TokenKind::UpperIdent(text.to_string()),
                    _ => TokenKind::Ident(text.to_string()),
                };
                self.push_token(kind, start, self.pos, preceded_by_newline, preceded_by_space);
                continue;
            }

            // Reserved backtick (future code quotes)
            if b == b'`' {
                self.pos += 1;
                self.diagnostics.push(
                    Diagnostic::error(
                        "$reservedToken",
                        "backtick is reserved for future code quotes",
                        Span::new(self.file, start as u32, self.pos as u32),
                    ),
                );
                continue;
            }

            // Operators & punctuation (longest match)
            let kind = match (b, self.peek_at(1), self.peek_at(2)) {
                (b':', Some(b':'), Some(b'=')) => {
                    self.pos += 3;
                    TokenKind::ColonColonEq
                }
                (b'.', Some(b'.'), Some(b'=')) => {
                    self.pos += 3;
                    TokenKind::DotDotEq
                }
                (b'.', Some(b'.'), Some(b'<')) => {
                    self.pos += 3;
                    TokenKind::DotDotLt
                }
                (b':', Some(b':'), _) => {
                    self.pos += 2;
                    TokenKind::ColonColon
                }
                (b':', Some(b'='), _) => {
                    self.pos += 2;
                    TokenKind::ColonEq
                }
                (b'?', Some(b':'), _) => {
                    self.pos += 2;
                    TokenKind::QuestionColon
                }
                (b':', Some(b'>'), _) => {
                    self.pos += 2;
                    TokenKind::ColonGt
                }
                (b'-', Some(b'>'), _) => {
                    self.pos += 2;
                    TokenKind::Arrow
                }
                (b'=', Some(b'>'), _) => {
                    self.pos += 2;
                    TokenKind::FatArrow
                }
                (b'.', Some(b'.'), _) => {
                    self.pos += 2;
                    TokenKind::DotDot
                }
                (b'.', Some(b'{'), _) => {
                    self.pos += 2;
                    TokenKind::DotLBrace
                }
                (b'.', Some(b'@'), _) => {
                    self.pos += 2;
                    TokenKind::DotAt
                }
                (b'?', Some(b'!'), _) => {
                    self.pos += 2;
                    TokenKind::QuestionBang
                }
                (b'!', Some(b'!'), _) => {
                    self.pos += 2;
                    TokenKind::BangBang
                }
                (b'?', Some(b'?'), _) => {
                    self.pos += 2;
                    TokenKind::QuestionQuestion
                }
                (b'|', Some(b'>'), _) => {
                    self.pos += 2;
                    TokenKind::PipeGt
                }
                (b'<', Some(b'|'), _) => {
                    self.pos += 2;
                    TokenKind::LtPipe
                }
                (b'>', Some(b'>'), _) => {
                    self.pos += 2;
                    TokenKind::GtGt
                }
                (b'<', Some(b'<'), _) => {
                    self.pos += 2;
                    TokenKind::LtLt
                }
                (b'<', Some(b'>'), _) => {
                    self.pos += 2;
                    TokenKind::Concat
                }
                (b'=', Some(b'='), _) => {
                    self.pos += 2;
                    TokenKind::EqEq
                }
                (b'!', Some(b'='), _) => {
                    self.pos += 2;
                    TokenKind::BangEq
                }
                (b'<', Some(b'='), _) => {
                    self.pos += 2;
                    TokenKind::LtEq
                }
                (b'>', Some(b'='), _) => {
                    self.pos += 2;
                    TokenKind::GtEq
                }
                (b'=', _, _) => {
                    self.pos += 1;
                    TokenKind::Eq
                }
                (b':', _, _) => {
                    self.pos += 1;
                    TokenKind::Colon
                }
                (b'\\', _, _) => {
                    self.pos += 1;
                    TokenKind::Backslash
                }
                (b'|', _, _) => {
                    self.pos += 1;
                    TokenKind::Pipe
                }
                (b'&', _, _) => {
                    self.pos += 1;
                    TokenKind::Amp
                }
                (b'.', _, _) => {
                    self.pos += 1;
                    TokenKind::Dot
                }
                (b'@', _, _) => {
                    self.pos += 1;
                    TokenKind::At
                }
                (b'?', _, _) => {
                    self.pos += 1;
                    TokenKind::Question
                }
                (b'+', _, _) => {
                    self.pos += 1;
                    TokenKind::Plus
                }
                (b'-', _, _) => {
                    self.pos += 1;
                    TokenKind::Minus
                }
                (b'*', _, _) => {
                    self.pos += 1;
                    TokenKind::Star
                }
                (b'/', _, _) => {
                    self.pos += 1;
                    TokenKind::Slash
                }
                (b'%', _, _) => {
                    self.pos += 1;
                    TokenKind::Percent
                }
                (b'<', _, _) => {
                    self.pos += 1;
                    TokenKind::Lt
                }
                (b'>', _, _) => {
                    self.pos += 1;
                    TokenKind::Gt
                }
                (b';', _, _) => {
                    self.pos += 1;
                    TokenKind::Semi
                }
                (b',', _, _) => {
                    self.pos += 1;
                    TokenKind::Comma
                }
                (b'(', _, _) => {
                    self.pos += 1;
                    TokenKind::LParen
                }
                (b')', _, _) => {
                    self.pos += 1;
                    TokenKind::RParen
                }
                (b'{', _, _) => {
                    self.pos += 1;
                    TokenKind::LBrace
                }
                (b'}', _, _) => {
                    self.pos += 1;
                    TokenKind::RBrace
                }
                (b'[', _, _) => {
                    self.pos += 1;
                    TokenKind::LBracket
                }
                (b']', _, _) => {
                    self.pos += 1;
                    TokenKind::RBracket
                }
                _ => {
                    // Advance by one full UTF-8 character
                    let ch = self.src[self.pos..].chars().next().unwrap();
                    self.pos += ch.len_utf8();
                    self.diagnostics.push(Diagnostic::error(
                        "$unexpectedCharacter",
                        format!("unexpected character `{ch}`"),
                        Span::new(self.file, start as u32, self.pos as u32),
                    ));
                    continue;
                }
            };
            self.push_token(kind, start, self.pos, preceded_by_newline, preceded_by_space);
        }
    }

    fn skip_trivia(&mut self) -> (bool, bool) {
        let mut saw_newline = false;
        let mut saw_space = false;

        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r') => {
                    saw_space = true;
                    self.pos += 1;
                }
                Some(b'\n') => {
                    saw_newline = true;
                    saw_space = true;
                    self.pos += 1;
                }
                // Regular line comment `//` (not doc comment `///` followed by non-`/`)
                Some(b'/')
                    if self.peek_at(1) == Some(b'/')
                        && !(self.peek_at(2) == Some(b'/') && self.peek_at(3) != Some(b'/')) =>
                {
                    saw_space = true;
                    self.pos += 2;
                    while let Some(c) = self.peek() {
                        if c == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                // Nestable block comment `/* ... */`
                Some(b'/') if self.peek_at(1) == Some(b'*') => {
                    saw_space = true;
                    let comment_start = self.pos;
                    self.pos += 2;
                    let mut depth = 1usize;
                    while depth > 0 {
                        match (self.peek(), self.peek_at(1)) {
                            (Some(b'/'), Some(b'*')) => {
                                depth += 1;
                                self.pos += 2;
                            }
                            (Some(b'*'), Some(b'/')) => {
                                depth -= 1;
                                self.pos += 2;
                            }
                            (Some(b'\n'), _) => {
                                saw_newline = true;
                                self.pos += 1;
                            }
                            (Some(_), _) => {
                                self.pos += 1;
                            }
                            (None, _) => {
                                self.diagnostics.push(Diagnostic::error(
                                    "$unterminatedComment",
                                    "unterminated block comment",
                                    Span::new(self.file, comment_start as u32, self.pos as u32),
                                ));
                                break;
                            }
                        }
                    }
                }
                _ => break,
            }
        }
        (saw_newline, saw_space)
    }

    fn lex_string_segment(
        &mut self,
        token_start: usize,
        is_start: bool,
        preceded_by_newline: bool,
        preceded_by_space: bool,
    ) {
        let mut buf = String::new();
        loop {
            let Some(b) = self.peek() else {
                self.diagnostics.push(Diagnostic::error(
                    "$unterminatedString",
                    "unterminated string literal",
                    Span::new(self.file, token_start as u32, self.pos as u32),
                ));
                let kind = if is_start {
                    TokenKind::String(buf)
                } else {
                    TokenKind::StrEnd(buf)
                };
                self.push_token(kind, token_start, self.pos, preceded_by_newline, preceded_by_space);
                return;
            };

            match b {
                b'"' => {
                    self.pos += 1;
                    let kind = if is_start {
                        TokenKind::String(buf)
                    } else {
                        TokenKind::StrEnd(buf)
                    };
                    self.push_token(
                        kind,
                        token_start,
                        self.pos,
                        preceded_by_newline,
                        preceded_by_space,
                    );
                    return;
                }
                b'$' if self.peek_at(1) == Some(b'(') => {
                    self.pos += 2;
                    self.interp_stack.push(InterpFrame { paren_depth: 0 });
                    let kind = if is_start {
                        TokenKind::StrStart(buf)
                    } else {
                        TokenKind::StrMid(buf)
                    };
                    self.push_token(
                        kind,
                        token_start,
                        self.pos,
                        preceded_by_newline,
                        preceded_by_space,
                    );
                    return;
                }
                b'\\' => {
                    let esc_start = self.pos;
                    self.pos += 1;
                    match self.bump() {
                        Some(b'n') => buf.push('\n'),
                        Some(b't') => buf.push('\t'),
                        Some(b'r') => buf.push('\r'),
                        Some(b'\\') => buf.push('\\'),
                        Some(b'"') => buf.push('"'),
                        Some(b'$') => buf.push('$'),
                        Some(other) => {
                            let ch = other as char;
                            self.diagnostics.push(Diagnostic::error(
                                "$invalidEscape",
                                format!("unknown escape sequence `\\{ch}`"),
                                Span::new(self.file, esc_start as u32, self.pos as u32),
                            ));
                            buf.push(ch);
                        }
                        None => {}
                    }
                }
                _ => {
                    let ch = self.src[self.pos..].chars().next().unwrap();
                    buf.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn lex_number(&mut self, start: usize, preceded_by_newline: bool, preceded_by_space: bool) {
        // Radix prefixes: 0x, 0b, 0o
        if self.peek() == Some(b'0') {
            if let Some(radix) = match self.peek_at(1) {
                Some(b'x' | b'X') => Some(16),
                Some(b'b' | b'B') => Some(2),
                Some(b'o' | b'O') => Some(8),
                _ => None,
            } {
                self.pos += 2;
                let digits_start = self.pos;
                while self
                    .peek()
                    .is_some_and(|c| c.is_ascii_hexdigit() || c == b'_')
                {
                    self.pos += 1;
                }
                let cleaned: String = self.src[digits_start..self.pos]
                    .chars()
                    .filter(|&c| c != '_')
                    .collect();
                match int(&cleaned, radix) {
                    Some(n) => self.push_token(
                        TokenKind::Int(n),
                        start,
                        self.pos,
                        preceded_by_newline,
                        preceded_by_space,
                    ),
                    None => {
                        self.diagnostics.push(Diagnostic::error(
                            "$invalidNumber",
                            format!("invalid integer literal `{}`", &self.src[start..self.pos]),
                            Span::new(self.file, start as u32, self.pos as u32),
                        ));
                        self.push_token(
                            TokenKind::Int(0),
                            start,
                            self.pos,
                            preceded_by_newline,
                            preceded_by_space,
                        );
                    }
                }
                return;
            }
        }

        // Decimal integer or float (digits required on BOTH sides of `.`)
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_digit() || c == b'_')
        {
            self.pos += 1;
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            self.pos += 1;
            while self
                .peek()
                .is_some_and(|c| c.is_ascii_digit() || c == b'_')
            {
                self.pos += 1;
            }
        }
        if self.peek().is_some_and(|c| c == b'e' || c == b'E') {
            is_float = true;
            self.pos += 1;
            if self.peek().is_some_and(|c| c == b'+' || c == b'-') {
                self.pos += 1;
            }
            while self
                .peek()
                .is_some_and(|c| c.is_ascii_digit() || c == b'_')
            {
                self.pos += 1;
            }
        }

        let cleaned: String = self.src[start..self.pos]
            .chars()
            .filter(|&c| c != '_')
            .collect();

        if is_float {
            match cleaned.parse::<f64>() {
                Ok(x) => self.push_token(
                    TokenKind::Float(x),
                    start,
                    self.pos,
                    preceded_by_newline,
                    preceded_by_space,
                ),
                Err(_) => {
                    self.diagnostics.push(Diagnostic::error(
                        "$invalidNumber",
                        format!("invalid float literal `{}`", &self.src[start..self.pos]),
                        Span::new(self.file, start as u32, self.pos as u32),
                    ));
                    self.push_token(
                        TokenKind::Float(0.0),
                        start,
                        self.pos,
                        preceded_by_newline,
                        preceded_by_space,
                    );
                }
            }
        } else {
            match int(&cleaned, 10) {
                Some(n) => self.push_token(
                    TokenKind::Int(n),
                    start,
                    self.pos,
                    preceded_by_newline,
                    preceded_by_space,
                ),
                None => {
                    self.diagnostics.push(Diagnostic::error(
                        "$invalidNumber",
                        format!(
                            "integer literal `{}` out of 64-bit signed range",
                            &self.src[start..self.pos]
                        ),
                        Span::new(self.file, start as u32, self.pos as u32),
                    ));
                    self.push_token(
                        TokenKind::Int(0),
                        start,
                        self.pos,
                        preceded_by_newline,
                        preceded_by_space,
                    );
                }
            }
        }
    }
}

/// The value of some digits. One more than the largest `Int` is `i64::MIN`, for a `-` before it:
/// the parser reports it anywhere else.
fn int(digits: &str, radix: u32) -> Option<i64> {
    let n = u64::from_str_radix(digits, radix).ok()?;
    i64::try_from(n).ok().or((n == 1 << 63).then_some(i64::MIN))
}
