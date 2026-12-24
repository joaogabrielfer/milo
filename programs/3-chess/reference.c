/* Chess engine reference in C, matching main.milo (algorithm, move order, eval, node counts). */

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

enum {
    EMPTY = 0,
    PAWN = 1,
    KNIGHT = 2,
    BISHOP = 3,
    ROOK = 4,
    QUEEN = 5,
    KING = 6
};

enum {
    WHITE = 1,
    BLACK = -1
};

enum {
    FLAG_NORMAL = 0,
    FLAG_DOUBLE = 1,
    FLAG_EP = 2,
    FLAG_CASTLE_K = 3,
    FLAG_CASTLE_Q = 4
};

enum {
    INF = 100000,
    MATE_SCORE = 30000
};

typedef struct {
    int8_t board[64];
    int side;
    bool c_wk;
    bool c_wq;
    bool c_bk;
    bool c_bq;
    int ep;
    int halfmove;
    int fullmove;
    int wk;
    int bk;
} Pos;

static inline int64_t abs_i(int64_t x) { return x < 0 ? -x : x; }
static inline int64_t min_i(int64_t a, int64_t b) { return a < b ? a : b; }
static inline int64_t max_i(int64_t a, int64_t b) { return a > b ? a : b; }
static inline int64_t clamp_i(int64_t x, int64_t lo, int64_t hi) { return min_i(hi, max_i(lo, x)); }

static inline int piece_type(int p) { return p < 0 ? -p : p; }

static inline int pack_move(int from, int to, int promo, int flag, int cap, int moved) {
    return from + to * 64 + promo * 4096 + flag * 32768 + cap * 262144 + moved * 2097152;
}

static inline int move_from(int m) { return m % 64; }
static inline int move_to(int m) { return (m / 64) % 64; }
static inline int move_promo(int m) { return (m / 4096) % 8; }
static inline int move_flag(int m) { return (m / 32768) % 8; }
static inline int move_cap(int m) { return (m / 262144) % 8; }
static inline int move_piece(int m) { return (m / 2097152) % 8; }

static void move_to_uci(int m, char out[6]) {
    if (m == 0) {
        strcpy(out, "0000");
        return;
    }
    int from = move_from(m);
    int to = move_to(m);
    int promo = move_promo(m);
    out[0] = (char)('a' + (from % 8));
    out[1] = (char)('1' + (from / 8));
    out[2] = (char)('a' + (to % 8));
    out[3] = (char)('1' + (to / 8));
    if (promo == QUEEN) { out[4] = 'q'; out[5] = '\0'; }
    else if (promo == ROOK) { out[4] = 'r'; out[5] = '\0'; }
    else if (promo == BISHOP) { out[4] = 'b'; out[5] = '\0'; }
    else if (promo == KNIGHT) { out[4] = 'n'; out[5] = '\0'; }
    else { out[4] = '\0'; }
}

static int fen_piece(char c) {
    switch (c) {
        case 'P': return PAWN;
        case 'N': return KNIGHT;
        case 'B': return BISHOP;
        case 'R': return ROOK;
        case 'Q': return QUEEN;
        case 'K': return KING;
        case 'p': return -PAWN;
        case 'n': return -KNIGHT;
        case 'b': return -BISHOP;
        case 'r': return -ROOK;
        case 'q': return -QUEEN;
        case 'k': return -KING;
        default: return 0;
    }
}

