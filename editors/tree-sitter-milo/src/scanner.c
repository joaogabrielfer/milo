#include "tree_sitter/parser.h"
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum TokenType {
  BLOCK_COMMENT,
  AUTO_SEMI,
  LBRACE,
  DOT_LBRACE,
  RBRACE,
  ERROR_SENTINEL,
};

#define MAX_DEPTH 64

typedef struct {
  uint16_t indents[MAX_DEPTH];
  uint8_t depth;
} Scanner;

void *tree_sitter_milo_external_scanner_create(void) {
  Scanner *s = (Scanner *)calloc(1, sizeof(Scanner));
  if (s) {
    s->indents[0] = 0;
    s->depth = 1;
  }
  return s;
}

void tree_sitter_milo_external_scanner_destroy(void *payload) {
  free(payload);
}

unsigned tree_sitter_milo_external_scanner_serialize(void *payload, char *buffer) {
  Scanner *s = (Scanner *)payload;
  if (!s) return 0;
  unsigned pos = 0;
  buffer[pos++] = (char)s->depth;
  for (uint8_t i = 0; i < s->depth && pos + 2 <= TREE_SITTER_SERIALIZATION_BUFFER_SIZE; i++) {
    buffer[pos++] = (char)(s->indents[i] & 0xFF);
    buffer[pos++] = (char)((s->indents[i] >> 8) & 0xFF);
  }
  return pos;
}

void tree_sitter_milo_external_scanner_deserialize(
    void *payload,
    const char *buffer,
    unsigned length
) {
  Scanner *s = (Scanner *)payload;
  if (!s) return;
  if (length == 0) {
    s->indents[0] = 0;
    s->depth = 1;
    return;
  }
  uint8_t depth = (uint8_t)buffer[0];
  if (depth == 0 || depth > MAX_DEPTH) {
    s->indents[0] = 0;
    s->depth = 1;
    return;
  }
  s->depth = depth;
  unsigned pos = 1;
  for (uint8_t i = 0; i < depth && pos + 2 <= length; i++) {
    uint16_t lo = (uint8_t)buffer[pos++];
    uint16_t hi = (uint8_t)buffer[pos++];
    s->indents[i] = (uint16_t)(lo | (hi << 8));
  }
}

static bool is_ident_char(int32_t c) {
  return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
         (c >= '0' && c <= '9') || c == '_';
}

static void skip_block_comment_body(TSLexer *lexer, bool skip) {
  // Called right after consuming '/' and '*'.
  int depth = 1;
  while (depth > 0 && !lexer->eof(lexer)) {
    if (lexer->lookahead == '/') {
      lexer->advance(lexer, skip);
      if (lexer->lookahead == '*') {
        lexer->advance(lexer, skip);
        depth++;
      }
    } else if (lexer->lookahead == '*') {
      lexer->advance(lexer, skip);
      if (lexer->lookahead == '/') {
        lexer->advance(lexer, skip);
        depth--;
      }
    } else {
      lexer->advance(lexer, skip);
    }
  }
}

static bool scan_block_comment_after_slash(TSLexer *lexer) {
  // Caller already consumed '/' with advance(lexer, false) and verified lookahead == '*'.
  lexer->advance(lexer, false);
  int depth = 1;
  while (depth > 0 && !lexer->eof(lexer)) {
    if (lexer->lookahead == '/') {
      lexer->advance(lexer, false);
      if (lexer->lookahead == '*') {
        lexer->advance(lexer, false);
        depth++;
      }
    } else if (lexer->lookahead == '*') {
      lexer->advance(lexer, false);
      if (lexer->lookahead == '/') {
        lexer->advance(lexer, false);
        depth--;
      }
    } else {
      lexer->advance(lexer, false);
    }
  }
  if (depth == 0) {
    lexer->mark_end(lexer);
    lexer->result_symbol = BLOCK_COMMENT;
    return true;
  }
  return false;
}

