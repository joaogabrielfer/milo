#!/bin/sh
# LLVM IR of C files, in one module: `c2ll.sh clear|fast <out.ll> <exported,names> <flags and files…>`.
# `clear` stays close to the C code; `fast` is what `-O2` makes of it.
mode=$1 out=$2 names=$3
shift 3
tmp=$(mktemp -d)
flags= files=
for a; do case $a in *.c) files="$files $a" ;; *) flags="$flags $a" ;; esac; done
if [ "$mode" = clear ]; then how="-O1 -Xclang -disable-llvm-passes" passes="internalize,globaldce,function(sroa,early-cse<memssa>,simplifycfg,adce),globaldce"
else how="-O2 -Xclang -disable-llvm-passes" passes="internalize,default<O2>"; fi
n=0
for f in $files; do
    n=$((n + 1))
    clang -target wasm32-unknown-unknown -ffreestanding -w -mcpu=mvp -fno-discard-value-names -emit-llvm -c $how $flags -o "$tmp/$n.bc" "$f" || exit 1
done
llvm-link -o "$tmp/all.bc" "$tmp"/*.bc &&
    opt -S -vectorize-loops=false -vectorize-slp=false -unroll-threshold=0 -internalize-public-api-list="$names" -passes="$passes" -o "$out" "$tmp/all.bc" &&
    opt -S -passes='function(lower-switch,fix-irreducible,adce)' -o "$out.reducible" "$out"
code=$?
# Without what only LLVM reads.
for f in "$out" "$out.reducible"; do
    sed -i '/^attributes /d; /^!/d; /^; /d; /^source_filename/d; /^$/d' "$f"
done
rm -r "$tmp"
exit $code