static Pos parse_fen(const char *fen) {
    Pos pos;
    memset(&pos, 0, sizeof(pos));
    pos.wk = 4;
    pos.bk = 60;
    pos.ep = -1;
    pos.fullmove = 1;

    const char *p = fen;
    int file = 0, rank = 7;
    while (*p && *p != ' ') {
        char c = *p++;
        if (c == '/') {
            file = 0;
            rank--;
        } else if (c >= '1' && c <= '8') {
            file += c - '0';
        } else {
            int pc = fen_piece(c);
            int sq = rank * 8 + file;
            pos.board[sq] = (int8_t)pc;
            if (pc == KING) pos.wk = sq;
            if (pc == -KING) pos.bk = sq;
            file++;
        }
    }
    while (*p == ' ') p++;
    pos.side = (*p == 'b') ? BLACK : WHITE;
    if (*p) p++;
    while (*p == ' ') p++;
    while (*p && *p != ' ') {
        if (*p == 'K') pos.c_wk = true;
        else if (*p == 'Q') pos.c_wq = true;
        else if (*p == 'k') pos.c_bk = true;
        else if (*p == 'q') pos.c_bq = true;
        p++;
    }
    while (*p == ' ') p++;
    if (*p && *p != '-') {
        int f = p[0] - 'a';
        int r = p[1] - '1';
        if (f >= 0 && f <= 7 && r >= 0 && r <= 7) {
            pos.ep = r * 8 + f;
        }
        p += 2;
    } else if (*p == '-') {
        p++;
    }
    while (*p == ' ') p++;
    if (*p >= '0' && *p <= '9') {
        int n = 0;
        while (*p >= '0' && *p <= '9') n = n * 10 + (*p++ - '0');
        pos.halfmove = n;
    }
    while (*p == ' ') p++;
    if (*p >= '0' && *p <= '9') {
        int n = 0;
        while (*p >= '0' && *p <= '9') n = n * 10 + (*p++ - '0');
        pos.fullmove = n;
    }
    return pos;
}

static inline bool has_piece(const Pos *pos, int f, int r, int p) {
    return f >= 0 && f <= 7 && r >= 0 && r <= 7 && pos->board[r * 8 + f] == p;
}

static bool ray_attacks(const Pos *pos, int f, int r, int df, int dr, int p1, int p2) {
    for (;;) {
        f += df;
        r += dr;
        if (f < 0 || f > 7 || r < 0 || r > 7) return false;
        int p = pos->board[r * 8 + f];
        if (p != 0) return p == p1 || p == p2;
    }
}

static bool is_attacked(const Pos *pos, int sq, int by_side) {
    int f = sq % 8;
    int r = sq / 8;
    int pr = r - by_side;
    if (has_piece(pos, f - 1, pr, by_side) || has_piece(pos, f + 1, pr, by_side)) return true;

    int ek = (by_side == WHITE) ? pos->wk : pos->bk;
    int64_t df = abs_i(f - (ek % 8));
    int64_t dr = abs_i(r - (ek / 8));
    if (df <= 1 && dr <= 1 && (df + dr > 0)) return true;

    int kn = by_side * KNIGHT;
    if (has_piece(pos, f - 2, r - 1, kn) || has_piece(pos, f - 2, r + 1, kn) ||
        has_piece(pos, f - 1, r - 2, kn) || has_piece(pos, f - 1, r + 2, kn) ||
        has_piece(pos, f + 1, r - 2, kn) || has_piece(pos, f + 1, r + 2, kn) ||
        has_piece(pos, f + 2, r - 1, kn) || has_piece(pos, f + 2, r + 1, kn)) {
        return true;
    }

    int rq = by_side * ROOK;
    int qn = by_side * QUEEN;
    if (ray_attacks(pos, f, r, 1, 0, rq, qn) || ray_attacks(pos, f, r, -1, 0, rq, qn) ||
        ray_attacks(pos, f, r, 0, 1, rq, qn) || ray_attacks(pos, f, r, 0, -1, rq, qn)) {
        return true;
    }

    int bs = by_side * BISHOP;
    return ray_attacks(pos, f, r, 1, 1, bs, qn) || ray_attacks(pos, f, r, 1, -1, bs, qn) ||
           ray_attacks(pos, f, r, -1, 1, bs, qn) || ray_attacks(pos, f, r, -1, -1, bs, qn);
}

static bool in_check(const Pos *pos) {
    int ksq = (pos->side == WHITE) ? pos->wk : pos->bk;
    return is_attacked(pos, ksq, -pos->side);
}