// Peek ahead (using advance(lexer, false) after mark_end) to find the column of
// the first real token inside `{ ... }` or `.{ ... }`.
static uint16_t peek_first_member_column(TSLexer *lexer) {
  while (!lexer->eof(lexer)) {
    int32_t c = lexer->lookahead;
    if (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
      lexer->advance(lexer, false);
      continue;
    }
    if (c == '/') {
      uint32_t col = lexer->get_column(lexer);
      lexer->advance(lexer, false);
      if (lexer->lookahead == '*') {
        lexer->advance(lexer, false);
        skip_block_comment_body(lexer, false);
        continue;
      }
      if (lexer->lookahead == '/') {
        lexer->advance(lexer, false);
        if (lexer->lookahead == '/') {
          // Doc comment `///` starts the first member!
          return (uint16_t)col;
        }
        // Regular `//` comment: skip to end of line.
        while (!lexer->eof(lexer) && lexer->lookahead != '\n') {
          lexer->advance(lexer, false);
        }
        continue;
      }
      return (uint16_t)col;
    }
    return (uint16_t)lexer->get_column(lexer);
  }
  return 0;
}

// Check if the token starting at the current lookahead is a continuation keyword
// or operator that continues the previous item rather than starting a new one.
// NOTE: `lexer->mark_end(lexer)` has already been called before this function!
static bool is_continuation_start(TSLexer *lexer) {
  int32_t c = lexer->lookahead;
  switch (c) {
    case '|':
    case '<':
    case '>':
    case '+':
    case '*':
    case '%':
    case '?':
    case '&':
    case ':':
      return true;
    case '-':
      // Binary `-` or `->` continues the previous expression/type.
      return true;
    case '=': {
      // `=>` and `==` continue; single `=` is module field pun `{ =port }`!
      lexer->advance(lexer, false);
      return lexer->lookahead == '>' || lexer->lookahead == '=';
    }
    case '!': {
      lexer->advance(lexer, false);
      return lexer->lookahead == '=' || lexer->lookahead == '!';
    }
    case '.': {
      // `..` followed by `=` or `<` is a range continuation; `..` followed by expr is module spread!
      // Single `.` (field/meta/implicit/pattern) continues an expression.
      lexer->advance(lexer, false);
      if (lexer->lookahead == '.') {
        lexer->advance(lexer, false);
        return lexer->lookahead == '=' || lexer->lookahead == '<';
      }
      return true;
    }
    case '/': {
      // `///` is a doc comment starting a NEW item; single `/` is binary division.
      // (Note: `/*` and `//` were already handled before calling this.)
      lexer->advance(lexer, false);
      if (lexer->lookahead == '/') {
        return false; // `///` starts a new item
      }
      return true; // `/` division
    }
    default:
      break;
  }

  // Check continuation keywords: then, else, and, or, of, with, in, as, is
  if (c >= 'a' && c <= 'z') {
    char buf[8];
    int len = 0;
    while (len < 7 && is_ident_char(lexer->lookahead)) {
      buf[len++] = (char)lexer->lookahead;
      lexer->advance(lexer, false);
    }
    if (is_ident_char(lexer->lookahead)) {
      return false; // longer than any continuation keyword
    }
    buf[len] = '\0';
    return strcmp(buf, "then") == 0 ||
           strcmp(buf, "else") == 0 ||
           strcmp(buf, "and") == 0 ||
           strcmp(buf, "or") == 0 ||
           strcmp(buf, "of") == 0 ||
           strcmp(buf, "with") == 0 ||
           strcmp(buf, "in") == 0 ||
           strcmp(buf, "as") == 0 ||
           strcmp(buf, "is") == 0;
  }

  return false;
}

static void push_indent(Scanner *s, uint16_t col) {
  if (s->depth < MAX_DEPTH) {
    s->indents[s->depth++] = col;
  }
}

static void pop_indent(Scanner *s) {
  if (s->depth > 1) {
    s->depth--;
  }
}

