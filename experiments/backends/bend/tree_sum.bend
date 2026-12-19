# Build a full binary tree of depth D, then sum its leaves. Bend numbers are u24 (wrapping).
type BTree:
  Leaf { val }
  Node { ~left, ~right }

def gen(d, x):
  switch d:
    case 0:
      return BTree/Leaf(x)
    case _:
      return BTree/Node(gen(d-1, x * 2), gen(d-1, x * 2 + 1))

def sum(t):
  fold t:
    case BTree/Leaf:
      return t.val
    case BTree/Node:
      return t.left + t.right

def main():
  return sum(gen(22, 0))
