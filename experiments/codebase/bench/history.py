#!/usr/bin/env python3
"""How much of a project's history is new, counted in definitions.

Usage: history.py <git repository> [extension ...]     (default: rs milo)

It walks the first-parent history and cuts each file into definitions with a few rules on
lines. That is rough: it isn't a parser, and it doesn't resolve names. It answers three questions:

1. If every version of every definition is stored once, how much is there to store or to encode,
   compared with every version of the whole program?
2. How many definitions does a commit change?
3. How many changed files have only new comments or formatting?
"""
import hashlib, re, statistics, subprocess, sys

START = {
    "rs": re.compile(r"\s{0,4}(pub(\([^)]*\))?\s+)?((const|unsafe|async|extern)\s+)*(fn|struct|enum|trait|impl|mod|type|static|const|macro_rules!|use)\b"),
    "milo": re.compile(r"[A-Za-z_({\[]"),
}

def definitions(text, extension):
    """The hash and size of each definition, without comments and formatting."""
    found, current = {}, []
    def close():
        body = "".join(current)
        if body:
            found[hashlib.sha256(body.encode()).digest()[:12]] = len(body)
    for line in text.splitlines():
        code = line.strip()
        if not code or code.startswith("//"):
            continue
        if START[extension].match(line):
            close()
            current = []
        current.append(re.sub(r"\s+", "", code))
    close()
    return found

def main():
    repo, extensions = sys.argv[1], sys.argv[2:] or ["rs", "milo"]
    def git(*args):
        return subprocess.run(["git", "-C", repo, *args], capture_output=True, check=True).stdout
    log = git("log", "--first-parent", "-m", "--reverse", "--raw", "--no-renames", "--no-abbrev",
              "--format=commit %H", "--", *[f"*.{e}" for e in extensions]).decode(errors="replace")
    blobs = subprocess.Popen(["git", "-C", repo, "cat-file", "--batch"],
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    def read(blob):
        blobs.stdin.write(blob.encode() + b"\n"); blobs.stdin.flush()
        size = int(blobs.stdout.readline().split()[2])
        return blobs.stdout.read(size + 1)[:-1].decode(errors="replace")

    files, seen, per_commit, all_versions, all_bytes = {}, {}, [], 0, 0
    changed_files = only_looks = 0
    for commit in log.split("commit ")[1:]:
        new = 0
        for line in commit.splitlines()[1:]:
            if not line.startswith(":"):
                continue
            meta, path = line.split("\t", 1)
            _, _, _, blob, status = meta.split()
            if status == "D":
                files.pop(path, None)
                continue
            after = definitions(read(blob), path.rsplit(".", 1)[1])
            before = files.get(path)
            if before is not None:
                changed_files += 1
                only_looks += before.keys() == after.keys()
            new += len([h for h in after if h not in (before or {})])
            files[path] = after
            seen.update(after)
        per_commit.append(new)
        all_versions += sum(len(d) for d in files.values())
        all_bytes += sum(sum(d.values()) for d in files.values())

    now = sum(len(d) for d in files.values())
    now_bytes = sum(sum(d.values()) for d in files.values())
    print(f"commits that change code        {len(per_commit):>12,}")
    print(f"definitions now                 {now:>12,}   {now_bytes / 1e6:8.1f} MB")
    print(f"definitions ever, each once     {len(seen):>12,}   {sum(seen.values()) / 1e6:8.1f} MB")
    print(f"in every version of the program {all_versions:>12,}   {all_bytes / 1e6:8.1f} MB")
    print(f"definitions per commit, median  {statistics.median(per_commit):>12,.0f}")
    print(f"changed files with only new comments or formatting: {only_looks} of {changed_files}")

main()
