# Saved data

**Status:** proposed (2026-12-25), nothing approved. The library part runs on today's compiler: `milo test examples/notes.milo` (11 checks) and `examples/surprises.milo` (3 checks). `deriving Storable` doesn't exist, so the examples write its instances by hand. The syntax is that of `docs/`.

## Summary

> "Designing a programming language without data persistence means 'I only care about toy computations for people whose data doesn't matter.'"

Data outlives the program that made it, and today Milo's types stop when the program does. This proposal carries them over to saved data:

- **`deriving Storable`** gives a type a saved form. Only plain data has one.
- **Loading checks everything,** and says where it went wrong. An abstract type is built by its own function, so a file can't make an invalid value.
- **Old versions are ordinary types,** and an upgrade is an ordinary function between them.
- **A store is an effect.** A change is a function from the old value to the new one, saved whole or not at all.
- **A database is a library.** Saving the running program is out.

The language itself gets one new thing: `Storable` in the list of signatures that can be derived.

## A program

```milo
Note :: { title: String; tags: List String } deriving Storable

notes: History (List Note) = first_version ()

add_note title := change "notes" notes [] (\list => [{ title := title; tags := [] }, ..list])
```

`add_note` has the type `.{S: Stores} -> String -> Result (List Note) (StoreError | LoadError)`. So the type shows that it touches storage, and a test gives it a store of its own.

## The saved form

```milo
Storable T :: Pure {
    save: T -> Data
    load: Data -> Result T LoadError
}

Data ::= Whole Int | Real Float | Text String | Label String
    | Items (List Data) | Fields (List (String * Data)) | Case String (List Data)
```

| Value | Saved as |
|---|---|
| `Int`, `Float`, `String` | Itself |
| An atom | Its spelling |
| A list or a tuple | Its items |
| A module | Its fields, by name. An optional field that isn't there is left out. |
| A constructor | Its name and its arguments |
| A union | Whichever case it is. The cases must be told apart by their saved form, or it is `$cannotDerive`. |

- **There are no type names in it.** Renaming a type changes nothing. Renaming a field or a constructor is a new version.
- **This also settles sealed types.** They get a new identity on each evaluation, but identity isn't saved: the data becomes the type of whoever loads it.
- **A field that the type doesn't know is an error.** Skipping it looks friendly, but the next save would delete it.
- **`load` returns a `Result`, not a `Fallible`,** because the value may itself be an `Err`.
- **Errors have a path:** `0.author.Some: an address can't be empty`.
- **`load (save x)` is `Ok x`** is the law for instances written by hand.

### What it looks like in a file

I'd use **Milo's own literals**, read as data and never run:

```milo
{ version = 3; data = [{ title = "milk"; tags = ["shop"]; author = Some "ana@example.com" }] }
```

People can read it, edit it, and compare it in Git. It needs no new syntax, and keeps apart what JSON mixes up (`1` and `1.0`, an atom and a string). A binary form can come later, from the same `Data`.

**JSON is another feature.** `Storable` is for data that Milo reads back, so we choose the form. With JSON, the other side chooses it, and it needs options for names, dates, and constructors.

### What can't be saved

| | Why | Instead |
|---|---|---|
| A function | It is code, with whatever it captured | A constructor that says which one: `Every 5`, not `\now => now + 5` |
| `Cell` | It is a place, not a value | Its content |
| `File`, `Box`, a heap | Linear: a copy on disk would be a second owner | What you need to open it again, such as the path |
| `Any`, a hidden `State: Type` | Nothing says how to load it | A union of the types that it can be |

Each is an error at the `deriving`.