static Pos make_move(const Pos *pos, int m) {
    Pos next = *pos;
    int from = move_from(m);
    int to = move_to(m);
    int promo = move_promo(m);
    int flag = move_flag(m);
    int cap = move_cap(m);
    int moved = move_piece(m);
    int side = pos->side;

    next.board[from] = 0;
    next.board[to] = (int8_t)(promo != 0 ? side * promo : side * moved);
    if (flag == FLAG_EP) {
        next.board[side == WHITE ? to - 8 : to + 8] = 0;
    } else if (flag == FLAG_CASTLE_K) {
        int r_from = (side == WHITE) ? 7 : 63;
        int r_to = (side == WHITE) ? 5 : 61;
        next.board[r_from] = 0;
        next.board[r_to] = (int8_t)(side * ROOK);
    } else if (flag == FLAG_CASTLE_Q) {
        int r_from = (side == WHITE) ? 0 : 56;
        int r_to = (side == WHITE) ? 3 : 59;
        next.board[r_from] = 0;
        next.board[r_to] = (int8_t)(side * ROOK);
    }

    next.ep = (flag == FLAG_DOUBLE) ? (side == WHITE ? from + 8 : from - 8) : -1;
    if (side == WHITE && moved == KING) next.wk = to;
    if (side == BLACK && moved == KING) next.bk = to;
    next.c_wk = pos->c_wk && from != 4 && to != 4 && from != 7 && to != 7;
    next.c_wq = pos->c_wq && from != 4 && to != 4 && from != 0 && to != 0;
    next.c_bk = pos->c_bk && from != 60 && to != 60 && from != 63 && to != 63;
    next.c_bq = pos->c_bq && from != 60 && to != 60 && from != 56 && to != 56;
    next.halfmove = (moved == PAWN || cap != 0) ? 0 : pos->halfmove + 1;
    next.fullmove = (side == BLACK) ? pos->fullmove + 1 : pos->fullmove;
    next.side = -side;
    return next;
}

static inline bool is_legal_after(int prev_side, const Pos *next) {
    int ksq = (prev_side == WHITE) ? next->wk : next->bk;
    return !is_attacked(next, ksq, -prev_side);
}

/* Move generation pushes backwards from buf[256] so order matches Milo's list consing exactly. */

static inline void add_promos(int from, int to, int cap, int *buf, int *idx) {
    buf[--(*idx)] = pack_move(from, to, KNIGHT, FLAG_NORMAL, cap, PAWN);
    buf[--(*idx)] = pack_move(from, to, BISHOP, FLAG_NORMAL, cap, PAWN);
    buf[--(*idx)] = pack_move(from, to, ROOK, FLAG_NORMAL, cap, PAWN);
    buf[--(*idx)] = pack_move(from, to, QUEEN, FLAG_NORMAL, cap, PAWN);
}

static void gen_pawn(const Pos *pos, int sq, bool caps_only, int *buf, int *idx) {
    int side = pos->side;
    int f = sq % 8;
    int r = sq / 8;
    int promo_rank = (side == WHITE) ? 6 : 1;
    int start_rank = (side == WHITE) ? 1 : 6;
    int fwd = sq + side * 8;

    if (f > 0) {
        int to = fwd - 1;
        int t = pos->board[to];
        if (t * side < 0) {
            int cap = piece_type(t);
            if (r == promo_rank) add_promos(sq, to, cap, buf, idx);
            else buf[--(*idx)] = pack_move(sq, to, 0, FLAG_NORMAL, cap, PAWN);
        } else if (to == pos->ep) {
            buf[--(*idx)] = pack_move(sq, to, 0, FLAG_EP, PAWN, PAWN);
        }
    }

    if (f < 7) {
        int to = fwd + 1;
        int t = pos->board[to];
        if (t * side < 0) {
            int cap = piece_type(t);
            if (r == promo_rank) add_promos(sq, to, cap, buf, idx);
            else buf[--(*idx)] = pack_move(sq, to, 0, FLAG_NORMAL, cap, PAWN);
        } else if (to == pos->ep) {
            buf[--(*idx)] = pack_move(sq, to, 0, FLAG_EP, PAWN, PAWN);
        }
    }

    if (pos->board[fwd] == 0) {
        if (r == promo_rank) {
            add_promos(sq, fwd, 0, buf, idx);
        } else if (!caps_only) {
            buf[--(*idx)] = pack_move(sq, fwd, 0, FLAG_NORMAL, 0, PAWN);
            if (r == start_rank) {
                int fwd2 = fwd + side * 8;
                if (pos->board[fwd2] == 0) {
                    buf[--(*idx)] = pack_move(sq, fwd2, 0, FLAG_DOUBLE, 0, PAWN);
                }
            }
        }
    }
}