bool tree_sitter_milo_external_scanner_scan(
    void *payload,
    TSLexer *lexer,
    const bool *valid_symbols
) {
  Scanner *s = (Scanner *)payload;
  bool in_error_recovery = valid_symbols[ERROR_SENTINEL];

  // Skip whitespace (tracking whether we crossed a newline).
  bool saw_newline = false;
  while (!lexer->eof(lexer)) {
    int32_t c = lexer->lookahead;
    if (c == ' ' || c == '\t' || c == '\r') {
      lexer->advance(lexer, true);
    } else if (c == '\n') {
      saw_newline = true;
      lexer->advance(lexer, true);
    } else {
      break;
    }
  }

  if (lexer->eof(lexer)) {
    return false;
  }

  // Handle `/* ... */` and `// ...` comments:
  // If we see `/*`, emit BLOCK_COMMENT directly (never swallow it into AUTO_SEMI).
  // If we see `//` (not `///`), return false so `extras` matches `line_comment`.
  if (lexer->lookahead == '/') {
    // Wait: could `///` trigger AUTO_SEMI if we saw a newline? YES!
    lexer->mark_end(lexer);
    uint32_t col = lexer->get_column(lexer);
    lexer->advance(lexer, false);
    if (lexer->lookahead == '*') {
      if (valid_symbols[BLOCK_COMMENT]) {
        return scan_block_comment_after_slash(lexer);
      }
      return false;
    }
    if (lexer->lookahead == '/') {
      lexer->advance(lexer, false);
      if (lexer->lookahead == '/') {
        // It's `///` (doc_comment), which starts a new item!
        if (!in_error_recovery && saw_newline && valid_symbols[AUTO_SEMI]) {
          uint16_t top = s->depth > 0 ? s->indents[s->depth - 1] : 0;
          if (col <= top) {
            lexer->result_symbol = AUTO_SEMI;
            return true;
          }
        }
      }
      return false; // `//` line comment -> handled by extras
    }
    // Single `/` is binary division (a continuation) -> no AUTO_SEMI.
    return false;
  }

  // Closing delimiters and explicit separators never need AUTO_SEMI.
  int32_t c = lexer->lookahead;
  if (c == '}') {
    if (valid_symbols[RBRACE]) {
      lexer->advance(lexer, false);
      lexer->mark_end(lexer);
      pop_indent(s);
      lexer->result_symbol = RBRACE;
      return true;
    }
    return false;
  }

  if (c == ')' || c == ']' || c == ',' || c == ';') {
    return false;
  }

  // Check DOT_LBRACE and `..spread` on a new line carefully.
  if (c == '.') {
    lexer->mark_end(lexer);
    uint32_t col = lexer->get_column(lexer);
    lexer->advance(lexer, false);
    if (lexer->lookahead == '{' && valid_symbols[DOT_LBRACE]) {
      lexer->advance(lexer, false);
      lexer->mark_end(lexer);
      uint16_t first_col = peek_first_member_column(lexer);
      push_indent(s, first_col);
      lexer->result_symbol = DOT_LBRACE;
      return true;
    }
    if (lexer->lookahead == '.') {
      lexer->advance(lexer, false);
      bool is_range = (lexer->lookahead == '=' || lexer->lookahead == '<');
      if (!is_range && !in_error_recovery && saw_newline && valid_symbols[AUTO_SEMI]) {
        uint16_t top = s->depth > 0 ? s->indents[s->depth - 1] : 0;
        if (col <= top) {
          lexer->result_symbol = AUTO_SEMI;
          return true;
        }
      }
    }
    return false;
  }

  // Check AUTO_SEMI before matching LBRACE, because `{ a } := ...`
  // on a new line at col <= top_col starts a NEW item!
  if (!in_error_recovery && saw_newline && valid_symbols[AUTO_SEMI]) {
    uint32_t col = lexer->get_column(lexer);
    uint16_t top = s->depth > 0 ? s->indents[s->depth - 1] : 0;
    if (col <= top) {
      lexer->mark_end(lexer);
      if (!is_continuation_start(lexer)) {
        lexer->result_symbol = AUTO_SEMI;
        return true;
      }
      return false;
    }
  }

  if (c == '{' && valid_symbols[LBRACE]) {
    lexer->advance(lexer, false);
    lexer->mark_end(lexer);
    uint16_t first_col = peek_first_member_column(lexer);
    push_indent(s, first_col);
    lexer->result_symbol = LBRACE;
    return true;
  }

  return false;
}
