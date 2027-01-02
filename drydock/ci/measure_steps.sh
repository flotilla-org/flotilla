#!/usr/bin/env bash
# TEMPORARY (#6186): each step's sizes and figures on this runner. Removed before review.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
head=$(git rev-parse HEAD) base=$(git merge-base origin/main HEAD) out=$RUNNER_TEMP/steps
mkdir -p "$out"; buck2/fetch-tools.sh
build() { .tools/bin/buck2 build --materializations all -c flotilla.release=true -c flotilla.incremental=false "${@:3}" "$1" --out "$2" 2>&1 | tail -40 | cut -c1-400; }
measure() { strip -o "$out/$1.s" "$out/$1"; "$out/pack" "$out/unpacker" "$out/$1.s" "$out/$1.packed"; echo "SIZE $1 disk $(stat -c %s "$out/$1.s") sent $(stat -c %s "$out/$1.packed")"; }
build //rigging:rigging-unpacker "$out/unpacker"; build //rigging:rigging-packed-bin-rigging-pack "$out/pack"
cpu=$(uname -m); [ "$cpu" = aarch64 ] && cpu=arm64
build //drydock:drydock-agent-example-program_speed "$out/speed" --target-platforms "toolchains//musl:$cpu"
build //drydock:drydock-agent-static-linked "$out/final"; measure final
sed -i 's/ + release_lto()//' drydock/BUCK; sed -i '/"-Ccodegen-units=1",/d' toolchains/BUCK
build //drydock:drydock-agent-static-linked "$out/regex"; measure regex
git checkout -q -- . ; git checkout -q "$base"
build //drydock:drydock-agent-static "$out/base"; echo "SIZE base disk $(stat -c %s "$out/base")"; measure base
sed -i 's/RELEASE_MUSL_RUSTC_FLAGS = .*/RELEASE_MUSL_RUSTC_FLAGS = ["-Cstrip=debuginfo", "-Clink-arg=-Wl,-z,pack-relative-relocs"] if RELEASE_RUSTC_FLAGS else []/' toolchains/BUCK
build //drydock:drydock-agent-static "$out/relr"; measure relr
sed -i 's/^    rustc_flags = select({$/    rustc_flags = RELEASE_RUSTC_FLAGS + select({/; s/^    }) + RELEASE_RUSTC_FLAGS,$/    }),/; s/\] + RELEASE_MUSL_RUSTC_FLAGS$/] + RELEASE_RUSTC_FLAGS + RELEASE_MUSL_RUSTC_FLAGS/; s/\["-Cstrip=debuginfo", /["-Cstrip=debuginfo", "-Copt-level=s", /' toolchains/BUCK
build //drydock:drydock-agent-static "$out/small"; measure small
git checkout -q -- . ; git checkout -q "$head"
for _ in 1 2 3; do "$out/speed" 48 "$out/base" "$out/relr.s" "$out/small.s" "$out/final.s"; done
for name in base final.s final.packed; do for _ in 1 2 3 4 5; do cp "$out/$name" "$out/run"; sync; s=$(date +%s%N); "$out/run" --x 2>/dev/null || true; echo "FIRST $name $(( ($(date +%s%N) - s) / 1000 )) us"; rm "$out/run"; done; done