static inline void try_step(const Pos *pos, int from, int nf, int nr, int pt, bool caps_only, int *buf, int *idx) {
    if (nf < 0 || nf > 7 || nr < 0 || nr > 7) return;
    int to = nr * 8 + nf;
    int t = pos->board[to];
    if (t == 0) {
        if (!caps_only) buf[--(*idx)] = pack_move(from, to, 0, FLAG_NORMAL, 0, pt);
    } else if (t * pos->side < 0) {
        buf[--(*idx)] = pack_move(from, to, 0, FLAG_NORMAL, piece_type(t), pt);
    }
}

static void gen_knight(const Pos *pos, int sq, bool caps_only, int *buf, int *idx) {
    int f = sq % 8;
    int r = sq / 8;
    try_step(pos, sq, f - 2, r - 1, KNIGHT, caps_only, buf, idx);
    try_step(pos, sq, f - 2, r + 1, KNIGHT, caps_only, buf, idx);
    try_step(pos, sq, f - 1, r - 2, KNIGHT, caps_only, buf, idx);
    try_step(pos, sq, f - 1, r + 2, KNIGHT, caps_only, buf, idx);
    try_step(pos, sq, f + 1, r - 2, KNIGHT, caps_only, buf, idx);
    try_step(pos, sq, f + 1, r + 2, KNIGHT, caps_only, buf, idx);
    try_step(pos, sq, f + 2, r - 1, KNIGHT, caps_only, buf, idx);
    try_step(pos, sq, f + 2, r + 1, KNIGHT, caps_only, buf, idx);
}

static void gen_ray(const Pos *pos, int from, int f, int r, int df, int dr, int pt, bool caps_only, int *buf, int *idx) {
    for (;;) {
        f += df;
        r += dr;
        if (f < 0 || f > 7 || r < 0 || r > 7) return;
        int to = r * 8 + f;
        int t = pos->board[to];
        if (t == 0) {
            if (!caps_only) buf[--(*idx)] = pack_move(from, to, 0, FLAG_NORMAL, 0, pt);
        } else {
            if (t * pos->side < 0) {
                buf[--(*idx)] = pack_move(from, to, 0, FLAG_NORMAL, piece_type(t), pt);
            }
            return;
        }
    }
}

static void gen_bishop(const Pos *pos, int sq, int pt, bool caps_only, int *buf, int *idx) {
    int f = sq % 8, r = sq / 8;
    gen_ray(pos, sq, f, r, 1, 1, pt, caps_only, buf, idx);
    gen_ray(pos, sq, f, r, 1, -1, pt, caps_only, buf, idx);
    gen_ray(pos, sq, f, r, -1, 1, pt, caps_only, buf, idx);
    gen_ray(pos, sq, f, r, -1, -1, pt, caps_only, buf, idx);
}

static void gen_rook(const Pos *pos, int sq, int pt, bool caps_only, int *buf, int *idx) {
    int f = sq % 8, r = sq / 8;
    gen_ray(pos, sq, f, r, 1, 0, pt, caps_only, buf, idx);
    gen_ray(pos, sq, f, r, -1, 0, pt, caps_only, buf, idx);
    gen_ray(pos, sq, f, r, 0, 1, pt, caps_only, buf, idx);
    gen_ray(pos, sq, f, r, 0, -1, pt, caps_only, buf, idx);
}

