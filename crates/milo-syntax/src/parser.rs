use crate::ast::*;
use crate::diag::Diagnostic;
use crate::lexer::lex;
use crate::names::{Names, DERIVE};
use crate::span::{FileId, Span};
use crate::token::{Token, TokenKind};

pub struct ParseResult {
    pub file: File,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse(file_id: FileId, src: &str) -> ParseResult {
    let lexed = lex(file_id, src);
    let mut parser = Parser::new(src, lexed.tokens, lexed.diagnostics);
    let file = parser.parse_file();
    ParseResult {
        file,
        diagnostics: parser.diagnostics,
    }
}

struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    diagnostics: Vec<Diagnostic>,
    /// Active layout boundary column for top-level / `{ ... }` members.
    /// When `Some(col)`, a token preceded by a newline at column `<= col` ends
    /// the current expression / item instead of continuing it.
    layout_stack: Vec<Option<u32>>,
    /// The implicits that `deriving` stands for, to add after the type.
    derived: Vec<Item>,
    /// The token of a smallest `Int` that has its `-`.
    negated: Option<usize>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, tokens: Vec<Token>, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            src,
            tokens,
            pos: 0,
            diagnostics,
            layout_stack: Vec::new(),
            derived: Vec::new(),
            negated: None,
        }
    }

    fn cur(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn peek(&self) -> &TokenKind {
        &self.cur().kind
    }

    fn peek_at(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos + offset)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    fn bump(&mut self) -> Token {
        let tok = self.cur().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn at(&self, kind: &TokenKind) -> bool {
        self.peek() == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> Option<Token> {
        if self.at(kind) {
            Some(self.bump())
        } else {
            None
        }
    }

    fn expect(&mut self, kind: &TokenKind) -> Option<Token> {
        if self.at(kind) {
            Some(self.bump())
        } else {
            let cur = self.cur().clone();
            self.error(
                "$syntaxError",
                format!("expected {kind}, found {}", cur.kind),
                cur.span,
            );
            None
        }
    }

    fn error(&mut self, code: &str, msg: impl Into<String>, span: Span) {
        self.diagnostics.push(Diagnostic::error(code, msg, span));
    }

    fn layout_col(&self) -> Option<u32> {
        self.layout_stack.last().copied().flatten()
    }

    /// True if the current token starts a new sibling item under the active layout.
    fn at_layout_break(&self) -> bool {
        if let Some(base_col) = self.layout_col() {
            let tok = self.cur();
            if tok.preceded_by_newline && tok.col <= base_col {
                return true;
            }
        }
        false
    }

    fn with_layout<T>(&mut self, col: Option<u32>, f: impl FnOnce(&mut Self) -> T) -> T {
        self.layout_stack.push(col);
        let res = f(self);
        self.layout_stack.pop();
        res
    }

    // ---- File -----------------------------------------------------------------

    /// Every path after an `import` or a `use`.
    fn imports(&self) -> Vec<(String, Span)> {
        let before = |i: usize| i.checked_sub(1).map(|i| &self.tokens[i].kind);
        let mut found = Vec::new();
        for (i, tok) in self.tokens.iter().enumerate() {
            let TokenKind::String(path) = &tok.kind else { continue };
            let is_path = match before(i) {
                Some(TokenKind::Import | TokenKind::Use) => true,
                Some(TokenKind::Implicit) => before(i - 1) == Some(&TokenKind::Use),
                _ => false,
            };
            if is_path {
                found.push((path.clone(), tok.span));
            }
        }
        found
    }

    /// Every `list` after `std.` or in `use std { … }`, or all there are after a `use std` that may
    /// bring them in. Another thing called `std` only makes this find too much.
    fn std(&self) -> Vec<String> {
        let kind = |i: usize| self.tokens.get(i).map(|t| &t.kind);
        let mut found: Vec<String> = Vec::new();
        for i in 0..self.tokens.len() {
            let is_std = matches!(kind(i), Some(TokenKind::Ident(name)) if name == "std");
            let before = i.checked_sub(1).and_then(kind);
            if !is_std || before == Some(&TokenKind::Dot) {
                continue;
            }
            match (kind(i + 1), kind(i + 2)) {
                (Some(TokenKind::Dot), Some(TokenKind::Ident(name))) => found.push(name.clone()),
                (Some(TokenKind::LBrace), _) if before == Some(&TokenKind::Use) => {
                    let picked = (i + 2..).map_while(kind).take_while(|k| **k != TokenKind::RBrace);
                    found.extend(picked.filter_map(|k| if let TokenKind::Ident(name) = k { Some(name.clone()) } else { None }));
                }
                _ if matches!(before, Some(TokenKind::Use | TokenKind::Implicit)) => found.extend(crate::std_modules().map(str::to_string)),
                _ => {}
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    fn parse_file(&mut self) -> File {
        let start = self.cur().span;
        let mut module_attrs = Vec::new();
        let mut items = Vec::new();

        // Parse leading `@module.*` attributes and doc comments before them
        loop {
            if self.is_module_attr() {
                let attr = self.parse_attr();
                module_attrs.push(attr);
                self.eat(&TokenKind::Semi);
                continue;
            }
            // Doc comments directly above `@module.*` attach to the module
            if matches!(self.peek(), TokenKind::DocComment(_)) && self.doc_followed_by_module_attr()
            {
                let doc = self.parse_attr();
                module_attrs.push(doc);
                continue;
            }
            break;
        }

        let base_col = if self.at(&TokenKind::Eof) {
            1
        } else {
            self.cur().col
        };

        self.with_layout(Some(base_col), |p| {
            while !p.at(&TokenKind::Eof) {
                while p.eat(&TokenKind::Semi).is_some() {}
                if p.at(&TokenKind::Eof) {
                    break;
                }
                if p.is_module_attr() {
                    let attr = p.parse_attr();
                    module_attrs.push(attr);
                    continue;
                }
                let before = p.pos;
                if let Some(item) = p.parse_item() {
                    items.push(item);
                    items.append(&mut p.derived);
                }
                if p.pos == before {
                    let bad = p.bump();
                    p.error(
                        "$syntaxError",
                        format!("unexpected {} at top level", bad.kind),
                        bad.span,
                    );
                }
                p.eat(&TokenKind::Semi);
            }
        });

        let end = self.cur().span;
        File {
            module_attrs,
            items,
            hides_types: false,
            names_sequence: false,
            names_try: false,
            imports: self.imports(),
            std: self.std(),
            names: Names::default(),
            derived: Vec::new(),
            span: start.merge(end),
        }
    }

    fn is_module_attr(&self) -> bool {
        matches!(self.peek(), TokenKind::At)
            && matches!(self.peek_at(1), TokenKind::Ident(s) if s == "module")
            && matches!(self.peek_at(2), TokenKind::Dot)
    }

    fn doc_followed_by_module_attr(&self) -> bool {
        let mut i = 0;
        while matches!(self.peek_at(i), TokenKind::DocComment(_)) {
            i += 1;
        }
        matches!(self.peek_at(i), TokenKind::At)
            && matches!(self.peek_at(i + 1), TokenKind::Ident(s) if s == "module")
            && matches!(self.peek_at(i + 2), TokenKind::Dot)
    }

    // ---- Attributes -----------------------------------------------------------

    fn parse_attrs(&mut self) -> Vec<Attr> {
        let mut attrs = Vec::new();
        while matches!(self.peek(), TokenKind::At | TokenKind::DocComment(_)) {
            if self.is_module_attr() {
                break;
            }
            attrs.push(self.parse_attr());
        }
        attrs
    }

    fn parse_attr(&mut self) -> Attr {
        if let TokenKind::DocComment(text) = self.peek().clone() {
            let tok = self.bump();
            return Attr {
                path: vec![Ident {
                    name: "doc".into(),
                    span: tok.span,
                }],
                value: Some(Expr {
                    kind: ExprKind::String(vec![StrPart::Text(text)]),
                    span: tok.span,
                }),
                ty: None,
                is_doc_comment: true,
                span: tok.span,
            };
        }

        let at_tok = self.bump(); // `@`
        let mut path = Vec::new();
        if let Some(id) = self.parse_attr_ident() {
            path.push(id);
            while self.eat(&TokenKind::Dot).is_some() {
                if let Some(seg) = self.parse_attr_ident() {
                    path.push(seg);
                } else {
                    break;
                }
            }
        } else {
            let cur = self.cur().clone();
            self.error(
                "$syntaxError",
                format!("expected attribute name after `@`, found {}", cur.kind),
                cur.span,
            );
        }

        let is_type = matches!(&path[..], [id] if id.name == "expect_type");
        let (mut value, mut ty) = (None, None);
        if let Some(eq) = self.eat(&TokenKind::Eq) {
            // Respect the attribute's column so `@module.doc = "..."` never swallows the next line!
            let col = self.layout_col().unwrap_or(at_tok.col);
            self.with_layout(Some(col), |p| {
                let errors = p.diagnostics.len();
                if is_type && (p.at_layout_break() || p.at(&TokenKind::Eof)) {
                    p.error("$syntaxError", "expected a type after `=`".to_string(), eq.span);
                } else if is_type {
                    ty = Some(p.parse_type());
                } else {
                    value = Some(p.parse_expr());
                }
                // One mistake, one error: what follows it on the line is not a declaration.
                if p.diagnostics.len() > errors {
                    while !p.at_layout_break() && !p.at(&TokenKind::Eof) && !p.at(&TokenKind::Semi) {
                        p.bump();
                    }
                }
            });
        }

        let end = value
            .as_ref()
            .map(|e| e.span)
            .or(ty.as_ref().map(|t| t.span))
            .or_else(|| path.last().map(|id| id.span))
            .unwrap_or(at_tok.span);

        Attr {
            path,
            value,
            ty,
            is_doc_comment: false,
            span: at_tok.span.merge(end),
        }
    }

    // ---- Items ----------------------------------------------------------------

    fn parse_item(&mut self) -> Option<Item> {
        let attrs = self.parse_attrs();
        let start = attrs
            .first()
            .map(|a| a.span)
            .unwrap_or_else(|| self.cur().span);

        // `use ...`
        if self.at(&TokenKind::Use) {
            let use_stmt = self.parse_use();
            let span = start.merge(use_stmt.span);
            return Some(Item {
                attrs,
                kind: ItemKind::Use(use_stmt),
                span,
            });
        }

        // `implicit ...`
        if self.at(&TokenKind::Implicit) {
            return Some(self.parse_implicit_item(attrs, start));
        }

        // `module := ...` | `module: S = ...` | `module :> S = ...`
        if matches!(self.peek(), TokenKind::Ident(s) if s == "module")
            && matches!(
                self.peek_at(1),
                TokenKind::ColonEq | TokenKind::Colon | TokenKind::ColonGt
            )
        {
            self.bump(); // `module`
            let (op, ascription) = self.parse_def_op_and_ascription();
            let value = self.parse_expr();
            let span = start.merge(value.span);
            return Some(Item {
                attrs,
                kind: ItemKind::ModuleDef {
                    op,
                    ascription,
                    value,
                },
                span,
            });
        }

        // Uppercase item: `Type :: ...`, `Type ::= ...`, `CtorHead`, or `Type: Kind` (`@builtin Program: Type`).
        // Distinguish from constructor destructuring `Point x y := ...` via `scan_pat_then_def_op`.
        if matches!(self.peek(), TokenKind::UpperIdent(_)) && !self.scan_pat_then_def_op() {
            return Some(self.parse_upper_item(attrs, start));
        }

        // Operator function definition: `(*) .{...} (a: 'A) (b: 'B) -> S.R = ...`
        if self.is_op_def_start() {
            return Some(self.parse_op_def(attrs, start));
        }

        // Destructuring binding: `(a, b) := ...`, `{ x; y } := ...`, `_ := ...`, `.Polar r _ := ...`, `Point x y := ...`, `[x, ..xs] := ...`
        if matches!(
            self.peek(),
            TokenKind::LParen
                | TokenKind::LBrace
                | TokenKind::LBracket
                | TokenKind::Underscore
                | TokenKind::Dot
                | TokenKind::UpperIdent(_)
        ) {
            let pat = self.parse_pat();
            let ((op, op_span), ret) = if self.at(&TokenKind::Colon) {
                self.bump();
                let ty = self.parse_type();
                let op = self.parse_def_eq_or_infer();
                (op, Some((AscribeKind::Transparent, ty)))
            } else {
                (self.parse_def_eq_or_infer(), None)
            };
            let body = self.parse_expr();
            let span = start.merge(body.span);
            return Some(Item {
                attrs,
                kind: ItemKind::Def(Def {
                    lhs: DefLhs::Pat(pat),
                    implicits: Vec::new(),
                    params: Vec::new(),
                    ret,
                    op,
                    op_span,
                    body,
                }),
                span,
            });
        }

        // Regular identifier: declaration `name: Type` or definition `name ... := / = expr`
        if matches!(self.peek(), TokenKind::Ident(_)) {
            return Some(self.parse_ident_item(attrs, start));
        }

        if !attrs.is_empty() {
            let cur = self.cur().clone();
            self.error(
                "$syntaxError",
                format!("expected a declaration after attribute, found {}", cur.kind),
                cur.span,
            );
        }
        None
    }

    fn parse_use(&mut self) -> UseStmt {
        let start = self.bump().span; // `use`
        let implicit_only = self.eat(&TokenKind::Implicit).is_some();

        let target = if let TokenKind::String(s) = self.peek().clone() {
            let tok = self.bump();
            UseTarget::FilePath(s, tok.span)
        } else {
            let mut path = Vec::new();
            if let Some(first) = self.parse_any_ident() {
                path.push(first);
                while self.at(&TokenKind::Dot) && !matches!(self.peek_at(1), TokenKind::Star) {
                    self.bump();
                    if let Some(seg) = self.parse_any_ident() {
                        path.push(seg);
                    } else {
                        break;
                    }
                }
            }
            UseTarget::Path(path)
        };

        let clause = if self.at(&TokenKind::Dot) && matches!(self.peek_at(1), TokenKind::Star) {
            self.bump();
            self.bump();
            let mut except = Vec::new();
            if self.at(&TokenKind::Except) && self.peek_at(1) == &TokenKind::LBrace {
                self.bump(); // `except`
                self.bump(); // `{`
                self.with_layout(None, |p| {
                    while !p.at(&TokenKind::RBrace) && !p.at(&TokenKind::Eof) {
                        if let Some(id) = p.parse_any_ident() {
                            except.push(id);
                        } else {
                            p.bump();
                        }
                        if p.eat(&TokenKind::Comma).is_none() && p.eat(&TokenKind::Semi).is_none() {
                            break;
                        }
                    }
                });
                self.expect(&TokenKind::RBrace);
            }
            UseClause::Wildcard { except }
        } else if self.eat(&TokenKind::As).is_some() {
            let alias = self.parse_any_ident().unwrap_or(Ident {
                name: String::new(),
                span: self.cur().span,
            });
            UseClause::Alias(alias)
        } else if self.eat(&TokenKind::LBrace).is_some() {
            let mut picks = Vec::new();
            self.with_layout(None, |p| {
                while !p.at(&TokenKind::RBrace) && !p.at(&TokenKind::Eof) {
                    if matches!(p.peek(), TokenKind::Ident(s) if s == "self") {
                        let tok = p.bump();
                        picks.push(UsePick::SelfMod(tok.span));
                    } else if let Some(name) = p.parse_any_ident() {
                        let mut end = name.span;
                        let alias = if p.eat(&TokenKind::As).is_some() {
                            let a = p.parse_any_ident();
                            if let Some(ref al) = a {
                                end = al.span;
                            }
                            a
                        } else {
                            None
                        };
                        let span = name.span.merge(end);
                        picks.push(UsePick::Member { name, alias, span });
                    } else {
                        let bad = p.bump();
                        p.error(
                            "$syntaxError",
                            format!("expected member name in `use` list, found {}", bad.kind),
                            bad.span,
                        );
                    }
                    if p.eat(&TokenKind::Comma).is_none() && p.eat(&TokenKind::Semi).is_none() {
                        break;
                    }
                }
            });
            self.expect(&TokenKind::RBrace);
            UseClause::Pick(picks)
        } else {
            UseClause::Default
        };

        let except_implicit =
            if self.at(&TokenKind::Except) && self.peek_at(1) == &TokenKind::Implicit {
                self.bump();
                self.bump();
                true
            } else {
                if self.at(&TokenKind::Except) && self.peek_at(1) == &TokenKind::LBrace {
                    let span = self.cur().span;
                    self.error(
                        "$syntaxError",
                        "`except { ... }` requires wildcard `.*` (write `use foo.bar.* except { ... }`)",
                        span,
                    );
                    // Recover cleanly by skipping `except { ... }` so no cascading errors fire.
                    self.bump(); // `except`
                    self.bump(); // `{`
                    while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                        self.bump();
                    }
                    self.eat(&TokenKind::RBrace);
                }
                false
            };

        let end = self.tokens[self.pos.saturating_sub(1)].span;
        UseStmt {
            implicit_only,
            target,
            clause,
            except_implicit,
            span: start.merge(end),
        }
    }

    fn parse_implicit_item(&mut self, attrs: Vec<Attr>, start: Span) -> Item {
        self.bump(); // `implicit`

        // Check whether this is `implicit .{...} -> T = expr` or `implicit T = expr`
        // vs `implicit expr`
        if self.at(&TokenKind::DotLBrace) {
            let implicits = self.parse_implicits_decl();
            self.expect(&TokenKind::Arrow);
            let ty = self.parse_type();
            self.expect(&TokenKind::Eq);
            let body = self.parse_expr();
            let span = start.merge(body.span);
            return Item {
                attrs,
                kind: ItemKind::ImplicitDef {
                    implicits,
                    ty,
                    body,
                },
                span,
            };
        }

        // Speculatively check if `implicit <Type> = <expr>`, where the type can be a path (`log.Logs`).
        let mut last = 0;
        while matches!(self.peek_at(last), TokenKind::Ident(_)) && matches!(self.peek_at(last + 1), TokenKind::Dot) {
            last += 2;
        }
        if matches!(self.peek_at(last), TokenKind::UpperIdent(_)) {
            let saved_pos = self.pos;
            let saved_diags = self.diagnostics.len();
            let ty = self.parse_type();
            if self.eat(&TokenKind::Eq).is_some() {
                let body = self.parse_expr();
                let span = start.merge(body.span);
                return Item {
                    attrs,
                    kind: ItemKind::ImplicitDef {
                        implicits: Vec::new(),
                        ty,
                        body,
                    },
                    span,
                };
            }
            self.pos = saved_pos;
            self.diagnostics.truncate(saved_diags);
        }

        let expr = self.parse_expr();
        let span = start.merge(expr.span);
        Item {
            attrs,
            kind: ItemKind::ImplicitStmt(expr),
            span,
        }
    }

    fn parse_upper_item(&mut self, attrs: Vec<Attr>, start: Span) -> Item {
        let name = self.parse_upper_ident().unwrap();

        // `@builtin Program: Type` or `Queue: Type -> Type`
        if self.eat(&TokenKind::Colon).is_some() {
            let ty = self.parse_type();
            let span = start.merge(ty.span);
            return Item {
                attrs,
                kind: ItemKind::Decl { name, ty },
                span,
            };
        }

        // Check if followed by type params then `::` or `::=`
        let saved_pos = self.pos;
        let saved_diags = self.diagnostics.len();
        let type_params = self.parse_type_params();

        if self.eat(&TokenKind::ColonColon).is_some() {
            let body = self.parse_type();
            let args = type_params.iter().map(applied_param).collect();
            let end = self.parse_deriving(&attrs, &name, args, &[&body]);
            let span = start.merge(end.unwrap_or(body.span));
            return Item {
                attrs,
                kind: ItemKind::TypeDef {
                    name,
                    params: type_params,
                    body,
                },
                span,
            };
        }

        if self.eat(&TokenKind::ColonColonEq).is_some() {
            self.eat(&TokenKind::Pipe);
            let mut variants = Vec::new();
            loop {
                if let Some(v) = self.parse_ctor_decl() {
                    variants.push(v);
                } else {
                    break;
                }
                if self.at_layout_break() || self.eat(&TokenKind::Pipe).is_none() {
                    break;
                }
            }
            let end = variants.last().map(|v| v.span).unwrap_or(name.span);
            let args = type_params.iter().map(applied_param).collect();
            let end = self.parse_deriving(&attrs, &name, args, &payloads(&variants)).unwrap_or(end);
            return Item {
                attrs,
                kind: ItemKind::QuickEnum {
                    name,
                    params: type_params,
                    variants,
                },
                span: start.merge(end),
            };
        }

        // Otherwise, backtrack and parse as a standalone constructor head (`Some (value: 'T)` / `None`)
        self.pos = saved_pos;
        self.diagnostics.truncate(saved_diags);
        let params = self.parse_ctor_params();
        let end = params.last().map(|p| ctor_param_span(p)).unwrap_or(name.span);
        let cspan = name.span.merge(end);
        let decl = CtorDecl { name, params, span: cspan };
        // Its type has a parameter for each part: `Some (value: 'T)` makes a `Some 'T`.
        let untyped = |id: &Ident| TypeExpr { kind: TypeKind::Var { name: id.name.clone(), args: Vec::new() }, span: id.span };
        let args: Vec<TypeExpr> = decl
            .params
            .iter()
            .map(|p| match p {
                CtorParam::Type(ty) | CtorParam::Named { ty, .. } => ty.clone(),
                CtorParam::Untyped(id) => untyped(id),
            })
            .collect();
        let end = self.parse_deriving(&attrs, &decl.name, args.clone(), &args.iter().collect::<Vec<_>>()).unwrap_or(end);
        Item { attrs, kind: ItemKind::CtorHead(decl), span: start.merge(end) }
    }

    /// `deriving Eq, Ord` after a type. Each is short for an `implicit Eq T = derive` after it.
    /// `parts` are what the type is made of. Returns where it ends.
    fn parse_deriving(&mut self, attrs: &[Attr], name: &Ident, args: Vec<TypeExpr>, parts: &[&TypeExpr]) -> Option<Span> {
        if self.at_layout_break() || !self.at(&TokenKind::Deriving) {
            return None;
        }
        let mut end = self.bump().span;
        // What the type takes is asked from the caller, if any part of it has some.
        let mut asked: Vec<String> = Vec::new();
        for arg in &args {
            for v in arg.type_vars() {
                if !asked.iter().any(|a| a == v) && parts.iter().any(|p| p.mentions(v)) {
                    asked.push(v.to_string());
                }
            }
        }
        loop {
            let mut path = Vec::new();
            while let Some(id) = self.parse_any_ident() {
                end = id.span;
                path.push(id);
                if self.eat(&TokenKind::Dot).is_none() {
                    break;
                }
            }
            let Some(last) = path.last().cloned() else {
                let cur = self.cur().clone();
                self.error("$syntaxError", format!("expected a signature after `deriving`, found {}", cur.kind), cur.span);
                break;
            };
            let at = last.span;
            let signature = |of: TypeExpr| TypeExpr { kind: TypeKind::Named { path: path.clone(), args: vec![of] }, span: at };
            let var = |v: &String| TypeExpr { kind: TypeKind::Var { name: v.clone(), args: Vec::new() }, span: at };
            let implicits = asked
                .iter()
                .map(|v| SigMember {
                    attrs: Vec::new(),
                    kind: SigMemberKind::Value {
                        name: Ident { name: format!("{}{v}", last.name), span: at },
                        optional: false,
                        ty: signature(var(v)),
                    },
                    span: at,
                })
                .collect();
            let of = TypeExpr { kind: TypeKind::Named { path: vec![name.clone()], args: args.clone() }, span: name.span };
            self.derived.push(Item {
                attrs: attrs.iter().filter(|a| a.is("private")).cloned().collect(),
                kind: ItemKind::ImplicitDef { implicits, ty: signature(of), body: Expr { kind: ExprKind::Ident(DERIVE.into()), span: at } },
                span: at,
            });
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        Some(end)
    }

    fn parse_ctor_decl(&mut self) -> Option<CtorDecl> {
        let name = self.parse_upper_ident()?;
        let params = self.parse_ctor_params();
        let end = params.last().map(|p| ctor_param_span(p)).unwrap_or(name.span);
        Some(CtorDecl {
            span: name.span.merge(end),
            name,
            params,
        })
    }

    fn parse_ctor_params(&mut self) -> Vec<CtorParam> {
        let mut params = Vec::new();
        while !self.at_layout_break() {
            match self.peek() {
                TokenKind::Pipe
                | TokenKind::Semi
                | TokenKind::RBrace
                | TokenKind::Eof
                | TokenKind::At
                | TokenKind::DocComment(_) => break,
                TokenKind::LParen => {
                    // Either named parameter `(radius: Float)` or parenthesized type `(List Html)`
                    let saved = self.pos;
                    let saved_diags = self.diagnostics.len();
                    let lp = self.bump().span;
                    if matches!(self.peek(), TokenKind::Ident(_))
                        && self.peek_at(1) == &TokenKind::Colon
                    {
                        let pname = self.parse_lower_ident().unwrap();
                        self.bump(); // `:`
                        let ty = self.with_layout(None, |p| p.parse_type());
                        let rp = self.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(ty.span);
                        params.push(CtorParam::Named {
                            name: pname,
                            ty,
                            span: lp.merge(rp),
                        });
                    } else {
                        self.pos = saved;
                        self.diagnostics.truncate(saved_diags);
                        let ty = self.parse_type_atom();
                        params.push(CtorParam::Type(ty));
                    }
                }
                // `Holds geo.Point`
                TokenKind::Ident(_) if self.peek_at(1) == &TokenKind::Dot => {
                    params.push(CtorParam::Type(self.parse_type_atom()));
                }
                TokenKind::Ident(_) => {
                    let id = self.parse_lower_ident().unwrap();
                    params.push(CtorParam::Untyped(id));
                }
                TokenKind::UpperIdent(_)
                | TokenKind::TypeVar(_)
                | TokenKind::Atom(_)
                | TokenKind::LBrace
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::String(_) => {
                    let ty = self.parse_type_atom();
                    params.push(CtorParam::Type(ty));
                }
                _ => break,
            }
        }
        params
    }

    fn is_op_def_start(&self) -> bool {
        self.at(&TokenKind::LParen)
            && self.token_to_binop(self.peek_at(1)).is_some()
            && self.peek_at(2) == &TokenKind::RParen
    }

    fn parse_op_def(&mut self, attrs: Vec<Attr>, start: Span) -> Item {
        let lp = self.bump().span;
        let op_tok = self.bump();
        let op = self.token_to_binop(&op_tok.kind).unwrap();
        let rp = self.bump().span;
        let name = Ident { name: op.function_name(), span: lp.merge(rp) };
        if !op.is_overloadable() {
            self.diagnostics.push(
                Diagnostic::error("$notOverloadable", format!("`{}` can't be defined", op.symbol()), name.span)
                    .with_label("this means the same in every program")
                    .with_note("arithmetic, `<>` and comparisons are the operators that can be defined"),
            );
        }
        self.parse_fn_def_tail(attrs, start, DefLhs::Name(name))
    }

    fn parse_ident_item(&mut self, attrs: Vec<Attr>, start: Span) -> Item {
        let name = self.parse_lower_ident().unwrap();

        // Separate declaration `name: Type` OR annotated binding `name: Type = expr` (or `:=` caught in typeck!)
        if self.at(&TokenKind::Colon) {
            self.bump();
            let ty = self.parse_type();
            if self.at(&TokenKind::Eq) || self.at(&TokenKind::ColonEq) {
                let (op, op_span) = self.parse_def_eq_or_infer();
                let body = self.parse_expr();
                let span = start.merge(body.span);
                return Item {
                    attrs,
                    kind: ItemKind::Def(Def {
                        lhs: DefLhs::Name(name),
                        implicits: Vec::new(),
                        params: Vec::new(),
                        ret: Some((AscribeKind::Transparent, ty)),
                        op,
                        op_span,
                        body,
                    }),
                    span,
                };
            }
            let span = start.merge(ty.span);
            return Item {
                attrs,
                kind: ItemKind::Decl { name, ty },
                span,
            };
        }

        // Sealed binding `name :> Sig = expr`
        if self.at(&TokenKind::ColonGt) {
            self.bump();
            let ty = self.parse_type();
            let (op, op_span) = self.parse_def_eq_or_infer();
            let body = self.parse_expr();
            let span = start.merge(body.span);
            return Item {
                attrs,
                kind: ItemKind::Def(Def {
                    lhs: DefLhs::Name(name),
                    implicits: Vec::new(),
                    params: Vec::new(),
                    ret: Some((AscribeKind::Opaque, ty)),
                    op,
                    op_span,
                    body,
                }),
                span,
            };
        }

        self.parse_fn_def_tail(attrs, start, DefLhs::Name(name))
    }

    fn parse_fn_def_tail(&mut self, attrs: Vec<Attr>, start: Span, lhs: DefLhs) -> Item {
        let implicits = if self.at(&TokenKind::DotLBrace) {
            self.parse_implicits_decl()
        } else {
            Vec::new()
        };

        let mut params = Vec::new();
        while !self.at_layout_break()
            && !matches!(
                self.peek(),
                TokenKind::Arrow
                    | TokenKind::ColonGt
                    | TokenKind::ColonEq
                    | TokenKind::Eq
                    | TokenKind::Semi
                    | TokenKind::RBrace
                    | TokenKind::Eof
            )
        {
            if self.starts_param_pat() {
                params.push(self.parse_param_pat());
            } else {
                break;
            }
        }

        let ret = if self.eat(&TokenKind::Arrow).is_some() {
            Some((AscribeKind::Transparent, self.parse_type()))
        } else if self.eat(&TokenKind::ColonGt).is_some() {
            Some((AscribeKind::Opaque, self.parse_type()))
        } else {
            None
        };

        let (op, op_span) = self.parse_def_eq_or_infer();
        let body = self.parse_expr();
        let span = start.merge(body.span);
        Item {
            attrs,
            kind: ItemKind::Def(Def {
                lhs,
                implicits,
                params,
                ret,
                op,
                op_span,
                body,
            }),
            span,
        }
    }

    fn parse_def_op_and_ascription(&mut self) -> (DefOp, Option<(AscribeKind, TypeExpr)>) {
        if self.eat(&TokenKind::ColonEq).is_some() {
            (DefOp::Infer, None)
        } else if self.eat(&TokenKind::Colon).is_some() {
            let ty = self.parse_type();
            let (op, _) = self.parse_def_eq_or_infer();
            (op, Some((AscribeKind::Transparent, ty)))
        } else if self.eat(&TokenKind::ColonGt).is_some() {
            let ty = self.parse_type();
            let (op, _) = self.parse_def_eq_or_infer();
            (op, Some((AscribeKind::Opaque, ty)))
        } else {
            (self.parse_def_eq_or_infer().0, None)
        }
    }

    fn parse_def_eq_or_infer(&mut self) -> (DefOp, Span) {
        if let Some(t) = self.eat(&TokenKind::ColonEq) {
            (DefOp::Infer, t.span)
        } else if let Some(t) = self.eat(&TokenKind::Eq) {
            (DefOp::Check, t.span)
        } else {
            let cur = self.cur().clone();
            self.error(
                "$syntaxError",
                format!("expected `:=` or `=`, found {}", cur.kind),
                cur.span,
            );
            (DefOp::Infer, cur.span)
        }
    }

    fn parse_implicits_decl(&mut self) -> Vec<SigMember> {
        self.expect(&TokenKind::DotLBrace);
        let members = self.parse_sig_members_until_rbrace();
        self.expect(&TokenKind::RBrace);
        members
    }

    // ---- Expressions ----------------------------------------------------------

    fn parse_expr(&mut self) -> Expr {
        match self.peek() {
            TokenKind::Backslash => self.parse_lambda(),
            TokenKind::Case => self.parse_case(),
            TokenKind::If => self.parse_if(),
            TokenKind::For => self.parse_for(),
            _ => self.parse_with_or_binop(),
        }
    }

    fn parse_lambda(&mut self) -> Expr {
        let start = self.bump().span; // `\`

        // Multi-clause lambda: `\ | pat => expr | pat2 => expr2`
        if self.at(&TokenKind::Pipe) {
            let branches = self.parse_branches();
            let end = branches.last().map(|b| b.span).unwrap_or(start);
            return Expr {
                kind: ExprKind::MultiLambda(branches),
                span: start.merge(end),
            };
        }

        let implicits = if self.at(&TokenKind::DotLBrace) {
            self.parse_implicits_decl()
        } else {
            Vec::new()
        };

        let mut params = Vec::new();
        while !matches!(
            self.peek(),
            TokenKind::Arrow | TokenKind::FatArrow | TokenKind::Eof
        ) {
            if self.starts_param_pat() {
                params.push(self.parse_param_pat());
            } else {
                break;
            }
        }

        let ret = if self.eat(&TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };

        self.expect(&TokenKind::FatArrow);
        let body = self.parse_expr();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::Lambda {
                implicits,
                params,
                ret,
                body: Box::new(body),
            },
            span,
        }
    }

    fn parse_case(&mut self) -> Expr {
        let start = self.bump().span; // `case`
        let scrutinee = self.parse_expr();
        self.expect(&TokenKind::Of);
        let branches = self.parse_branches();
        let end = branches.last().map(|b| b.span).unwrap_or(scrutinee.span);
        Expr {
            kind: ExprKind::Case {
                scrutinee: Box::new(scrutinee),
                branches,
            },
            span: start.merge(end),
        }
    }

    fn parse_branches(&mut self) -> Vec<Branch> {
        let mut branches = Vec::new();
        let had_leading_pipe = self.eat(&TokenKind::Pipe).is_some();

        loop {
            let b = self.parse_branch();
            branches.push(b);
            if self.at_layout_break() {
                break;
            }
            if self.eat(&TokenKind::Pipe).is_none() {
                break;
            }
            let _ = had_leading_pipe;
        }
        branches
    }

    fn parse_branch(&mut self) -> Branch {
        let first_pat = self.parse_pat_no_or();
        let start = first_pat.span;
        let mut patterns = vec![first_pat];

        while self.eat(&TokenKind::Pipe).is_some() {
            patterns.push(self.parse_pat_no_or());
        }

        let as_name = if self.eat(&TokenKind::As).is_some() {
            self.parse_lower_ident()
        } else {
            None
        };

        let guard = if self.eat(&TokenKind::If).is_some() {
            Some(self.parse_expr())
        } else {
            None
        };

        self.expect(&TokenKind::FatArrow);
        let body = self.parse_expr();
        let span = start.merge(body.span);
        Branch {
            patterns,
            as_name,
            guard,
            body,
            span,
        }
    }

    fn parse_if(&mut self) -> Expr {
        let start = self.bump().span; // `if`
        let cond = self.parse_expr();
        self.expect(&TokenKind::Then);
        let then_branch = self.parse_expr();
        let else_branch = if !self.at_layout_break() && self.eat(&TokenKind::Else).is_some() {
            Some(Box::new(self.parse_expr()))
        } else {
            None
        };
        let end = else_branch
            .as_ref()
            .map(|e| e.span)
            .unwrap_or(then_branch.span);
        Expr {
            kind: ExprKind::If {
                cond: Box::new(cond),
                then_branch: Box::new(then_branch),
                else_branch,
            },
            span: start.merge(end),
        }
    }

    fn parse_for(&mut self) -> Expr {
        let start = self.bump().span; // `for`
        let pat = self.parse_pat();
        self.expect(&TokenKind::In);
        let source = self.parse_expr();
        self.expect(&TokenKind::FatArrow);
        let body = self.parse_expr();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::For {
                pat,
                source: Box::new(source),
                body: Box::new(body),
            },
            span,
        }
    }

    // Precedence climbing (levels 12 down to 3):
    // 13: with (handled right here after coalesce)
    // 12: ?? (right)
    // 11: postfix ?, ?!, !!
    // 10: |> >> (left), <| << (right), no mixing
    // 9:  or (left)
    // 8:  and (left)
    // 7:  == != < <= > >= is (none)
    // 6:  ..= ..< (none)
    // 5:  + - <> (left)
    // 4:  * / % (left)
    // 3:  prefix - not

    fn parse_with_or_binop(&mut self) -> Expr {
        let expr = self.parse_coalesce();
        if !self.at_layout_break() && self.eat(&TokenKind::With).is_some() {
            let branches = self.parse_branches();
            let end = branches.last().map(|b| b.span).unwrap_or(expr.span);
            return Expr {
                span: expr.span.merge(end),
                kind: ExprKind::With {
                    scrutinee: Box::new(expr),
                    branches,
                },
            };
        }
        expr
    }

    fn parse_coalesce(&mut self) -> Expr {
        let lhs = self.parse_postfix();
        if !self.at_layout_break() && self.eat(&TokenKind::QuestionQuestion).is_some() {
            let rhs = self.parse_expr(); // right-associative, level-13 forms allowed on RHS
            let span = lhs.span.merge(rhs.span);
            return Expr {
                kind: ExprKind::Binary {
                    op: BinOp::Coalesce,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        lhs
    }

    fn parse_postfix(&mut self) -> Expr {
        let mut expr = self.parse_pipe();
        while !self.at_layout_break() {
            let op = match self.peek() {
                TokenKind::Question => PostfixOp::TryBlock,
                TokenKind::QuestionBang => PostfixOp::TryFn,
                TokenKind::BangBang => PostfixOp::Unwrap,
                _ => break,
            };
            let tok = self.bump();
            let span = expr.span.merge(tok.span);
            expr = Expr {
                kind: ExprKind::Postfix {
                    op,
                    expr: Box::new(expr),
                },
                span,
            };
        }
        expr
    }

    fn parse_pipe(&mut self) -> Expr {
        let mut lhs = self.parse_or();
        let mut dir: Option<bool> = None; // Some(true) = left-to-right, Some(false) = right-to-left

        while !self.at_layout_break() {
            let (op, is_ltr) = match self.peek() {
                TokenKind::PipeGt => (BinOp::PipeRight, true),
                TokenKind::GtGt => (BinOp::ComposeRight, true),
                TokenKind::LtPipe => (BinOp::PipeLeft, false),
                TokenKind::LtLt => (BinOp::ComposeLeft, false),
                _ => break,
            };
            let op_tok = self.bump();
            if let Some(prev) = dir {
                if prev != is_ltr {
                    self.error(
                        "$syntaxError",
                        "cannot mix left-to-right (`|>`, `>>`) and right-to-left (`<|`, `<<`) pipes without parentheses",
                        op_tok.span,
                    );
                }
            } else {
                dir = Some(is_ltr);
            }

            if is_ltr {
                let rhs = self.parse_rhs_expr(|p| p.parse_or());
                let span = lhs.span.merge(rhs.span);
                lhs = Expr {
                    kind: ExprKind::Binary {
                        op,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                    },
                    span,
                };
            } else {
                // Right-associative: parse full pipe/level-13 expression on the right
                let rhs = self.parse_rhs_expr(|p| p.parse_pipe());
                let span = lhs.span.merge(rhs.span);
                return Expr {
                    kind: ExprKind::Binary {
                        op,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                    },
                    span,
                };
            }
        }
        lhs
    }

    /// Level-13 forms (`case`, `if`, `\`, `for`) may appear as the right operand
    /// of any binary operator without parentheses.
    fn parse_rhs_expr(&mut self, fallback: impl FnOnce(&mut Self) -> Expr) -> Expr {
        match self.peek() {
            TokenKind::Backslash => self.parse_lambda(),
            TokenKind::Case => self.parse_case(),
            TokenKind::If => self.parse_if(),
            TokenKind::For => self.parse_for(),
            _ => fallback(self),
        }
    }

    fn parse_or(&mut self) -> Expr {
        let mut lhs = self.parse_and();
        while !self.at_layout_break() && self.eat(&TokenKind::Or).is_some() {
            let rhs = self.parse_rhs_expr(|p| p.parse_and());
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op: BinOp::Or,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        lhs
    }

    fn parse_and(&mut self) -> Expr {
        let mut lhs = self.parse_cmp();
        while !self.at_layout_break() && self.eat(&TokenKind::And).is_some() {
            let rhs = self.parse_rhs_expr(|p| p.parse_cmp());
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op: BinOp::And,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        lhs
    }

    fn parse_cmp(&mut self) -> Expr {
        let lhs = self.parse_range();
        if self.at_layout_break() {
            return lhs;
        }
        if self.eat(&TokenKind::Is).is_some() {
            let target = self.parse_is_target();
            let end = match &target {
                IsTarget::Pat(p) => p.span,
                IsTarget::Type(t) => t.span,
            };
            let expr = Expr {
                span: lhs.span.merge(end),
                kind: ExprKind::Is {
                    expr: Box::new(lhs),
                    target,
                },
            };
            if !self.at_layout_break() && self.at(&TokenKind::Is) {
                let s = self.cur().span;
                self.error("$syntaxError", "`is` cannot be chained", s);
            }
            return expr;
        }

        let op = match self.peek() {
            TokenKind::EqEq => Some(BinOp::Eq),
            TokenKind::BangEq => Some(BinOp::Ne),
            TokenKind::Lt => Some(BinOp::Lt),
            TokenKind::LtEq => Some(BinOp::Le),
            TokenKind::Gt => Some(BinOp::Gt),
            TokenKind::GtEq => Some(BinOp::Ge),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let rhs = self.parse_rhs_expr(|p| p.parse_range());
            let span = lhs.span.merge(rhs.span);
            if !self.at_layout_break()
                && matches!(
                    self.peek(),
                    TokenKind::EqEq
                        | TokenKind::BangEq
                        | TokenKind::Lt
                        | TokenKind::LtEq
                        | TokenKind::Gt
                        | TokenKind::GtEq
                )
            {
                let s = self.cur().span;
                self.error("$syntaxError", "comparisons cannot be chained", s);
            }
            return Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        lhs
    }

    fn parse_is_target(&mut self) -> IsTarget {
        // `Some (Ok Int)` and `Some (Ok n)` only differ further in, so look ahead for something
        // that only a pattern has.
        match self.peek() {
            TokenKind::Dot
            | TokenKind::Underscore
            | TokenKind::Ident(_)
            | TokenKind::LBracket => IsTarget::Pat(self.parse_pat()),
            TokenKind::LBrace => {
                // `{ field: Type }` -> Type (signature), `{ x; y }` -> Pattern
                if matches!(self.peek_at(2), TokenKind::Colon | TokenKind::QuestionColon | TokenKind::ColonColon) {
                    IsTarget::Type(self.parse_type())
                } else {
                    IsTarget::Pat(self.parse_pat())
                }
            }
            TokenKind::UpperIdent(_) | TokenKind::TypeVar(_) | TokenKind::LParen if !self.is_target_is_pattern() => {
                IsTarget::Type(self.parse_type())
            }
            _ => IsTarget::Pat(self.parse_pat()),
        }
    }

    /// Whether the `is` target ahead has a part that types don't: a binder, `_`, a list, or a
    /// tuple written with commas. A constructor applied to a literal (`Some 0`) counts too.
    fn is_target_is_pattern(&self) -> bool {
        let start = self.cur().line;
        let layout = self.layout_stack.last().copied().flatten();
        if matches!(self.peek(), TokenKind::LParen)
            && !matches!(self.peek_at(1), TokenKind::UpperIdent(_) | TokenKind::TypeVar(_) | TokenKind::LParen)
        {
            return true;
        }
        let mut depth = 0;
        for i in 0.. {
            let Some(tok) = self.tokens.get(self.pos + i) else { return false };
            if i > 0 && depth == 0 && layout.is_some_and(|col| tok.line > start && tok.col <= col) {
                return false;
            }
            match &tok.kind {
                TokenKind::Underscore | TokenKind::LBracket => return true,
                // `shapes.Circle` is a type; so is what `{ … }` holds.
                TokenKind::Ident(_) if self.peek_at(i + 1) != &TokenKind::Dot => return true,
                TokenKind::Comma if depth > 0 => return true,
                TokenKind::Int(_) | TokenKind::Float(_) | TokenKind::String(_) | TokenKind::Atom(_) if i == 1 => {
                    return true;
                }
                TokenKind::LParen => depth += 1,
                TokenKind::RParen if depth > 0 => depth -= 1,
                TokenKind::LBrace | TokenKind::Eof => return false,
                TokenKind::UpperIdent(_)
                | TokenKind::TypeVar(_)
                | TokenKind::Ident(_)
                | TokenKind::Dot
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::String(_)
                | TokenKind::Atom(_)
                | TokenKind::Pipe
                | TokenKind::Star
                | TokenKind::Amp
                | TokenKind::Backslash => {}
                _ if depth == 0 => return false,
                _ => {}
            }
        }
        false
    }

    fn parse_range(&mut self) -> Expr {
        let lhs = self.parse_add();
        if self.at_layout_break() {
            return lhs;
        }
        let inclusive = match self.peek() {
            TokenKind::DotDotEq => Some(true),
            TokenKind::DotDotLt => Some(false),
            _ => None,
        };
        if let Some(inclusive) = inclusive {
            self.bump();
            let rhs = self.parse_add();
            let span = lhs.span.merge(rhs.span);
            if !self.at_layout_break()
                && matches!(self.peek(), TokenKind::DotDotEq | TokenKind::DotDotLt)
            {
                let s = self.cur().span;
                self.error("$syntaxError", "ranges cannot be chained", s);
            }
            return Expr {
                kind: ExprKind::Range {
                    inclusive,
                    start: Box::new(lhs),
                    end: Box::new(rhs),
                },
                span,
            };
        }
        lhs
    }

    fn parse_add(&mut self) -> Expr {
        let mut lhs = self.parse_mul();
        while !self.at_layout_break() {
            let op = match self.peek() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                TokenKind::Concat => BinOp::Concat,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_rhs_expr(|p| p.parse_mul());
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        lhs
    }

    fn parse_mul(&mut self) -> Expr {
        let mut lhs = self.parse_unary();
        while !self.at_layout_break() {
            let op = match self.peek() {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_rhs_expr(|p| p.parse_unary());
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        lhs
    }

    fn parse_unary(&mut self) -> Expr {
        if self.eat(&TokenKind::Minus).is_some() {
            return self.parse_negated(|p| p.parse_unary());
        }
        if self.eat(&TokenKind::Not).is_some() {
            let start = self.tokens[self.pos - 1].span;
            let expr = self.parse_unary();
            let span = start.merge(expr.span);
            return Expr {
                kind: ExprKind::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(expr),
                },
                span,
            };
        }
        self.parse_app()
    }

    /// What comes after a unary `-`. The smallest `Int` is one literal with it, since its digits
    /// alone don't fit.
    fn parse_negated(&mut self, operand: impl FnOnce(&mut Self) -> Expr) -> Expr {
        let start = self.tokens[self.pos - 1].span;
        let smallest = self.at(&TokenKind::Int(i64::MIN));
        if smallest {
            self.negated = Some(self.pos);
        }
        let expr = operand(self);
        let span = start.merge(expr.span);
        if smallest && matches!(expr.kind, ExprKind::Int(_)) {
            return Expr { span, ..expr };
        }
        Expr {
            kind: ExprKind::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(expr),
            },
            span,
        }
    }

    /// Takes an integer. `9223372036854775808` fits only after a `-`.
    fn bump_int(&mut self, n: i64) -> i64 {
        let fits = n != i64::MIN || self.negated == Some(self.pos);
        let span = self.bump().span;
        if fits {
            return n;
        }
        let text = &self.src[span.start as usize..span.end as usize];
        self.diagnostics.push(
            Diagnostic::error("$invalidNumber", format!("integer literal `{text}` out of 64-bit signed range"), span)
                .with_note(format!("only `-{text}` fits, with the `-` directly before the number")),
        );
        0
    }

    fn parse_app(&mut self) -> Expr {
        // `import "./file.milo"`
        if self.at(&TokenKind::Import) {
            let start = self.bump().span;
            if let TokenKind::String(path) = self.peek().clone() {
                let tok = self.bump();
                return Expr {
                    kind: ExprKind::Import(path),
                    span: start.merge(tok.span),
                };
            }
            let cur = self.cur().clone();
            self.error(
                "$syntaxError",
                format!("expected file path string after `import`, found {}", cur.kind),
                cur.span,
            );
            return Expr {
                kind: ExprKind::Error,
                span: start,
            };
        }

        // `todo` or `todo "message"`
        if self.at(&TokenKind::Todo) {
            let start = self.bump().span;
            if !self.at_layout_break()
                && matches!(self.peek(), TokenKind::String(_) | TokenKind::StrStart(_))
            {
                let msg = self.parse_primary();
                let span = start.merge(msg.span);
                return Expr {
                    kind: ExprKind::Todo(Some(Box::new(msg))),
                    span,
                };
            }
            return Expr {
                kind: ExprKind::Todo(None),
                span: start,
            };
        }

        let callee = self.parse_primary();
        let mut args = Vec::new();
        while !self.at_layout_break() && self.starts_primary_arg() {
            args.push(self.parse_primary());
        }
        if args.is_empty() {
            callee
        } else {
            let end = args.last().unwrap().span;
            Expr {
                span: callee.span.merge(end),
                kind: ExprKind::App {
                    callee: Box::new(callee),
                    args,
                },
            }
        }
    }

    fn starts_primary_arg(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::Ident(_)
                | TokenKind::UpperIdent(_)
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::String(_)
                | TokenKind::StrStart(_)
                | TokenKind::Atom(_)
                | TokenKind::Underscore
                | TokenKind::Todo
                | TokenKind::LParen
                | TokenKind::LBrace
                | TokenKind::LBracket
        )
    }

    fn parse_primary(&mut self) -> Expr {
        let mut expr = self.parse_atom_expr();
        // Tight postfix projections: `.field`, `.{args}`, `.@path`
        loop {
            if self.at(&TokenKind::Dot) && !self.cur().preceded_by_newline {
                if matches!(self.peek_at(1), TokenKind::Ident(_) | TokenKind::UpperIdent(_)) {
                    self.bump();
                    let field = self.parse_any_ident().unwrap();
                    let span = expr.span.merge(field.span);
                    expr = Expr {
                        kind: ExprKind::Field {
                            target: Box::new(expr),
                            field,
                        },
                        span,
                    };
                    continue;
                }
            }
            if self.at(&TokenKind::DotLBrace) && !self.cur().preceded_by_newline {
                self.bump();
                let args = self.parse_implicit_args();
                let rb = self.expect(&TokenKind::RBrace).map(|t| t.span).unwrap_or(expr.span);
                let span = expr.span.merge(rb);
                expr = Expr {
                    kind: ExprKind::ImplicitApp {
                        target: Box::new(expr),
                        args,
                    },
                    span,
                };
                continue;
            }
            if self.at(&TokenKind::DotAt) && !self.cur().preceded_by_newline {
                self.bump();
                let mut path = Vec::new();
                if let Some(first) = self.parse_any_ident() {
                    path.push(first);
                    while self.at(&TokenKind::Dot)
                        && matches!(self.peek_at(1), TokenKind::Ident(_))
                    {
                        self.bump();
                        path.push(self.parse_lower_ident().unwrap());
                    }
                }
                let end = path.last().map(|i| i.span).unwrap_or(expr.span);
                let span = expr.span.merge(end);
                expr = Expr {
                    kind: ExprKind::MetaRead {
                        target: Box::new(expr),
                        path,
                    },
                    span,
                };
                continue;
            }
            break;
        }
        expr
    }

    fn parse_atom_expr(&mut self) -> Expr {
        let tok = self.cur().clone();
        match tok.kind {
            TokenKind::Int(n) => {
                let n = self.bump_int(n);
                Expr {
                    kind: ExprKind::Int(n),
                    span: tok.span,
                }
            }
            TokenKind::Float(x) => {
                self.bump();
                Expr {
                    kind: ExprKind::Float(x),
                    span: tok.span,
                }
            }
            TokenKind::String(s) => {
                self.bump();
                Expr {
                    kind: ExprKind::String(vec![StrPart::Text(s)]),
                    span: tok.span,
                }
            }
            TokenKind::StrStart(first) => {
                let start = self.bump().span;
                let mut parts = Vec::new();
                if !first.is_empty() {
                    parts.push(StrPart::Text(first));
                }
                let mut end = start;
                self.with_layout(None, |p| loop {
                    let interp = p.parse_expr();
                    parts.push(StrPart::Interp(interp));
                    match p.peek().clone() {
                        TokenKind::StrMid(mid) => {
                            p.bump();
                            if !mid.is_empty() {
                                parts.push(StrPart::Text(mid));
                            }
                        }
                        TokenKind::StrEnd(tail) => {
                            let t = p.bump();
                            end = t.span;
                            if !tail.is_empty() {
                                parts.push(StrPart::Text(tail));
                            }
                            break;
                        }
                        _ => {
                            let bad = p.cur().clone();
                            p.error(
                                "$syntaxError",
                                format!("expected end of string interpolation, found {}", bad.kind),
                                bad.span,
                            );
                            end = bad.span;
                            break;
                        }
                    }
                });
                Expr {
                    kind: ExprKind::String(parts),
                    span: start.merge(end),
                }
            }
            TokenKind::Atom(a) => {
                self.bump();
                Expr {
                    kind: ExprKind::Atom(a),
                    span: tok.span,
                }
            }
            TokenKind::Ident(s) => {
                self.bump();
                Expr {
                    kind: ExprKind::Ident(s),
                    span: tok.span,
                }
            }
            TokenKind::UpperIdent(s) => {
                self.bump();
                Expr {
                    kind: ExprKind::UpperIdent(s),
                    span: tok.span,
                }
            }
            TokenKind::Underscore => {
                self.bump();
                Expr {
                    kind: ExprKind::Hole,
                    span: tok.span,
                }
            }
            TokenKind::Todo => {
                self.bump();
                Expr {
                    kind: ExprKind::Todo(None),
                    span: tok.span,
                }
            }
            TokenKind::LParen => self.parse_paren_or_tuple_or_block(),
            TokenKind::LBracket => self.parse_list_expr(),
            TokenKind::LBrace => self.parse_module_expr(),
            _ => {
                self.error(
                    "$syntaxError",
                    format!("expected expression, found {}", tok.kind),
                    tok.span,
                );
                if !self.at(&TokenKind::Eof) {
                    self.bump();
                }
                Expr {
                    kind: ExprKind::Error,
                    span: tok.span,
                }
            }
        }
    }

    fn parse_paren_or_tuple_or_block(&mut self) -> Expr {
        let lp = self.bump().span; // `(`

        // Unit `()`
        if let Some(rp) = self.eat(&TokenKind::RParen) {
            return Expr {
                kind: ExprKind::Unit,
                span: lp.merge(rp.span),
            };
        }

        // Operator reference: `(+)`, `(*)`, `(==)`, etc.
        if let Some(op) = self.token_to_binop(self.peek()) {
            if self.peek_at(1) == &TokenKind::RParen {
                self.bump();
                let rp = self.bump();
                return Expr {
                    kind: ExprKind::OpRef(op),
                    span: lp.merge(rp.span),
                };
            }
        }

        // Inside `(...)`, layout sensitivity is ALWAYS off!
        self.with_layout(None, |p| {
            // Check if the first element is a statement/binding -> definitely a block
            if p.looks_like_block_item() {
                return p.parse_block_rest(lp, Vec::new());
            }

            let first = p.parse_expr();

            // Ascription `(e : T)` or sealing `(e :> S)`
            if p.eat(&TokenKind::Colon).is_some() {
                let ty = p.parse_type();
                let rp = p.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(ty.span);
                return Expr {
                    kind: ExprKind::Ascribe {
                        expr: Box::new(first),
                        kind: AscribeKind::Transparent,
                        ty,
                    },
                    span: lp.merge(rp),
                };
            }
            if p.eat(&TokenKind::ColonGt).is_some() {
                let ty = p.parse_type();
                let rp = p.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(ty.span);
                return Expr {
                    kind: ExprKind::Ascribe {
                        expr: Box::new(first),
                        kind: AscribeKind::Opaque,
                        ty,
                    },
                    span: lp.merge(rp),
                };
            }

            // Tuple `(e1, e2, ...)`
            if p.eat(&TokenKind::Comma).is_some() {
                let mut items = vec![first];
                while !p.at(&TokenKind::RParen) && !p.at(&TokenKind::Eof) {
                    items.push(p.parse_expr());
                    if p.eat(&TokenKind::Comma).is_none() {
                        break;
                    }
                }
                let rp = p.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(lp);
                return Expr {
                    kind: ExprKind::Tuple(items),
                    span: lp.merge(rp),
                };
            }

            // Block `(e1; ...)`
            if p.eat(&TokenKind::Semi).is_some() {
                let stmts = vec![Stmt::Expr(first)];
                return p.parse_block_rest(lp, stmts);
            }

            let rp = p.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(first.span);
            Expr {
                kind: ExprKind::Paren(Box::new(first)),
                span: lp.merge(rp),
            }
        })
    }

    fn parse_block_rest(&mut self, lp: Span, mut stmts: Vec<Stmt>) -> Expr {
        let mut trailing_semi = !stmts.is_empty();
        while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
            trailing_semi = false;
            if self.looks_like_block_item() {
                if let Some(item) = self.parse_item() {
                    stmts.push(Stmt::Item(item));
                    stmts.extend(std::mem::take(&mut self.derived).into_iter().map(Stmt::Item));
                }
            } else {
                let expr = self.parse_expr();
                stmts.push(Stmt::Expr(expr));
            }
            if self.eat(&TokenKind::Semi).is_some() {
                trailing_semi = true;
            } else {
                break;
            }
        }
        let rp = self.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(lp);
        Expr {
            kind: ExprKind::Block {
                stmts,
                trailing_semi,
            },
            span: lp.merge(rp),
        }
    }

    /// Lookahead to detect whether the upcoming tokens inside `(...)` form a binding/item
    /// rather than an ordinary expression.
    fn looks_like_block_item(&self) -> bool {
        match self.peek() {
            TokenKind::Use
            | TokenKind::Implicit
            | TokenKind::At
            | TokenKind::DocComment(_) => true,
            TokenKind::Underscore => matches!(self.peek_at(1), TokenKind::ColonEq | TokenKind::Eq),
            TokenKind::Ident(_) => self.scan_for_def_op_before_delim(1),
            TokenKind::UpperIdent(_) => {
                matches!(self.peek_at(1), TokenKind::ColonColon | TokenKind::ColonColonEq)
                    || self.scan_for_def_op_before_delim(1)
            }
            // `(*) a b := …`
            _ if self.is_op_def_start() => self.scan_for_def_op_before_delim(3),
            TokenKind::LParen | TokenKind::LBrace | TokenKind::LBracket | TokenKind::Dot => {
                self.scan_pat_then_def_op()
            }
            _ => false,
        }
    }

    /// Scans past a function header `name .{...} params [-> T]` to check if `:=` or `=` appears
    /// at paren/brace/bracket depth 0 before `;`, `)`, `,`, or `=>`. `from` is after the name.
    fn scan_for_def_op_before_delim(&self, from: usize) -> bool {
        let mut i = from;
        let mut depth = 0usize;
        loop {
            match self.peek_at(i) {
                TokenKind::Eof => return false,
                TokenKind::LParen | TokenKind::LBrace | TokenKind::LBracket | TokenKind::DotLBrace => {
                    depth += 1;
                }
                TokenKind::RParen | TokenKind::RBrace | TokenKind::RBracket => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                // `name: Type;` declares a local. An ascription, `(e : T)`, ends with the `)`.
                TokenKind::Semi if depth == 0 => {
                    return self.peek_at(1) == &TokenKind::Colon;
                }
                TokenKind::Comma | TokenKind::FatArrow if depth == 0 => {
                    return false;
                }
                TokenKind::ColonEq | TokenKind::Eq | TokenKind::ColonColon | TokenKind::ColonColonEq
                    if depth == 0 =>
                {
                    return true;
                }
                // Binary operators at depth 0 mean this is an expression, not a function header
                // (unless preceded by `->` or `:` in a type annotation, which we handle by stopping on `+` etc.)
                TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::Concat
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
                | TokenKind::And
                | TokenKind::Or
                | TokenKind::PipeGt
                | TokenKind::LtPipe
                | TokenKind::GtGt
                | TokenKind::LtLt
                | TokenKind::QuestionQuestion
                | TokenKind::With
                | TokenKind::Is
                    if depth == 0 =>
                {
                    return false;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn scan_pat_then_def_op(&self) -> bool {
        let mut i = 0;
        let mut depth = 0usize;
        let layout_col = self.layout_stack.last().copied().flatten();
        let start_line = self.cur().line;
        let mut annotated = false;
        loop {
            let tok = self.tokens.get(self.pos + i).unwrap_or_else(|| self.tokens.last().unwrap());
            if depth == 0 && i > 0 {
                if let Some(col) = layout_col {
                    if tok.line > start_line && tok.col <= col {
                        return false;
                    }
                }
            }
            match &tok.kind {
                TokenKind::Eof => return false,
                TokenKind::LParen | TokenKind::LBrace | TokenKind::LBracket | TokenKind::DotLBrace => {
                    depth += 1;
                }
                TokenKind::RParen | TokenKind::RBrace | TokenKind::RBracket => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                    let is_bracketed = matches!(self.peek(), TokenKind::LParen | TokenKind::LBrace | TokenKind::LBracket);
                    if depth == 0 && i > 0 && is_bracketed && !annotated {
                        match self.peek_at(i + 1) {
                            TokenKind::ColonEq | TokenKind::Eq => return true,
                            // `[a, b]: T = …` is a definition, and `([1, 2] : T)` an ascription.
                            TokenKind::Colon => annotated = true,
                            _ => return false,
                        }
                    }
                }
                TokenKind::ColonEq | TokenKind::Eq if depth == 0 => return true,
                TokenKind::ColonColon | TokenKind::ColonColonEq if depth == 0 => return false,
                TokenKind::Semi | TokenKind::Comma if depth == 0 => return false,
                _ => {}
            }
            i += 1;
        }
    }

    fn parse_list_expr(&mut self) -> Expr {
        let lb = self.bump().span; // `[`
        let mut items = Vec::new();
        let mut rest = None;

        self.with_layout(None, |p| {
            while !p.at(&TokenKind::RBracket) && !p.at(&TokenKind::Eof) {
                if p.eat(&TokenKind::DotDot).is_some() {
                    rest = Some(Box::new(p.parse_expr()));
                    p.eat(&TokenKind::Comma);
                    break;
                }
                items.push(p.parse_expr());
                if p.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
        });

        let rb = self.expect(&TokenKind::RBracket).map(|t| t.span).unwrap_or(lb);
        Expr {
            kind: ExprKind::List { items, rest },
            span: lb.merge(rb),
        }
    }

    fn parse_module_expr(&mut self) -> Expr {
        let lb = self.bump().span; // `{`
        let mut members = Vec::new();

        let member_col = if self.at(&TokenKind::RBrace) {
            None
        } else {
            Some(self.cur().col)
        };

        self.with_layout(member_col, |p| {
            while !p.at(&TokenKind::RBrace) && !p.at(&TokenKind::Eof) {
                while p.eat(&TokenKind::Semi).is_some() {}
                if p.at(&TokenKind::RBrace) || p.at(&TokenKind::Eof) {
                    break;
                }
                if p.eat(&TokenKind::DotDot).is_some() {
                    let s = p.tokens[p.pos - 1].span;
                    let expr = p.parse_expr();
                    let span = s.merge(expr.span);
                    members.push(ModuleMember::Spread(expr, span));
                } else if p.eat(&TokenKind::Eq).is_some() {
                    // Field pun: `=port` or `=cfg.port`
                    let s = p.tokens[p.pos - 1].span;
                    let mut path = Vec::new();
                    if let Some(first) = p.parse_any_ident() {
                        path.push(first);
                        while p.eat(&TokenKind::Dot).is_some() {
                            if let Some(seg) = p.parse_any_ident() {
                                path.push(seg);
                            } else {
                                break;
                            }
                        }
                    }
                    if let Some(name) = path.last().cloned() {
                        let span = s.merge(name.span);
                        members.push(ModuleMember::Pun { name, path, span });
                    }
                } else {
                    let before = p.pos;
                    if let Some(item) = p.parse_item() {
                        members.push(ModuleMember::Item(item));
                        members.extend(std::mem::take(&mut p.derived).into_iter().map(ModuleMember::Item));
                    }
                    if p.pos == before {
                        let bad = p.bump();
                        p.error(
                            "$syntaxError",
                            format!("unexpected {} in module literal", bad.kind),
                            bad.span,
                        );
                    }
                }
                p.eat(&TokenKind::Semi);
            }
        });

        let rb = self.expect(&TokenKind::RBrace).map(|t| t.span).unwrap_or(lb);
        Expr {
            kind: ExprKind::Module { members },
            span: lb.merge(rb),
        }
    }

    fn parse_implicit_args(&mut self) -> Vec<ImplicitArg> {
        let mut args = Vec::new();
        self.with_layout(None, |p| {
            while !p.at(&TokenKind::RBrace) && !p.at(&TokenKind::Eof) {
                if p.eat(&TokenKind::Eq).is_some() {
                    let s = p.tokens[p.pos - 1].span;
                    let mut path = Vec::new();
                    if let Some(first) = p.parse_any_ident() {
                        path.push(first);
                        while p.eat(&TokenKind::Dot).is_some() {
                            if let Some(seg) = p.parse_any_ident() {
                                path.push(seg);
                            } else {
                                break;
                            }
                        }
                    }
                    let end = path.last().map(|i| i.span).unwrap_or(s);
                    args.push(ImplicitArg::Pun(path, s.merge(end)));
                } else if matches!(p.peek(), TokenKind::Ident(_) | TokenKind::UpperIdent(_))
                    && p.peek_at(1) == &TokenKind::Eq
                {
                    let name = p.parse_any_ident().unwrap();
                    p.bump(); // `=`
                    let value = p.parse_expr();
                    let span = name.span.merge(value.span);
                    args.push(ImplicitArg::Named { name, value, span });
                } else {
                    args.push(ImplicitArg::Positional(p.parse_expr()));
                }
                if p.eat(&TokenKind::Comma).is_none() && p.eat(&TokenKind::Semi).is_none() {
                    break;
                }
            }
        });
        args
    }

    // ---- Patterns -------------------------------------------------------------

    fn starts_param_pat(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::Ident(_)
                | TokenKind::UpperIdent(_)
                | TokenKind::Underscore
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::String(_)
                | TokenKind::Atom(_)
                | TokenKind::Dot
                | TokenKind::LParen
                | TokenKind::LBrace
                | TokenKind::LBracket
        )
    }

    /// Single parameter pattern (in function headers / lambdas): constructors take no bare
    /// unparenthesized args here because whitespace separates function parameters!
    fn parse_param_pat(&mut self) -> Pat {
        self.parse_atom_pat()
    }

    fn parse_pat(&mut self) -> Pat {
        let first = self.parse_pat_no_or();
        if !self.at(&TokenKind::Pipe) {
            return first;
        }
        let mut alts = vec![first];
        while self.eat(&TokenKind::Pipe).is_some() {
            alts.push(self.parse_pat_no_or());
        }
        let span = alts.first().unwrap().span.merge(alts.last().unwrap().span);
        Pat {
            kind: PatKind::Or(alts),
            span,
        }
    }

    fn parse_pat_no_or(&mut self) -> Pat {
        let mut pat = self.parse_pat_ctor_or_range();
        if self.eat(&TokenKind::As).is_some() {
            if let Some(name) = self.parse_lower_ident() {
                let span = pat.span.merge(name.span);
                pat = Pat {
                    kind: PatKind::As {
                        pat: Box::new(pat),
                        name,
                    },
                    span,
                };
            }
        }
        pat
    }

    fn parse_pat_ctor_or_range(&mut self) -> Pat {
        // Leading `.Name` is no longer used on constructor patterns — report a clear error and recover
        if self.at(&TokenKind::Dot) && matches!(self.peek_at(1), TokenKind::UpperIdent(_)) {
            let dot = self.bump().span;
            let name = self.parse_upper_ident().unwrap();
            let full_name_span = dot.merge(name.span);
            let diag = Diagnostic::error(
                "$syntaxError",
                format!(
                    "leading `.` is not used on constructor pattern `{}`",
                    name.name
                ),
                full_name_span,
            )
            .with_label("unexpected leading `.`")
            .with_suggestion(
                full_name_span,
                name.name.clone(),
                format!("write `{}` directly without a leading dot", name.name),
            )
            .with_note(
                "uppercase identifiers are always constructors in patterns; only lowercase names bind variables",
            );
            self.diagnostics.push(diag);
            let mut args = Vec::new();
            while !self.at_layout_break() && self.starts_ctor_pat_arg() {
                args.push(self.parse_atom_pat());
            }
            let end = args.last().map(|a| a.span).unwrap_or(name.span);
            return Pat {
                kind: PatKind::Ctor {
                    path: vec![name],
                    args,
                },
                span: dot.merge(end),
            };
        }

        // Qualified or bare constructor `Name args...` / `fs.NotFound path`
        if matches!(self.peek(), TokenKind::UpperIdent(_))
            || (matches!(self.peek(), TokenKind::Ident(_))
                && self.peek_at(1) == &TokenKind::Dot
                && self.is_qualified_ctor_or_const())
        {
            // Could also be a range starting with a constant (`std.int.MIN..<0` or `0..=9`)
            let saved = self.pos;
            let mut path = Vec::new();
            path.push(self.parse_any_ident().unwrap());
            while self.at(&TokenKind::Dot) {
                self.bump();
                if let Some(seg) = self.parse_any_ident() {
                    path.push(seg);
                } else {
                    break;
                }
            }
            if matches!(self.peek(), TokenKind::DotDotEq | TokenKind::DotDotLt) {
                // Range pattern with constant start
                self.pos = saved;
                let start_expr = self.parse_primary();
                let inclusive = self.bump().kind == TokenKind::DotDotEq;
                let end_expr = self.parse_range_pat_bound();
                let span = start_expr.span.merge(end_expr.span);
                return Pat {
                    kind: PatKind::Range {
                        inclusive,
                        start: Box::new(start_expr),
                        end: Box::new(end_expr),
                    },
                    span,
                };
            }
            let mut args = Vec::new();
            while !self.at_layout_break() && self.starts_ctor_pat_arg() {
                args.push(self.parse_atom_pat());
            }
            let start = path.first().unwrap().span;
            let end = args
                .last()
                .map(|a| a.span)
                .unwrap_or_else(|| path.last().unwrap().span);
            return Pat {
                kind: PatKind::Ctor { path, args },
                span: start.merge(end),
            };
        }

        // Negative int or int literal, possibly start of range (`0..=9`, `-10..<0`)
        if matches!(self.peek(), TokenKind::Int(_) | TokenKind::Minus) {
            let start_expr = self.parse_range_pat_bound();
            if matches!(self.peek(), TokenKind::DotDotEq | TokenKind::DotDotLt) {
                let inclusive = self.bump().kind == TokenKind::DotDotEq;
                let end_expr = self.parse_range_pat_bound();
                let span = start_expr.span.merge(end_expr.span);
                return Pat {
                    kind: PatKind::Range {
                        inclusive,
                        start: Box::new(start_expr),
                        end: Box::new(end_expr),
                    },
                    span,
                };
            }
            if let ExprKind::Int(n) = start_expr.kind {
                return Pat {
                    kind: PatKind::Int(n),
                    span: start_expr.span,
                };
            }
            if let ExprKind::Unary {
                op: UnaryOp::Neg,
                expr,
            } = start_expr.kind
            {
                if let ExprKind::Int(n) = expr.kind {
                    return Pat {
                        kind: PatKind::Int(-n),
                        span: start_expr.span,
                    };
                }
            }
            return Pat {
                kind: PatKind::Error,
                span: start_expr.span,
            };
        }

        self.parse_atom_pat()
    }

    fn is_qualified_ctor_or_const(&self) -> bool {
        let mut i = 0;
        while matches!(self.peek_at(i), TokenKind::Ident(_))
            && self.peek_at(i + 1) == &TokenKind::Dot
        {
            i += 2;
        }
        matches!(self.peek_at(i), TokenKind::UpperIdent(_))
    }

    fn parse_range_pat_bound(&mut self) -> Expr {
        if self.eat(&TokenKind::Minus).is_some() {
            self.parse_negated(|p| p.parse_primary())
        } else {
            self.parse_primary()
        }
    }

    fn starts_ctor_pat_arg(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::Ident(_)
                | TokenKind::UpperIdent(_)
                | TokenKind::Underscore
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::String(_)
                | TokenKind::Atom(_)
                | TokenKind::Dot
                | TokenKind::LParen
                | TokenKind::LBrace
                | TokenKind::LBracket
        )
    }

    fn parse_atom_pat(&mut self) -> Pat {
        let tok = self.cur().clone();
        match tok.kind {
            TokenKind::Underscore => {
                self.bump();
                Pat {
                    kind: PatKind::Wild,
                    span: tok.span,
                }
            }
            TokenKind::Ident(s) => {
                self.bump();
                Pat {
                    kind: PatKind::Bind(s),
                    span: tok.span,
                }
            }
            TokenKind::UpperIdent(s) => {
                let span = self.bump().span;
                Pat {
                    kind: PatKind::Ctor {
                        path: vec![Ident { name: s, span }],
                        args: Vec::new(),
                    },
                    span,
                }
            }
            TokenKind::Dot if matches!(self.peek_at(1), TokenKind::UpperIdent(_)) => {
                let dot = self.bump().span;
                let name = self.parse_upper_ident().unwrap();
                let span = dot.merge(name.span);
                let diag = Diagnostic::error(
                    "$syntaxError",
                    format!(
                        "leading `.` is not used on constructor pattern `{}`",
                        name.name
                    ),
                    span,
                )
                .with_label("unexpected leading `.`")
                .with_suggestion(
                    span,
                    name.name.clone(),
                    format!("write `{}` directly without a leading dot", name.name),
                )
                .with_note(
                    "uppercase identifiers are always constructors in patterns; only lowercase names bind variables",
                );
                self.diagnostics.push(diag);
                Pat {
                    kind: PatKind::Ctor {
                        path: vec![name],
                        args: Vec::new(),
                    },
                    span,
                }
            }
            TokenKind::Int(n) => {
                let n = self.bump_int(n);
                Pat {
                    kind: PatKind::Int(n),
                    span: tok.span,
                }
            }
            TokenKind::Float(x) => {
                self.bump();
                Pat {
                    kind: PatKind::Float(x),
                    span: tok.span,
                }
            }
            TokenKind::String(s) => {
                self.bump();
                Pat {
                    kind: PatKind::String(s),
                    span: tok.span,
                }
            }
            TokenKind::Atom(a) => {
                self.bump();
                Pat {
                    kind: PatKind::Atom(a),
                    span: tok.span,
                }
            }
            TokenKind::LParen => {
                let lp = self.bump().span;
                if let Some(rp) = self.eat(&TokenKind::RParen) {
                    return Pat {
                        kind: PatKind::Unit,
                        span: lp.merge(rp.span),
                    };
                }
                self.with_layout(None, |p| {
                    let first = p.parse_pat();
                    // Typed pattern `(x: Int)` or `(_: Int)`
                    if p.eat(&TokenKind::Colon).is_some() {
                        let ty = p.parse_type();
                        let rp = p.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(ty.span);
                        return Pat {
                            kind: PatKind::Typed {
                                pat: Box::new(first),
                                ty,
                            },
                            span: lp.merge(rp),
                        };
                    }
                    // Tuple pattern `(a, b)`
                    if p.eat(&TokenKind::Comma).is_some() {
                        let mut items = vec![first];
                        while !p.at(&TokenKind::RParen) && !p.at(&TokenKind::Eof) {
                            items.push(p.parse_pat());
                            if p.eat(&TokenKind::Comma).is_none() {
                                break;
                            }
                        }
                        let rp = p.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(lp);
                        return Pat {
                            kind: PatKind::Tuple(items),
                            span: lp.merge(rp),
                        };
                    }
                    let rp = p.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(first.span);
                    Pat {
                        kind: first.kind,
                        span: lp.merge(rp),
                    }
                })
            }
            TokenKind::LBracket => {
                let lb = self.bump().span;
                let mut items = Vec::new();
                let mut rest = None;
                self.with_layout(None, |p| {
                    while !p.at(&TokenKind::RBracket) && !p.at(&TokenKind::Eof) {
                        if p.eat(&TokenKind::DotDot).is_some() {
                            rest = Some(Box::new(p.parse_pat()));
                            p.eat(&TokenKind::Comma);
                            break;
                        }
                        items.push(p.parse_pat());
                        if p.eat(&TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                });
                let rb = self.expect(&TokenKind::RBracket).map(|t| t.span).unwrap_or(lb);
                Pat {
                    kind: PatKind::List { items, rest },
                    span: lb.merge(rb),
                }
            }
            TokenKind::LBrace => self.parse_module_pat(),
            _ => {
                self.error(
                    "$syntaxError",
                    format!("expected pattern, found {}", tok.kind),
                    tok.span,
                );
                if !self.at(&TokenKind::Eof) {
                    self.bump();
                }
                Pat {
                    kind: PatKind::Error,
                    span: tok.span,
                }
            }
        }
    }

    fn parse_module_pat(&mut self) -> Pat {
        let lb = self.bump().span; // `{`
        let mut fields = Vec::new();
        let col = if self.at(&TokenKind::RBrace) {
            None
        } else {
            Some(self.cur().col)
        };

        self.with_layout(col, |p| {
            while !p.at(&TokenKind::RBrace) && !p.at(&TokenKind::Eof) {
                while p.eat(&TokenKind::Semi).is_some() {}
                if p.at(&TokenKind::RBrace) || p.at(&TokenKind::Eof) {
                    break;
                }
                if let Some(name) = p.parse_lower_ident() {
                    let mut end = name.span;
                    let mut optional = false;
                    let mut ty = None;
                    let mut default = None;

                    if p.eat(&TokenKind::QuestionColon).is_some() {
                        optional = true;
                        let t = p.parse_type();
                        end = t.span;
                        ty = Some(t);
                    } else if p.eat(&TokenKind::Colon).is_some() {
                        let t = p.parse_type();
                        end = t.span;
                        ty = Some(t);
                    }

                    if p.at(&TokenKind::Eq) || p.at(&TokenKind::ColonEq) {
                        let (op, op_span) = p.parse_def_eq_or_infer();
                        let value = p.parse_expr();
                        end = value.span;
                        default = Some(FieldDefault { op, op_span, value });
                    }

                    let span = name.span.merge(end);
                    fields.push(ModulePatField {
                        bind: name.clone(),
                        name,
                        optional,
                        ty,
                        default,
                        span,
                    });
                } else {
                    let bad = p.bump();
                    let mut d = Diagnostic::error(
                        "$syntaxError",
                        format!("expected field name in module pattern, found {}", bad.kind),
                        bad.span,
                    );
                    if matches!(bad.kind, TokenKind::Comma) {
                        d = d.with_suggestion(bad.span, ";", "separate the fields of a module with `;`");
                    }
                    p.diagnostics.push(d);
                }
                p.eat(&TokenKind::Semi);
            }
        });

        let rb = self.expect(&TokenKind::RBrace).map(|t| t.span).unwrap_or(lb);
        Pat {
            kind: PatKind::Module(fields),
            span: lb.merge(rb),
        }
    }

    // ---- Types ----------------------------------------------------------------

    fn parse_type(&mut self) -> TypeExpr {
        // Optional leading `|` for multi-line union types
        self.eat(&TokenKind::Pipe);

        // Implicit-taking function type: `.{S: Showable 'T} -> ...`
        if self.at(&TokenKind::DotLBrace) {
            let start = self.cur().span;
            let implicits = self.parse_implicits_decl();
            self.expect(&TokenKind::Arrow);
            let ret = self.parse_type();
            let span = start.merge(ret.span);
            return TypeExpr {
                kind: TypeKind::Fn {
                    implicits,
                    params: Vec::new(),
                    ret: Box::new(ret),
                },
                span,
            };
        }

        // Check for multi-param function type `(A, B) -> R`
        if self.at(&TokenKind::LParen) && self.is_fn_param_list_type() {
            let lp = self.bump().span;
            let mut params = Vec::new();
            self.with_layout(None, |p| {
                while !p.at(&TokenKind::RParen) && !p.at(&TokenKind::Eof) {
                    params.push(p.parse_type());
                    if p.eat(&TokenKind::Comma).is_none() {
                        break;
                    }
                }
            });
            self.expect(&TokenKind::RParen);
            self.expect(&TokenKind::Arrow);
            let ret = self.parse_type();
            let span = lp.merge(ret.span);
            return TypeExpr {
                kind: TypeKind::Fn {
                    implicits: Vec::new(),
                    params,
                    ret: Box::new(ret),
                },
                span,
            };
        }

        let lhs = self.parse_type_union();
        if !self.at_layout_break() && self.eat(&TokenKind::Arrow).is_some() {
            let ret = self.parse_type();
            let span = lhs.span.merge(ret.span);
            return TypeExpr {
                kind: TypeKind::Fn {
                    implicits: Vec::new(),
                    params: vec![lhs],
                    ret: Box::new(ret),
                },
                span,
            };
        }
        lhs
    }

    fn is_fn_param_list_type(&self) -> bool {
        let mut i = 1;
        let mut depth = 1usize;
        let mut saw_comma = false;
        while depth > 0 {
            match self.peek_at(i) {
                TokenKind::Eof => return false,
                TokenKind::LParen | TokenKind::LBrace | TokenKind::DotLBrace | TokenKind::LBracket => depth += 1,
                TokenKind::RParen | TokenKind::RBrace | TokenKind::RBracket => depth -= 1,
                TokenKind::Comma if depth == 1 => saw_comma = true,
                _ => {}
            }
            i += 1;
        }
        saw_comma && self.peek_at(i) == &TokenKind::Arrow
    }

    fn parse_type_union(&mut self) -> TypeExpr {
        let first = self.parse_type_inter();
        if self.at_layout_break() || !self.at(&TokenKind::Pipe) {
            return first;
        }
        let mut alts = vec![first];
        while !self.at_layout_break() && self.eat(&TokenKind::Pipe).is_some() {
            alts.push(self.parse_type_inter());
        }
        let span = alts.first().unwrap().span.merge(alts.last().unwrap().span);
        TypeExpr {
            kind: TypeKind::Union(alts),
            span,
        }
    }

    fn parse_type_inter(&mut self) -> TypeExpr {
        let first = self.parse_type_diff();
        if self.at_layout_break() || !self.at(&TokenKind::Amp) {
            return first;
        }
        let mut parts = vec![first];
        while !self.at_layout_break() && self.eat(&TokenKind::Amp).is_some() {
            parts.push(self.parse_type_diff());
        }
        let span = parts.first().unwrap().span.merge(parts.last().unwrap().span);
        TypeExpr {
            kind: TypeKind::Inter(parts),
            span,
        }
    }

    fn parse_type_diff(&mut self) -> TypeExpr {
        let mut lhs = self.parse_type_tuple();
        while !self.at_layout_break() && self.eat(&TokenKind::Backslash).is_some() {
            let rhs = self.parse_type_tuple();
            let span = lhs.span.merge(rhs.span);
            lhs = TypeExpr {
                kind: TypeKind::Diff(Box::new(lhs), Box::new(rhs)),
                span,
            };
        }
        lhs
    }

    fn parse_type_tuple(&mut self) -> TypeExpr {
        let first = self.parse_type_app();
        if self.at_layout_break() || !self.at(&TokenKind::Star) {
            return first;
        }
        let mut items = vec![first];
        while !self.at_layout_break() && self.eat(&TokenKind::Star).is_some() {
            items.push(self.parse_type_app());
        }
        let span = items.first().unwrap().span.merge(items.last().unwrap().span);
        TypeExpr {
            kind: TypeKind::Tuple(items),
            span,
        }
    }

    fn parse_type_app(&mut self) -> TypeExpr {
        let mut head = self.parse_type_atom();
        match &mut head.kind {
            TypeKind::Named { args, .. } | TypeKind::Var { args, .. } => {
                while !self.at_layout_break() && self.starts_type_arg() {
                    let arg = self.parse_type_atom();
                    head.span = head.span.merge(arg.span);
                    args.push(arg);
                }
            }
            _ => {}
        }
        head
    }

    fn starts_type_arg(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::UpperIdent(_)
                | TokenKind::Ident(_)
                | TokenKind::TypeVar(_)
                | TokenKind::Atom(_)
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::String(_)
                | TokenKind::LParen
                | TokenKind::LBrace
        )
    }

    fn parse_type_atom(&mut self) -> TypeExpr {
        let tok = self.cur().clone();
        match tok.kind {
            TokenKind::UpperIdent(_) | TokenKind::Ident(_) => {
                let mut path = vec![self.parse_any_ident().unwrap()];
                while self.at(&TokenKind::Dot)
                    && matches!(self.peek_at(1), TokenKind::Ident(_) | TokenKind::UpperIdent(_))
                {
                    self.bump();
                    path.push(self.parse_any_ident().unwrap());
                }
                let span = path.first().unwrap().span.merge(path.last().unwrap().span);
                TypeExpr {
                    kind: TypeKind::Named {
                        path,
                        args: Vec::new(),
                    },
                    span,
                }
            }
            TokenKind::TypeVar(name) => {
                self.bump();
                TypeExpr {
                    kind: TypeKind::Var {
                        name,
                        args: Vec::new(),
                    },
                    span: tok.span,
                }
            }
            TokenKind::Atom(a) => {
                self.bump();
                TypeExpr {
                    kind: TypeKind::Atom(a),
                    span: tok.span,
                }
            }
            // `-1`, which is one literal here.
            TokenKind::Minus if matches!(self.peek_at(1), TokenKind::Int(_) | TokenKind::Float(_)) => {
                self.bump();
                let number = self.parse_negated(|p| p.parse_primary());
                let kind = match number.kind {
                    ExprKind::Int(n) => TypeKind::IntLit(n),
                    ExprKind::Unary { expr, .. } => match expr.kind {
                        ExprKind::Int(n) => TypeKind::IntLit(-n),
                        ExprKind::Float(x) => TypeKind::FloatLit(-x),
                        _ => TypeKind::Error,
                    },
                    _ => TypeKind::Error,
                };
                TypeExpr { kind, span: number.span }
            }
            TokenKind::Int(n) => {
                let n = self.bump_int(n);
                TypeExpr {
                    kind: TypeKind::IntLit(n),
                    span: tok.span,
                }
            }
            TokenKind::Float(x) => {
                self.bump();
                TypeExpr {
                    kind: TypeKind::FloatLit(x),
                    span: tok.span,
                }
            }
            TokenKind::String(s) => {
                self.bump();
                TypeExpr {
                    kind: TypeKind::StringLit(s),
                    span: tok.span,
                }
            }
            TokenKind::LParen => {
                let lp = self.bump().span;
                if let Some(rp) = self.eat(&TokenKind::RParen) {
                    return TypeExpr {
                        kind: TypeKind::Unit,
                        span: lp.merge(rp.span),
                    };
                }
                let inner = self.with_layout(None, |p| p.parse_type());
                let rp = self.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(inner.span);
                TypeExpr {
                    kind: inner.kind,
                    span: lp.merge(rp),
                }
            }
            TokenKind::LBrace => {
                let lb = self.bump().span;
                let members = self.parse_sig_members_until_rbrace();
                let rb = self.expect(&TokenKind::RBrace).map(|t| t.span).unwrap_or(lb);
                TypeExpr {
                    kind: TypeKind::Sig(members),
                    span: lb.merge(rb),
                }
            }
            _ => {
                self.error(
                    "$syntaxError",
                    format!("expected type expression, found {}", tok.kind),
                    tok.span,
                );
                if !self.at(&TokenKind::Eof) {
                    self.bump();
                }
                TypeExpr {
                    kind: TypeKind::Error,
                    span: tok.span,
                }
            }
        }
    }

    /// `A` and `(F: Type -> Type)`, up to the `::` or `::=`.
    fn parse_type_params(&mut self) -> Vec<TypeParam> {
        let mut type_params = Vec::new();
        while !self.at_layout_break()
            && !matches!(
                self.peek(),
                TokenKind::ColonColon | TokenKind::ColonColonEq | TokenKind::Eof | TokenKind::Semi | TokenKind::RBrace
            )
        {
            if matches!(self.peek(), TokenKind::UpperIdent(_)) {
                let p = self.parse_upper_ident().unwrap();
                let pspan = p.span;
                type_params.push(TypeParam {
                    name: p,
                    kind: None,
                    span: pspan,
                });
            } else if self.at(&TokenKind::LParen) {
                let l = self.bump().span;
                if let Some(p) = self.parse_upper_ident() {
                    if self.eat(&TokenKind::Colon).is_some() {
                        let k = self.parse_type();
                        let r = self.expect(&TokenKind::RParen).map(|t| t.span).unwrap_or(k.span);
                        type_params.push(TypeParam {
                            name: p,
                            kind: Some(k),
                            span: l.merge(r),
                        });
                        continue;
                    }
                }
                break;
            } else {
                break;
            }
        }
        type_params
    }

    fn parse_sig_members_until_rbrace(&mut self) -> Vec<SigMember> {
        let mut members = Vec::new();
        let col = if self.at(&TokenKind::RBrace) {
            None
        } else {
            Some(self.cur().col)
        };
        self.with_layout(col, |p| {
            while !p.at(&TokenKind::RBrace) && !p.at(&TokenKind::Eof) {
                while p.eat(&TokenKind::Semi).is_some() {}
                if p.at(&TokenKind::RBrace) || p.at(&TokenKind::Eof) {
                    break;
                }
                let attrs = p.parse_attrs();
                let start = attrs
                    .first()
                    .map(|a| a.span)
                    .unwrap_or_else(|| p.cur().span);

                if let Some(name) = p.parse_any_ident() {
                    let takes_types = name.name.starts_with(char::is_uppercase);
                    let params = if takes_types { p.parse_type_params() } else { Vec::new() };
                    if let (Some(first), TokenKind::Colon | TokenKind::QuestionColon) = (params.first(), p.peek()) {
                        let span = params.iter().fold(first.span, |s, q| s.merge(q.span));
                        p.diagnostics.push(
                            Diagnostic::error("$syntaxError", format!("`{}` can't have parameters before a `:`", name.name), span)
                                .with_label("only `::` takes parameters")
                                .with_help(format!(
                                    "write `{0}: {1}` for a type that each module chooses, or `{0} {2} :: …` to say which type it is",
                                    name.name,
                                    kind_of(params.len()),
                                    params.iter().map(|q| q.name.name.as_str()).collect::<Vec<_>>().join(" ")
                                )),
                        );
                    }
                    if p.at(&TokenKind::ColonColonEq) {
                        let sign = p.cur().span;
                        p.diagnostics.push(
                            Diagnostic::error("$syntaxError", "a signature can't declare constructors", name.span.merge(sign))
                                .with_label("`::=` declares constructors")
                                .with_help(format!(
                                    "write `{}: {}` here, and declare the constructors in the module",
                                    name.name,
                                    kind_of(params.len())
                                )),
                        );
                        while !p.at_layout_break() && !matches!(p.peek(), TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof) {
                            p.bump();
                        }
                    } else if p.eat(&TokenKind::ColonColon).is_some() {
                        let ty = p.parse_type();
                        let span = start.merge(ty.span);
                        members.push(SigMember {
                            attrs,
                            kind: SigMemberKind::TypeMember { name, params, ty },
                            span,
                        });
                    } else if p.eat(&TokenKind::QuestionColon).is_some() {
                        let ty = p.parse_type();
                        let span = start.merge(ty.span);
                        members.push(SigMember {
                            attrs,
                            kind: SigMemberKind::Value {
                                name,
                                optional: true,
                                ty,
                            },
                            span,
                        });
                    } else if p.eat(&TokenKind::Colon).is_some() {
                        let ty = p.parse_type();
                        let span = start.merge(ty.span);
                        members.push(SigMember {
                            attrs,
                            kind: SigMemberKind::Value {
                                name,
                                optional: false,
                                ty,
                            },
                            span,
                        });
                    } else {
                        let bad = p.cur().clone();
                        p.error(
                            "$syntaxError",
                            format!("expected `:`, `?:`, or `::` in signature, found {}", bad.kind),
                            bad.span,
                        );
                    }
                } else {
                    let bad = p.bump();
                    p.error(
                        "$syntaxError",
                        format!("expected signature member, found {}", bad.kind),
                        bad.span,
                    );
                }
                p.eat(&TokenKind::Semi);
            }
        });
        members
    }

    // ---- Helpers --------------------------------------------------------------

    fn parse_lower_ident(&mut self) -> Option<Ident> {
        if let TokenKind::Ident(name) = self.peek().clone() {
            let tok = self.bump();
            Some(Ident {
                name,
                span: tok.span,
            })
        } else {
            None
        }
    }

    fn parse_upper_ident(&mut self) -> Option<Ident> {
        if let TokenKind::UpperIdent(name) = self.peek().clone() {
            let tok = self.bump();
            Some(Ident {
                name,
                span: tok.span,
            })
        } else {
            None
        }
    }

    fn parse_any_ident(&mut self) -> Option<Ident> {
        match self.peek().clone() {
            TokenKind::Ident(name) | TokenKind::UpperIdent(name) => {
                let tok = self.bump();
                Some(Ident {
                    name,
                    span: tok.span,
                })
            }
            _ => None,
        }
    }

    fn parse_attr_ident(&mut self) -> Option<Ident> {
        if let Some(id) = self.parse_any_ident() {
            return Some(id);
        }
        // Keywords like `implicit` are valid attribute names (`@implicit`).
        let kw = match self.peek() {
            TokenKind::Implicit => Some("implicit"),
            TokenKind::In => Some("in"),
            TokenKind::Of => Some("of"),
            TokenKind::As => Some("as"),
            TokenKind::Is => Some("is"),
            TokenKind::Todo => Some("todo"),
            _ => None,
        };
        if let Some(name) = kw {
            let tok = self.bump();
            Some(Ident {
                name: name.to_string(),
                span: tok.span,
            })
        } else {
            None
        }
    }

    fn token_to_binop(&self, kind: &TokenKind) -> Option<BinOp> {
        match kind {
            TokenKind::Plus => Some(BinOp::Add),
            TokenKind::Minus => Some(BinOp::Sub),
            TokenKind::Star => Some(BinOp::Mul),
            TokenKind::Slash => Some(BinOp::Div),
            TokenKind::Percent => Some(BinOp::Rem),
            TokenKind::Concat => Some(BinOp::Concat),
            TokenKind::EqEq => Some(BinOp::Eq),
            TokenKind::BangEq => Some(BinOp::Ne),
            TokenKind::Lt => Some(BinOp::Lt),
            TokenKind::LtEq => Some(BinOp::Le),
            TokenKind::Gt => Some(BinOp::Gt),
            TokenKind::GtEq => Some(BinOp::Ge),
            TokenKind::And => Some(BinOp::And),
            TokenKind::Or => Some(BinOp::Or),
            TokenKind::PipeGt => Some(BinOp::PipeRight),
            TokenKind::LtPipe => Some(BinOp::PipeLeft),
            TokenKind::GtGt => Some(BinOp::ComposeRight),
            TokenKind::LtLt => Some(BinOp::ComposeLeft),
            TokenKind::QuestionQuestion => Some(BinOp::Coalesce),
            _ => None,
        }
    }
}

/// A parameter of a type as an argument of it: `'T` for `T`.
fn applied_param(p: &TypeParam) -> TypeExpr {
    TypeExpr { kind: TypeKind::Var { name: p.name.name.clone(), args: Vec::new() }, span: p.name.span }
}

fn ctor_param_span(p: &CtorParam) -> Span {
    match p {
        CtorParam::Type(t) => t.span,
        CtorParam::Named { span, .. } => *span,
        CtorParam::Untyped(id) => id.span,
    }
}
