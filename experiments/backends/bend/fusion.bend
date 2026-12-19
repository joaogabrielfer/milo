# Apply `not` 2^N times to a lambda-encoded boolean.
T = λt λf t
Not = λb λt λf (b f t)
Twice = λg λx (g (g x))
Pow2 = λn λf switch n { 0: f; _: (Twice (Pow2 n-1 f)) }
main = (Pow2 24 Not T 1 0)