static void gen_king(const Pos *pos, int sq, bool caps_only, int *buf, int *idx) {
    int f = sq % 8, r = sq / 8;
    try_step(pos, sq, f - 1, r - 1, KING, caps_only, buf, idx);
    try_step(pos, sq, f - 1, r, KING, caps_only, buf, idx);
    try_step(pos, sq, f - 1, r + 1, KING, caps_only, buf, idx);
    try_step(pos, sq, f, r - 1, KING, caps_only, buf, idx);
    try_step(pos, sq, f, r + 1, KING, caps_only, buf, idx);
    try_step(pos, sq, f + 1, r - 1, KING, caps_only, buf, idx);
    try_step(pos, sq, f + 1, r, KING, caps_only, buf, idx);
    try_step(pos, sq, f + 1, r + 1, KING, caps_only, buf, idx);
    if (caps_only) return;
    if (pos->side == WHITE) {
        if (pos->c_wk && pos->board[5] == 0 && pos->board[6] == 0 &&
            !is_attacked(pos, 4, BLACK) && !is_attacked(pos, 5, BLACK) && !is_attacked(pos, 6, BLACK)) {
            buf[--(*idx)] = pack_move(4, 6, 0, FLAG_CASTLE_K, 0, KING);
        }
        if (pos->c_wq && pos->board[3] == 0 && pos->board[2] == 0 && pos->board[1] == 0 &&
            !is_attacked(pos, 4, BLACK) && !is_attacked(pos, 3, BLACK) && !is_attacked(pos, 2, BLACK)) {
            buf[--(*idx)] = pack_move(4, 2, 0, FLAG_CASTLE_Q, 0, KING);
        }
    } else {
        if (pos->c_bk && pos->board[61] == 0 && pos->board[62] == 0 &&
            !is_attacked(pos, 60, WHITE) && !is_attacked(pos, 61, WHITE) && !is_attacked(pos, 62, WHITE)) {
            buf[--(*idx)] = pack_move(60, 62, 0, FLAG_CASTLE_K, 0, KING);
        }
        if (pos->c_bq && pos->board[59] == 0 && pos->board[58] == 0 && pos->board[57] == 0 &&
            !is_attacked(pos, 60, WHITE) && !is_attacked(pos, 59, WHITE) && !is_attacked(pos, 58, WHITE)) {
            buf[--(*idx)] = pack_move(60, 58, 0, FLAG_CASTLE_Q, 0, KING);
        }
    }
}

static int gen_pseudo(const Pos *pos, bool caps_only, int buf[256]) {
    int idx = 256;
    for (int sq = 63; sq >= 0; sq--) {
        int p = pos->board[sq];
        if (p * pos->side <= 0) continue;
        int pt = piece_type(p);
        if (pt == PAWN) gen_pawn(pos, sq, caps_only, buf, &idx);
        else if (pt == KNIGHT) gen_knight(pos, sq, caps_only, buf, &idx);
        else if (pt == BISHOP) gen_bishop(pos, sq, BISHOP, caps_only, buf, &idx);
        else if (pt == ROOK) gen_rook(pos, sq, ROOK, caps_only, buf, &idx);
        else if (pt == QUEEN) {
            gen_bishop(pos, sq, QUEEN, caps_only, buf, &idx);
            gen_rook(pos, sq, QUEEN, caps_only, buf, &idx);
        } else {
            gen_king(pos, sq, caps_only, buf, &idx);
        }
    }
    return idx;
}

/* --- Evaluation (identical to eval.milo) --- */

static inline int64_t center_file_dist(int64_t file) { return max_i(3 - file, file - 4); }
static inline int64_t center_rank_dist(int64_t rank) { return max_i(3 - rank, rank - 4); }
static inline int64_t center_manhattan(int64_t file, int64_t rank) {
    return center_file_dist(file) + center_rank_dist(rank);
}
static inline int64_t edge_dist(int64_t file, int64_t rank) {
    return min_i(min_i(file, 7 - file), min_i(rank, 7 - rank));
}
static inline int64_t king_dist(int64_t sq1, int64_t sq2) {
    return max_i(abs_i((sq1 % 8) - (sq2 % 8)), abs_i((sq1 / 8) - (sq2 / 8)));
}
static inline int64_t rel_rank(int64_t rank, int64_t side) {
    return side == 1 ? rank : 7 - rank;
}

static inline int64_t material_mg(int64_t pt) {
    if (pt == 1) return 100;
    if (pt == 2) return 320;
    if (pt == 3) return 330;
    if (pt == 4) return 500;
    if (pt == 5) return 900;
    return 0;
}

static inline int64_t material_eg(int64_t pt) {
    if (pt == 1) return 120;
    if (pt == 2) return 300;
    if (pt == 3) return 320;
    if (pt == 4) return 520;
    if (pt == 5) return 920;
    return 0;
}

static inline int64_t piece_phase(int64_t pt) {
    if (pt == 2 || pt == 3) return 1;
    if (pt == 4) return 2;
    if (pt == 5) return 4;
    return 0;
}

static inline int64_t taper(int64_t mg, int64_t eg, int64_t phase) {
    int64_t p = clamp_i(phase, 0, 24);
    return (mg * p + eg * (24 - p)) / 24;
}

