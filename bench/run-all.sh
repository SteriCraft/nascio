#!/usr/bin/env bash
# Full benchmark series (reference laptop, Linux): chunk generation, then every viewer path,
# each run REPEATS times, with the GPU clocks, temperature and memory logged once a second.
# Build first: cargo build --release -p nascio-viewer -p nascio-tools
# Usage: bench/run-all.sh [out_dir] [repeats]     (default: out/laptop 2)
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=${1:-out/laptop}
REPEATS=${2:-2}
WORLD=out/world-nascio_dev_2026
VIEWER=target/release/nascio-viewer
CHUNKBENCH=target/release/chunkbench
PAUSE=60 # cooling between two runs, s
# Borderless fullscreen (exactly 1920x1080 on a 1080p screen); WINDOWED=1 for a 1920x1080 window.
FS="--fullscreen"
[ "${WINDOWED:-0}" = 1 ] && FS=""
# Peak memory (the `time` package); skipped when missing.
TIME=""
[ -x /usr/bin/time ] && TIME="/usr/bin/time -v"

mkdir -p "$OUT"
[ -d "$WORLD" ] || { echo "missing $WORLD (generate it first)"; exit 1; }
[ -x "$VIEWER" ] && [ -x "$CHUNKBENCH" ] || { echo "build the release binaries first"; exit 1; }

# Machine description.
{
    uname -a
    lscpu | grep -E 'Model name|^CPU\(s\)|Thread|MHz'
    nvidia-smi --query-gpu=name,driver_version,clocks.max.gr,power.limit --format=csv || true
    powerprofilesctl get 2>/dev/null || true
} > "$OUT/machine.txt" 2>&1

echo "== chunkbench"
"$CHUNKBENCH" "$WORLD" > "$OUT/chunkbench.txt" 2>&1
"$CHUNKBENCH" "$WORLD" --at 58200,38600 --at 58600,39000 --side 6 > "$OUT/chunkbench-forest.txt" 2>&1

# name | path | extra viewer options
RUNS=(
    "default|bench/default.toml|"
    "default-noshadow|bench/default.toml|--no-shadows"
    "d512|bench/default-512.toml|"
    "d512-noshadow|bench/default-512.toml|--no-shadows"
    "aurora|bench/aurora.toml|"
    "night|bench/night.toml|"
    "forest-4|bench/forest.toml|--render-config bench/render-cutout-4.toml"
    "forest-3|bench/forest.toml|--render-config bench/render-cutout-3.toml"
    "forest-off|bench/forest.toml|--render-config bench/render-cutout-off.toml"
)

for rep in $(seq 1 "$REPEATS"); do
    for run in "${RUNS[@]}"; do
        IFS='|' read -r name path extra <<< "$run"
        tag="$name-$rep"
        echo "== $tag"
        nvidia-smi --query-gpu=timestamp,clocks.gr,clocks.mem,temperature.gpu,power.draw,memory.used \
            --format=csv -l 1 > "$OUT/gpu-$tag.csv" 2>/dev/null &
        smi=$!
        # shellcheck disable=SC2086 # $extra holds several options
        $TIME "$VIEWER" "$WORLD" $FS --bench "$path" \
            --bench-out "$OUT/$tag.csv" $extra > "$OUT/$tag.log" 2>&1 || echo "   failed: see $OUT/$tag.log"
        kill "$smi" 2>/dev/null || true
        grep -E 'adapter|resolution|p95|PASS|FAIL' "$OUT/$tag.summary.txt" 2>/dev/null | sed 's/^/   /' || true
        sleep "$PAUSE"
    done
done
echo "done: $OUT"
