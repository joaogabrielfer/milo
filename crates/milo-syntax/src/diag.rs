use crate::span::{LineIndex, Span};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Severity::Error => write!(f, "error"),
            Severity::Warning => write!(f, "warning"),
            Severity::Info => write!(f, "info"),
        }
    }
}

/// Compiler diagnostic with an atom code (e.g. `$syntaxError`, `$wrongDefinitionOperator`)
/// matching Milo's `@expect_error = $code` protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub help: Option<String>,
    pub notes: Vec<String>,
}

impl Diagnostic {
    pub fn error(code: impl Into<String>, message: impl Into<String>, span: Span) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            message: message.into(),
            span,
            help: None,
            notes: Vec::new(),
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>, span: Span) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Warning,
            message: message.into(),
            span,
            help: None,
            notes: Vec::new(),
        }
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Render a human-readable diagnostic snippet with source line and underline.
    pub fn render(&self, file_name: &str, src: &str) -> String {
        let index = LineIndex::new(src);
        let start_lc = index.line_col(self.span.start);
        let end_lc = index.line_col(self.span.end.max(self.span.start));
        let line_text = index.line_text(src, start_lc.line);
        let line_num = start_lc.line.to_string();
        let gutter = " ".repeat(line_num.len());

        let caret_len = if end_lc.line == start_lc.line && end_lc.col > start_lc.col {
            (end_lc.col - start_lc.col) as usize
        } else {
            1
        };
        let caret_pad = " ".repeat(start_lc.col.saturating_sub(1) as usize);
        let carets = "^".repeat(caret_len);

        let mut out = String::new();
        out.push_str(&format!(
            "{}[{}]: {}\n",
            self.severity, self.code, self.message
        ));
        out.push_str(&format!(
            "{gutter} --> {file_name}:{start_lc}\n"
        ));
        out.push_str(&format!("{gutter} |\n"));
        out.push_str(&format!("{line_num} | {line_text}\n"));
        out.push_str(&format!("{gutter} | {caret_pad}{carets}\n"));

        if let Some(help) = &self.help {
            out.push_str(&format!("{gutter} = help: {help}\n"));
        }
        for note in &self.notes {
            out.push_str(&format!("{gutter} = note: {note}\n"));
        }
        out
    }
}