static inline int64_t pawn_mg(int64_t file, int64_t rank) {
    int64_t adv = max_i(0, rank - 1);
    int64_t center = 3 - center_file_dist(file);
    int64_t center_bonus = (rank >= 2 && rank <= 5) ? center * 6 : center * 2;
    return clamp_i(adv * adv * 2 + center_bonus - 8, -20, 60);
}

static inline int64_t pawn_eg(int64_t file, int64_t rank) {
    int64_t adv = max_i(0, rank - 1);
    int64_t edge = center_file_dist(file);
    return clamp_i(adv * adv * 4 + edge * 3 - 5, -10, 110);
}

static inline int64_t knight_mg(int64_t file, int64_t rank) {
    int64_t cd = center_manhattan(file, rank);
    int64_t ed = edge_dist(file, rank);
    int64_t outpost = (rank >= 3 && rank <= 5 && center_file_dist(file) <= 1) ? 10 : 0;
    return clamp_i(28 - cd * 9 + ed * 4 + outpost, -50, 35);
}

static inline int64_t knight_eg(int64_t file, int64_t rank) {
    int64_t cd = center_manhattan(file, rank);
    return clamp_i(20 - cd * 7, -35, 25);
}

static inline int64_t bishop_mg(int64_t file, int64_t rank) {
    int64_t cd = center_manhattan(file, rank);
    int64_t diag = 7 - abs_i(file - rank);
    int64_t adiag = 7 - abs_i(file + rank - 7);
    int64_t long_diag = max_i(diag, adiag);
    int64_t back = (rank == 0) ? -10 : 0;
    return clamp_i(10 - cd * 4 + (long_diag - 4) * 3 + back, -25, 25);
}

static inline int64_t bishop_eg(int64_t file, int64_t rank) {
    int64_t cd = center_manhattan(file, rank);
    return clamp_i(12 - cd * 4, -20, 16);
}

static inline int64_t rook_mg(int64_t file, int64_t rank) {
    int64_t cf = 3 - center_file_dist(file);
    int64_t seventh = (rank == 6) ? 24 : 0;
    return clamp_i(cf * 4 + seventh - 6, -10, 35);
}

static inline int64_t rook_eg(int64_t file, int64_t rank) {
    int64_t seventh = (rank == 6) ? 20 : 0;
    int64_t active = (rank >= 4) ? 6 : 0;
    return clamp_i(seventh + active - 4, -10, 30);
}

static inline int64_t queen_mg(int64_t file, int64_t rank) {
    int64_t cd = center_manhattan(file, rank);
    int64_t early = (rank >= 5) ? -6 : 0;
    return clamp_i(8 - cd * 3 + early, -20, 15);
}

static inline int64_t queen_eg(int64_t file, int64_t rank) {
    int64_t cd = center_manhattan(file, rank);
    return clamp_i(16 - cd * 5, -25, 20);
}

static inline int64_t king_mg(int64_t file, int64_t rank) {
    int64_t corner = center_file_dist(file);
    int64_t back = (rank == 0) ? 16 : (rank == 1 ? 4 : -14 * rank);
    return clamp_i(back + corner * 8 - 10, -70, 35);
}

static inline int64_t king_eg(int64_t file, int64_t rank) {
    int64_t cd = center_manhattan(file, rank);
    return clamp_i(32 - cd * 10, -40, 35);
}

static inline int64_t pst_mg(int64_t pt, int64_t file, int64_t rank) {
    if (pt == 1) return pawn_mg(file, rank);
    if (pt == 2) return knight_mg(file, rank);
    if (pt == 3) return bishop_mg(file, rank);
    if (pt == 4) return rook_mg(file, rank);
    if (pt == 5) return queen_mg(file, rank);
    return king_mg(file, rank);
}

static inline int64_t pst_eg(int64_t pt, int64_t file, int64_t rank) {
    if (pt == 1) return pawn_eg(file, rank);
    if (pt == 2) return knight_eg(file, rank);
    if (pt == 3) return bishop_eg(file, rank);
    if (pt == 4) return rook_eg(file, rank);
    if (pt == 5) return queen_eg(file, rank);
    return king_eg(file, rank);
}

static inline int64_t king_tropism(int64_t pt, int64_t dist) {
    int64_t w = (pt == 5) ? 5 : (pt == 4 ? 3 : ((pt == 2 || pt == 3) ? 2 : 0));
    return w * clamp_i(7 - dist, 0, 6);
}

