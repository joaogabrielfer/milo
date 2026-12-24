#!/bin/sh
# Runs the model, then checks that every bad program is rejected for the right reason.
# Needs GHC 9.4 or later. Usage: ./check.sh
cd "$(dirname "$0")" || exit 1
out=$(mktemp -d) || exit 1
trap 'rm -rf "$out"' EXIT

runghc --ghc-arg=-package --ghc-arg=containers Memory.hs || exit 1

failed=0
rejects() { # number, what, a part of the expected error
    if ghc -v0 -package containers -DBAD="$1" -fno-code -outputdir "$out" Memory.hs 2>"$out/log"; then
        echo "FAIL  accepted: $2"; failed=1
    elif grep -q "$3" "$out/log"; then
        echo "ok    rejected: $2"
    else
        echo "FAIL  rejected for another reason: $2"; cat "$out/log"; failed=1
    fi
}
rejects 1 "use after free" "arising from multiplicity of .h"
rejects 2 "double free" "arising from multiplicity of .h"
rejects 3 "leak" "arising from a non-linear pattern"
rejects 4 "pointer into another arena" "Couldn't match type"
rejects 5 "pointer that leaves its arena" "would escape its scope\|Couldn't match"
rejects 6 "write after freeze" "arising from multiplicity of .h"
rejects 7 "cell that changes type" "Couldn't match type"
rejects 8 "pointer into an empty heap" "Couldn't match type"
exit $failed
