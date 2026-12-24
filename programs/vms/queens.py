def safe(q, d, xs):
    while xs is not None:
        x, xs = xs
        if q == x or q == x + d or q == x - d: return False
        d += 1
    return True
def place(n, row, board):
    if row == 0: return 1
    acc = 0
    for q in range(1, n + 1):
        if safe(q, 1, board): acc += place(n, row - 1, (q, board))
    return acc
print(place(10, 10, None))
