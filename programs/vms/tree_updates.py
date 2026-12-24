def grow(n): return None if n == 0 else (grow(n-1), n, grow(n-1))
def bump(t):
    if t is None: return None
    l, v, r = t
    return (bump(l), v + 1, bump(r))
def insert(t, x):
    if t is None: return (None, x, None)
    l, v, r = t
    if x < v: return (insert(l, x), v, r)
    if x > v: return (l, v, insert(r, x))
    return t
def total(t): return 0 if t is None else total(t[0]) + t[1] + total(t[2])
a = grow(15)
for _ in range(40): a = bump(a)
b = None
for n in range(100000, 0, -1): b = insert(b, (n * 7919) % 20011)
print(total(a), total(b))