**A module with evidence inside holds functions too.** `SortedSet` from [`docs/03`](../../docs/03-implicits.md#coherence-store-the-evidence) keeps its `Ord`. It saves its items only, and whoever loads it provides the ordering. So it has to sort them again: if the two orderings differ, trusting the file would break the set ([`surprises.milo`](./examples/surprises.milo)).

## Types with a rule

```milo
EmailSig :: {
    Email: Type
    parse: String -> Result Email String
    text: Email -> String
    @implicit
    storable: Storable Email
}

email :> EmailSig = {
    Email :: String
    parse s = if s == "" then Err "an address can't be empty" else Ok s
    text e = e
    storable = through text parse
}
```

`through` saves an `Email` as text, and loads it with `parse`. Without `storable` in the signature, an `Email` can't be saved, like any other instance of an abstract type.

**The danger is `storable = derive` in there.** It would load any `String`, and skip the rule. That is right for a type without rules, so it can't be an error.

## Versions

```milo
NoteV1 :: { title: String } deriving Storable
Note   :: { title: String; tags: List String } deriving Storable

notes_1: History (List NoteV1) = first_version ()
notes: History (List Note) = notes_1 |> then_version (\old => map old add_tags)

add_tags (old: NoteV1) -> Note = { =old.title; tags = [] }
```

- **A file has the number of its version,** which is its place in the history. Loading runs the upgrades that are missing. Saving always writes the newest form.
- **An upgrade is a pure function,** so `@expect` tests it.
- **The number is written, not guessed.** Two versions can look the same and mean something else, such as a price that goes from euros to cents.
- **Each version has to say its type.** A `Note` is also a `NoteV1`, with one more field, so without the type the compiler can't tell which was saved (`$ambiguousImplicit`).
- **An older program can't read a newer file.** It says so: `version 4 isn't known here`.

**The mistake to fear is changing `Note` and forgetting the version.** The types can't see it, because they don't know which files exist. The guard is a test: keep one saved file per version, and check that it still loads. If `Note` gets a field, `there_and_back` in [`notes.milo`](./examples/notes.milo) fails. It doesn't catch a change of meaning, and nothing can.

**Live reload has the same problem.** When the type behind a `Cell` changes, the old state needs an upgrade. It should use the same functions, which also answers a drawback listed in [milOS](../milo-os/README.md).

## Stores

```milo
Stores :: {
    find: String -> Result (Option Document) StoreError
    replace: (String, Option Document, Document) -> Result () StoreError
}

change: .{S: Stores} -> (String, History 'T, 'T, Pure ('T -> 'T)) -> Result 'T (StoreError | LoadError)
```

- **`replace` is all or nothing.** On files: write a new one, flush it, and rename it over the old one.
- **Nobody's change is lost.** `replace` gets the document that you started from, and fails with `ChangedMeanwhile` if it isn't there any more. `change` then starts again.
- **That is why the function must be `Pure`:** it can run twice. A payment inside would be made twice.
- **The limit:** every change writes the whole document. That suits settings, saved games, notes, and sessions. It doesn't suit a million rows.

### Growing out of it

1. **A journal,** when documents get big. Save the changes instead of the value: `Change ::= Added Note | Removed Int`, with `apply: (List Note, Change) -> List Note`. It is the `update: (State, Event) -> State` of [`Component`](../../docs/02-types-and-modules.md#existential-packaging-via--no-exists-keyword). Changing `apply` changes what an old journal means, so an upgrade has to start from a saved value.
2. **A database,** with rows that are `Storable`, and [linear transactions](../affine/examples/transfer.milo).

**Queries are the part that I leave open.** The other half of the quote is about databases without a good language, and typed queries would be our answer to it. That needs a way to look inside a function, which [`experiments/comptime`](../comptime/README.md) explores.

## Why not save the whole program?

Smalltalk and some Lisps save an image: all values, code included. It is the least work for the programmer, and I'd still leave it out:

- **It saves the bugs,** and a broken state comes back on every start.
- **Old code stays alive** inside saved functions, so an upgrade never ends.
- **Nobody else can read it,** nor can Git compare it.

milOS may still take checkpoints of running programs. That is for going on after a restart, not for keeping data.

**Live sessions** are saved as source text and the contents of cells whose type is `Storable`.

## Arenas on disk

If [`experiments/memory`](../memory/README.md) goes for plain data and offsets, the bytes of an arena mean the same at any address. So they could be written and read back without rebuilding the pointers.

- **It is a cache, not a format.** Another build may lay out the type differently, so the file needs a mark for the layout, and a way to be made again from the real data.
- **Loading has to check every pointer.** An arena is safe because only `alloc` makes a `Ptr`. A damaged file breaks that, and an offset out of bounds would read other memory. So loading is one pass over the data, not free.

## What changes in `docs/` if accepted

| Where | Change |
|---|---|
| `docs/05`, Exploratory | Remove "Serializable values" |
| `docs/05`, Phase 2 | New section "9. Saved Data": `Storable`, versions, `std.store`. After effects, before the live environment's sessions. |
| `docs/03`, Derivation | Once built: a row for `Storable` in the table, and what can't be saved |

**In the compiler:** a fifth signature for `derive`. It is the first that *builds* values, which [descriptions of types](../derivation/README.md#later-deriving-any-signature) can't do. So it has to be built in until typed macros exist. Everything else is library code. `Pure` on `change`, and files behind `Stores`, wait for the rest of M5.

## Files

| File | What |
|---|---|
| [`std/storable.milo`](./std/storable.milo) | `Data`, `Storable`, instances, `through`, `History`. Runs today. |
| [`std/store.milo`](./std/store.milo) | `Stores` and `change`. Runs today, without real files. |
| [`examples/notes.milo`](./examples/notes.milo) | Three versions of a program's notes, an `Email` with a rule, and every kind of error |
| [`examples/surprises.milo`](./examples/surprises.milo) | A set that keeps its ordering, and a constructor in place of a function |

## Open questions

1. **Milo's literals as the file format?** I'd say yes.
2. **Unknown fields are errors?** I'd say yes. The cost is that adding a field always needs a version, unless it is optional.
3. **Should `change` allow its function to fail?** "Take 10 from this account" can say no. I think it needs a second function, `try_change`.
4. **Values that share parts get copied.** In `(big, big)`, `big` is saved twice, and values that share a lot can grow very large. Is a limit on the size enough, or does the form need names for shared parts?
5. **A mark for the shape of a type in each file?** It would find a forgotten version when loading, and not only in a test. It also makes every file longer, and needs an exact definition of shape. I'd wait.