static inline int64_t pawn_struct_mg(int64_t rel_r, int64_t is_passed, int64_t is_isolated, int64_t is_doubled, int64_t is_defended) {
    int64_t passed_b = is_passed ? 8 + rel_r * rel_r * 2 : 0;
    int64_t iso_p = is_isolated ? -14 : 0;
    int64_t dbl_p = is_doubled ? -12 : 0;
    int64_t def_b = is_defended ? 6 + rel_r * 2 : 0;
    return passed_b + iso_p + dbl_p + def_b;
}

static inline int64_t pawn_struct_eg(int64_t rel_r, int64_t is_passed, int64_t is_isolated, int64_t is_doubled, int64_t my_kd, int64_t enemy_kd) {
    int64_t passed_b = is_passed ? 15 + rel_r * rel_r * 5 + clamp_i(enemy_kd * 4 - my_kd * 2, -12, 24) : 0;
    int64_t iso_p = is_isolated ? -16 : 0;
    int64_t dbl_p = is_doubled ? -16 : 0;
    return passed_b + iso_p + dbl_p;
}

static bool has_pawn_in_file(const Pos *pos, int file, int pawn_val, int skip_rank) {
    if (file < 0 || file > 7) return false;
    for (int r = 1; r <= 6; r++) {
        if (r != skip_rank && pos->board[r * 8 + file] == pawn_val) return true;
    }
    return false;
}

static bool has_enemy_pawn_ahead(const Pos *pos, int file, int rank, int side) {
    if (file < 0 || file > 7) return false;
    int enemy_pawn = -side;
    for (int r = rank + side; r >= 1 && r <= 6; r += side) {
        if (pos->board[r * 8 + file] == enemy_pawn) return true;
    }
    return false;
}

static int evaluate(const Pos *pos) {
    int64_t mg = 0, eg = 0, phase = 0;
    int wb = 0, bb = 0;
    for (int sq = 0; sq < 64; sq++) {
        int p = pos->board[sq];
        if (p == 0) continue;
        int s = p > 0 ? 1 : -1;
        int pt = p > 0 ? p : -p;
        int file = sq % 8;
        int rank = sq / 8;
        int64_t rr = rel_rank(rank, s);
        int enemy_king = (s == 1) ? pos->bk : pos->wk;
        int my_king = (s == 1) ? pos->wk : pos->bk;

        int64_t val_mg = material_mg(pt) + pst_mg(pt, file, rr) + king_tropism(pt, king_dist(sq, enemy_king));
        int64_t val_eg = material_eg(pt) + pst_eg(pt, file, rr);
        int64_t pmg = 0, peg = 0;
        if (pt == 1) {
            int passed = !(has_enemy_pawn_ahead(pos, file, rank, s) ||
                           has_enemy_pawn_ahead(pos, file - 1, rank, s) ||
                           has_enemy_pawn_ahead(pos, file + 1, rank, s));
            int iso = !(has_pawn_in_file(pos, file - 1, s, -1) ||
                        has_pawn_in_file(pos, file + 1, s, -1));
            int dbl = has_pawn_in_file(pos, file, s, rank);
            int br = rank - s;
            int def = 0;
            if (br >= 1 && br <= 6) {
                if ((file > 0 && pos->board[br * 8 + file - 1] == s) ||
                    (file < 7 && pos->board[br * 8 + file + 1] == s)) {
                    def = 1;
                }
            }
            pmg = pawn_struct_mg(rr, passed, iso, dbl, def);
            peg = pawn_struct_eg(rr, passed, iso, dbl, king_dist(sq, my_king), king_dist(sq, enemy_king));
        }
        if (p == 3) wb++;
        if (p == -3) bb++;
        mg += s * (val_mg + pmg);
        eg += s * (val_eg + peg);
        phase += piece_phase(pt);
    }
    int64_t mg_final = mg + (wb >= 2 ? 30 : 0) - (bb >= 2 ? 30 : 0);
    int64_t eg_final = eg + (wb >= 2 ? 50 : 0) - (bb >= 2 ? 50 : 0);
    int64_t score_white = taper(mg_final, eg_final, phase);
    return (int)(score_white * pos->side);
}

/* --- Search (identical to search.milo) --- */

