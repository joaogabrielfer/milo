# The fastest Milo we can write

`fast.milo` in a program's directory does the same as `main.milo`, with only speed in mind. It shows how much the way of writing costs, and what the VM should do by itself. It isn't an example of good Milo.

## What the VM is good at
- **`case` on an `Int` is a jump table.** `case n of | 0 => 12 | 1 => 99 | … | 255 => 7 | _ => 0` is one operation, for any number of branches that are next to each other. It replaces constant arrays: CRC tables, `2 ^ n`, xor of two groups of four bits (`case a * 16 + b of`), piece values by square.
- **A tail call with the same parameters is a loop.** It costs a copy of each argument that changes. A tail call to another function is nearly the same.
- **`+`, `*`, `<` on numbers and `if`** are one operation each.
- **Reading a part of a tuple, a constructor or a module** is one operation.
- **The compiler inlines** small functions that aren't recursive.

## What costs
- **Making a constructor, a tuple or a module:** an allocation, much dearer than arithmetic. So pass state as parameters, not as a record. A function that gives back several values can take a continuation, or be written into its caller.
- **Closures and `list.fold`, `list.map`:** a call that isn't known, for each element. Write the loop.
- **`Fallible` with `?`** makes a value and tests it. In an inner loop, use a number that can't be real, or go to the error by a tail call.
- **`std/array.milo`:** four parts at each step, so 8 steps for 32,768 elements. Trees with 16 parts at each step have 4. Pack several small numbers in one `Int`: eight squares of a chess board, or six bytes.
- **`panic` checks and tests for the end** in the inner loop, when the caller knows already.
- **An array that something else still holds is copied** when it changes. Pass it, don't keep it in a record.
