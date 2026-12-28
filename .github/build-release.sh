#!/usr/bin/env bash
# Builds the static release binary for a musl target, optimized for the way it
# runs on the fixture programs and on a few larger ones that this script makes.
#
# Usage: .github/build-release.sh TARGET
#
# The binary is target/TARGET/release/stav. The build needs the rustup
# component llvm-tools, or its llvm-profdata in the variable LLVM_PROFDATA.
set -euo pipefail

target=$1
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
work=$root/target/profile
profdata=${LLVM_PROFDATA:-$(find "$(rustc --print sysroot)/lib/rustlib" -name llvm-profdata | head -n 1)}
if [ ! -x "$profdata" ]; then
  echo "llvm-profdata is missing: run \`rustup component add llvm-tools\`" >&2
  exit 1
fi
mkdir -p "$work/programs/parts"
find "$work" -name '*.profraw' -delete

build() {
  RUSTFLAGS="-C relocation-model=static $1" \
    cargo build --release --locked --target "$target" -p stav-cli --target-dir "$2"
}

build "-C profile-generate=$work" "$work/build"
trained=$work/build/$target/release/stav

programs=$work/programs
{
  echo 'struct Job { every: Int where 1..=86400, run: List<Str>, on: Bool = true, note: Option<Str> = none }'
  echo 'struct Root { jobs: Map<Str, Job> = {} block job, limits: Map<Str, Int> = {} }'
  for i in $(seq 800); do
    echo "job \"task$i\" { every = $((i * 7 + 1)), run = [\"run-task\", \"--id=$i\"], on = $([ $((i % 4)) = 0 ] && echo false || echo true) }"
    echo "limits.\"group$((i % 90))\" = $([ $((i % 2)) = 0 ] && echo "default($((i % 90)))" || echo "force($((i % 90 + 1)))")"
  done
} > "$programs/jobs.stav"
{
  echo 'struct Root { names: List<Str>, sizes: Map<Str, Int>, total: Int }'
  echo 'fn label(n: Int, kind: Str) -> Str = if n % 2 == 0 { "#{kind}-#{n}" } else { upper("#{kind}_#{n * 3}") }'
  for i in $(seq 150); do
    echo "fn step$i(x: Int, y: Int) -> Int = if x < y { x * $i + y } else { let rest = x - y in rest + $i }"
  done
  echo 'names = [for n in range(0, 3000) if n % 3 != 0 -> trim(label(n, "disk"))]'
  echo 'sizes = {for n in range(0, 800) -> "size-#{n}" = n * 512}'
  echo "total = $(for i in $(seq 150); do printf 'step%s(%s, 70) + ' "$i" "$i"; done)0"
} > "$programs/functions.stav"
{
  for i in $(seq 60); do
    echo "let base: Int = $i" > "$programs/parts/part$i.stav"
    echo "import \"./parts/part$i.stav\" as part$i"
  done
  echo 'struct Root { sums: List<Int> }'
  echo "sums = [$(for i in $(seq 60); do printf 'part%s.base, ' "$i"; done)]"
} > "$programs/modules.stav"

for program in "$programs"/*.stav; do
  "$trained" eval "$program" > /dev/null
  "$trained" fmt --check "$program" > /dev/null 2>&1 || true
done
find crates/stav/tests/fixtures -name '*.stav' | sort | while read -r fixture; do
  "$trained" eval "$fixture" > /dev/null 2>&1 || true
  "$trained" fmt --check "$fixture" > /dev/null 2>&1 || true
done

"$profdata" merge -o "$work/stav.profdata" "$work"/*.profraw
build "-C profile-use=$work/stav.profdata" "$root/target"