static inline int move_score(int m) {
    int cap = move_cap(m);
    int promo = move_promo(m);
    int piece = move_piece(m);
    int cap_s = cap != 0 ? 1000 + cap * 100 - piece * 10 : 0;
    int promo_s = promo != 0 ? 800 + promo * 50 : 0;
    return cap_s + promo_s;
}

static int order_moves(const int *in, int count, int out[256]) {
    int tacs[256], quiets[256];
    int nt = 0, nq = 0;
    for (int i = 0; i < count; i++) {
        int m = in[i];
        int s = move_score(m);
        if (s > 0) {
            int j = nt;
            while (j > 0 && s > move_score(tacs[j - 1])) {
                tacs[j] = tacs[j - 1];
                j--;
            }
            tacs[j] = m;
            nt++;
        } else {
            quiets[nq++] = m;
        }
    }
    memcpy(out, tacs, (size_t)nt * sizeof(int));
    memcpy(out + nt, quiets, (size_t)nq * sizeof(int));
    return nt + nq;
}

static int qsearch(const Pos *pos, int alpha, int beta, int64_t *nodes) {
    (*nodes)++;
    int stand_pat = evaluate(pos);
    if (stand_pat >= beta) return beta;
    if (stand_pat > alpha) alpha = stand_pat;

    int raw[256], ordered[256];
    int start = gen_pseudo(pos, true, raw);
    int n = order_moves(raw + start, 256 - start, ordered);

    for (int i = 0; i < n; i++) {
        Pos next = make_move(pos, ordered[i]);
        if (!is_legal_after(pos->side, &next)) continue;
        int score = -qsearch(&next, -beta, -alpha, nodes);
        if (score >= beta) return beta;
        if (score > alpha) alpha = score;
    }
    return alpha;
}

static int negamax(const Pos *pos, int depth, int alpha, int beta, int ply, int *best_move_out, int64_t *nodes) {
    if (depth <= 0) {
        if (best_move_out) *best_move_out = 0;
        return qsearch(pos, alpha, beta, nodes);
    }
    (*nodes)++;
    int raw[256], ordered[256];
    int start = gen_pseudo(pos, false, raw);
    int n = order_moves(raw + start, 256 - start, ordered);

    int best_m = 0;
    int best_s = -INF;
    int legal = 0;
    for (int i = 0; i < n; i++) {
        int m = ordered[i];
        Pos next = make_move(pos, m);
        if (!is_legal_after(pos->side, &next)) continue;
        int score = -negamax(&next, depth - 1, -beta, -alpha, ply + 1, NULL, nodes);
        if (score > best_s) {
            best_s = score;
            best_m = m;
        }
        if (score > alpha) alpha = score;
        if (alpha >= beta) {
            if (best_move_out) *best_move_out = best_m;
            return best_s;
        }
        legal++;
    }
    if (legal == 0) {
        if (best_move_out) *best_move_out = 0;
        return in_check(pos) ? -MATE_SCORE + ply : 0;
    }
    if (best_move_out) *best_move_out = best_m;
    return best_s;
}

static int64_t run_position(const char *name, const char *fen, int depth) {
    Pos pos = parse_fen(fen);
    int best_m = 0;
    int64_t nodes = 0;
    int score = negamax(&pos, depth, -INF, INF, 0, &best_m, &nodes);
    char uci[6];
    move_to_uci(best_m, uci);
    printf("%s depth=%d best=%s score=%d nodes=%lld\n", name, depth, uci, score, (long long)nodes);
    return nodes;
}

int main(void) {
    int64_t n1 = run_position("mate1", "6k1/5ppp/8/8/8/8/5PPP/4R1K1 w - - 0 1", 2);
    int64_t n2 = run_position("mate2_w", "3r2k1/5ppp/8/8/8/8/4QPPP/4R1K1 w - - 0 1", 4);
    int64_t n3 = run_position("mate2_b", "6k1/5ppp/8/q7/8/8/4rPPP/3R2K1 b - - 0 1", 4);
    int64_t n4 = run_position("kiwipete", "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq -", 3);
    int64_t n5 = run_position("pos3", "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - -", 4);
    printf("total_nodes=%lld\n", (long long)(n1 + n2 + n3 + n4 + n5));
    return 0;
}
