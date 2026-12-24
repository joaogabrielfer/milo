# The fastest Milo we can write

`fast.milo` in a program's directory does the same as `main.milo`, with only speed in mind. It shows how much the way of writing costs, and what the VM should do by itself. It isn't an example of good Milo.

## What the VM is good at
- **`case` on constructors is a jump table,** one operation for any number of branches. **`case` on numbers isn't:** it tries one branch after another, 50 ns with 4 of them and 735 ns with 256. Until that changes, write a tree of `if`s, or pack the values in an `Int`.
- **A tail call with the same parameters is a loop.** It costs a copy of each argument that changes. A tail call to another function is nearly the same.
- **`+`, `*`, `<` on numbers and `if`** are one operation each.
- **Reading a part of a tuple, a constructor or a module** is one operation.
- **The compiler inlines** small functions that aren't recursive.

## What costs
- **Making a constructor, a tuple or a module:** an allocation, much dearer than arithmetic. So pass state as parameters, not as a record. A function that gives back several values can take a continuation, or be written into its caller.
- **Closures and `list.fold`, `list.map`:** a call that isn't known, for each element. Write the loop.
- **`std/array.milo`:** four parts at each step, so 8 steps for 32,768 elements. Trees with 16 parts at each step have 4. Pack several small numbers in one `Int`: eight squares of a chess board, or six bytes.
- **`panic` checks and tests for the end** in the inner loop, when the caller knows already.
- **An array that something else still holds is copied** when it changes. Pass it, don't keep it in a record.

## Measured, one habit at a time
`python3 programs/costs/run.py`, in ns for each step of a loop:

| Clear way | Clear | Fast | What the fast one does |
|---|---|---|---|
| `map`, `filter` and `fold` in a row | 256 | 122 | One loop (both numbers include making the list) |
| A pair as a result | 104 | 43 | The callee written twice, once for each part |
| A record as the state of a loop | 75 | 28 | Its fields as parameters |
| `list.fold` with a lambda | 132 | 107 | A loop (making the list included) |
| `Option` as a result | 80 | 62 | A number that can't be real |
| Constructors made from a number | 60 | 45 | The number |
| `Fallible` and `?` | 61 | 63 | Nothing to gain |
| A local function that reads what is around it | 24 | 33 | Nothing to gain: extra parameters are slower |

**Fast code should be clear code.** Everything in the first four rows can be the compiler's work, and those that cost nothing already show that it can be done.
