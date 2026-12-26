# Code as a database

**Status:** proposed (2026-12-26), nothing approved and no store built. The effects for agents run on today's compiler with a pretend codebase (`milo test examples/agent.milo`, 3 checks). The merge problem and the numbers below are real. The syntax is that of `docs/`.

## Summary

The idea: keep Milo code as a database of definitions, as Unison does, and show it as text. My recommendation is to **do most of it, but not to start by replacing the files:**

1. **An index.** The compiler builds a database from the text. It can be deleted at any time.
2. **A record of what text can't say:** which edit was a rename, why it was made, which checks passed.
3. **The database as the original,** with text as a view of it. Only if it passes [some tests](#when-could-the-database-be-the-original).

Nearly everything below comes from step 1: safer merges, cached tests, tools for agents, and data for models.

## What others do

| | What is stored | How it went |
|---|---|---|
| [Unison](https://www.unison-lang.org/docs/the-big-idea/) | Syntax trees in SQLite, each under a hash of its content. Names are apart. Text is printed when you ask. | Works, with renames that are free, [cached tests](https://github.com/unisonweb/unison), and merges by definition. The cost is that Git, GitHub and `grep` don't see the code, so they built their own. |
| [Blood](https://blood-lang.org/) (Kit Langton) | [Announced](https://note.com/noptium/n/ne56c3a66f038?hl=en) as code in SQLite by hash, with "zero-cost worktrees" and "semantic merging" | The [public repository](https://github.com/anomalyco/blood) has ordinary `.blood` files and a cache outside the project. Its pages don't mention the database. A one-line change in 3.6 million lines is checked in about 0.2 s, by their own account. |
| [Blood](https://github.com/jkindrix/blood) (jkindrix) | Hashes and a local store, for builds | Another language with the same name, a research project |

**So Blood seems to be at step 1 too.** I couldn't read the original announcement, only quotes of it.

## Why Milo would gain more than most

**In Milo, a definition can change its meaning when its text doesn't.** `==` depends on which `Eq` is in scope. Two people change one file ([`examples/merge`](./examples/merge)):

```milo
implicit Eq Price = { eq a b = cents a / 100 == cents b / 100 }    // one: compare whole euros

is_full_price := same offer first_price                            // the other: new code, needs cents
```

`git merge-file` finds no conflict. Before the merge `is_full_price` is `False`, and after it `True`. A test catches this only if somebody wrote one. An index sees it without a test, because the new definition was written against another `Eq`:

```text
merged, and 1 definition means something else now:
  is_full_price   uses `Eq Price`, which changed on the other side
```

**Every Milo test can be cached.** A `@test` runs against a fake root, with a fixed clock and files in memory, so its result only depends on code. Unison has to run its tests with effects again each time.

**The persistence proposal gets its missing check.** [Its main danger](../persistence/README.md#versions) is changing a saved type and forgetting to add a version. The index knows what the type was at the last release, so it can say so.

## The index

One SQLite file, `.milo/index`, that isn't in Git.

| Table | One row for |
|---|---|
| `definitions` | Each version of a definition: its tree, its text, its hashes |
| `names` | Each name in each version of the program, and the definition that it means |
| `uses` | Each reference from one definition to another, and each implicit that was chosen |
| `results` | A type, a test result, machine code, or a proof, under the hash that it depends on |

**One hash isn't enough.** Each question needs its own:

| Hash | Of | Answers |
|---|---|---|
| `looks` | The exact text, with comments | What do I show? Did `.@source` change? |
| `own` | The tree, without comments and names of local variables. Other definitions count by name. | Did somebody change this definition? For diffs, reviews, and history. |
| `type` | Its type | Do its callers need to be checked again? |
| `full` | Like `own`, but others count by *their* `full` hash, with the implicits that were chosen | Does it still do the same? For tests, machine code, and proofs. |

With `full` alone, changing `map` would show half the program as edited. With `own` alone, a cached test could be wrong.

**What Milo makes hard:**

- **Names are often meaning.** Fields, constructors and atoms can't be thrown away like local names.
- **Constructors and sealed types are only equal to themselves.** Two `Circle Float` in two files are different, so their path is part of the hash. Unison uses a random number there, which text has no place for.
- **Functions that call each other** get one hash as a group.
- **Order counts sometimes:** `deriving Ord` compares fields in the order they were written.
- **The compiler's rules count too.** A cached result has to carry the version of the language's meaning that it was made with. This also goes for "permanent" proofs.

## Why not the database as the original, right away?

- **The language still changes every week.** Old text can be parsed by a new compiler. Old trees need a migration for each change.
- **A broken index is deleted. A broken original is lost work.**
- **Everything outside would stop seeing the code:** GitHub, code review, `grep`, editors, and AI models, which learned on text.
- **A project isn't only Milo.** Documents, Rust, and settings change in the same commit.
- **It gives little more than step 1.** Renames that are recorded, and not guessed, come with step 2.

### When could the database be the original?

It would be a choice for each project, once all of these are true:

1. Text → database → text gives the same bytes, for all code in this repository.
2. Each commit is also written to Git as text, so that leaving is easy.
3. Merges by definition were replayed on real history, and are wrong less often than Git's.
4. The syntax has been stable for some months.

## Agents

**There is evidence that agents work better on definitions than on lines,** and it is modest. [CodeStruct](https://aclanthology.org/2026.acl-long.607.pdf) (ACL 2026) gave agents two tools, one to read a definition and one to edit it. On SWE-bench Verified:

| Model | Solved | Cost |
|---|---|---|
| GPT-5 | 66.0% → 67.2% | −19.5% |
| GPT-5-mini | 60.4% → 62.0% | −32.6% |
| Qwen3-Coder | 61.2% → 66.2% | −12.1% |
| GPT-5-nano | 19.6% → 40.4% | **+40.8%** |

Those tools work on ordinary Python files. That is one more reason to start with an index.

### One language, and rights in the types

[Autolith](https://autolith.org/) is an agent inside a running Common Lisp, where a tool call and an expression are the same thing. **Milo can do that with rights that the compiler checks.** Looking and changing are two effects ([`std/code.milo`](./std/code.milo)):

```milo
ReadsCode :: {
    find: String -> Option Definition
    users: String -> List Definition
    try_edits: List Edit -> Report                   // on a copy, so it changes nothing
}

ChangesCode :: {
    keep: (Report, String) -> Result () KeepError    // the text says why
}

ask: .{C: ReadsCode} -> Pure (.{C: ReadsCode} -> () -> 'T) -> 'T
```

An agent sends a small program instead of ten calls:

```milo
who_notices := ask (\() => affected "shop.price")      // ["shop.total", "shop.receipt"]

@expect_error = $unresolvedImplicit
sneaky := ask (\() => keep (try_edits [Rename "shop.price" "shop.cents"]) "tidy up")
```

The second doesn't compile, because a question isn't given `ChangesCode`. It can't open a file or use the network either. This needs `Pure`, which isn't built yet. A program that never ends still needs a time limit.

### The tools

Three, over MCP, so that any agent can use them:

| Tool | What | Needs permission? |
|---|---|---|
| `ask` | Runs a question, and gives back a short value | No |
| `try` | Makes a change on a copy. Reports errors, failed tests, and **what else means something different now**. | No |
| `keep` | Saves a change that was tried, with the reason | Yes |

- **An edit names a definition,** not lines or a piece of text to find. The code that it sends is still ordinary Milo, which models write best.
- **`keep` fails with `ChangedMeanwhile`** if somebody else changed what it was tried on. [Stores](../persistence/README.md#stores) use the same rule.
- **A copy for each agent costs nothing:** it is another list of names. They share all results, so ten agents don't check one library ten times.

### What to take from Autolith

| Idea | In Milo |
|---|---|
| A change is installed, checked, and then kept or thrown away | `try` and `keep` |
| Notes cite facts, and are flagged when a fact changes | A note or a review is about a `full` hash. When the definition changes, it is marked as old. After a rebase that changes nothing, a review still counts. |
| What follows from facts is computed when asked, and says why | `why "shop.receipt"` lists the path from what was edited |
| Large inputs are an object to search, not text in the prompt | The index is that object |
| Its running image is its own state | **Not this one.** Code should be the same for everybody who has the same version. |

It has no published benchmarks yet, as its author [says](https://news.ycombinator.com/item?id=49376197). So these are good ideas, not proven ones.

## Models

### The superoptimizer

- **One key for its cache of proofs:** the `full` hash, plus the target, plus the version of the language's meaning.
- **Real programs, once each,** with the values that tests ran them with.
- **History gives pairs:** a definition before and after a change that kept its tests passing. Many aren't equal, so each still needs its proof. How many are left is unknown, and cheap to find out.

It works on the same trees either way, so it needs the index and not the database as the original.

### A model that reads the whole history

**The index makes the input small.** Most of a program stays the same in each commit, so a history is a few new definitions at a time. [`bench/history.py`](./bench/history.py) counted it:

| | Milo | ripgrep | rust-analyzer |
|---|---|---|---|
| Commits that change code | 69 | 1,157 | 11,174 |
| Definitions in all versions of the program | 184,042 | 2,992,349 | 311,448,011 |
| **Definitions ever, each once** | **6,583** | **12,602** | **224,901** |
| Changed by a commit (median) | 39 | 2 | 8 |

It cuts files with simple rules on lines, so the numbers are rough. The point holds: a model could encode each version once, and read the whole history of rust-analyzer as 225 thousand vectors in place of 311 million.

**What it could learn,** in the manner of a JEPA that is given an action:

| | |
|---|---|
| State | The vectors of all definitions, and who uses whom |
| Action | A change: some definitions before and after, and the reason |
| Predicts | The vectors of the next state |

**What would it be good for?** Pointing, more than writing: what else has to change, which tests to run first, what is likely to be reverted. An agent would ask it through `ReadsCode`, and get a list of names.

**I'm not sure that it works:**

- **I found no JEPA on code history.** [LLM-JEPA](https://arxiv.org/abs/2509.14252) pairs text with code, and Meta's [CWM](https://www.alphaxiv.org/abs/2510.02387) predicts program states, but as a language model with 32 billion parameters. So this is open research.
- **Simple methods are strong.** For "what changes together", a [random forest](https://arxiv.org/html/2411.19099v1) reaches an NDCG@5 of 0.88. A model has to beat that, and beat counting.
- **There is far too little Milo to learn from.** It has to start with other languages, whose history is already in Git.
- **So it doesn't need Milo's database,** and it can start before it. The same tables can be filled from Rust or Python.

**The smallest useful test:** take 50 Rust projects and hide the newest tenth of each history. Given one changed definition, name the others in the same commit. Compare counting, a random forest, and the model. If it doesn't win there, stop.

### What I wouldn't expect

**Leaving out formatting saves little.** Only 3 to 5% of the changed files had nothing but new comments or formatting. What pays is storing each version once.

## What changes in `docs/` if accepted

| Where | Change |
|---|---|
| `docs/05`, Phase 2 §7 | The query engine behind `std.milo` keeps its results in an index of definitions, with the four hashes. Diffs, merges, and cached tests are built on it. |
| `docs/05`, Exploratory | "Code as a database": the store as the original, with the four conditions above. |

Nothing in the language changes.

**Order:** after M5, because `full` needs the chosen implicits and cached tests need the fake root.

1. The hashes, and `milo diff`, which shows changes by definition and what else means something different.
2. Cached types and tests.
3. `ask`, `try` and `keep`.
4. A merge driver for Git, tested on real history first.

## Files

| File | What |
|---|---|
| [`bench/history.py`](./bench/history.py) | Counts definitions in the history of a Git repository |
| [`examples/merge/`](./examples/merge) | Three versions of a file that Git merges into something wrong |
| [`std/code.milo`](./std/code.milo) | `ReadsCode`, `ChangesCode`, and `ask`. Runs today. |
| [`examples/agent.milo`](./examples/agent.milo) | Questions on a small codebase, and one that isn't allowed |

## Open questions

1. **Index first, or the database as the original from the start?** I'd say index first.
2. **Where does step 2 live?** Reasons and renames have to travel with the code. Git notes are easy to lose, and a file in the repository gets conflicts. I lean to a file with one line for each change, which merges by keeping both sides.
3. **Can the reason for a change be public?** A prompt can hold private things. I'd save only what `keep` was given.
4. **Should a merge stop when a meaning changed, or only warn?** I'd stop, and let a person or an agent accept each one.
