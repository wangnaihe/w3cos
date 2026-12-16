#!/usr/bin/env bash
# Use distinct processes because the engine mode is latched at first use.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
out=${1:?pass a new output directory}
mkdir -- "$out"
unset W3COS_LAYOUT_NG W3COS_LAYOUT_NG_VERIFY W3COS_LAYOUT_NG_TRACE
export PYTHONDONTWRITEBYTECODE=1
python3 -m unittest discover -s tests/scripts -p test_layout_selected_gate.py -v

run_case() {
    local lane=$1 features=$2
    shift 2
    if ! env "$@" cargo test -p w3cos-runtime --no-default-features --features "$features" \
        --test layout_selected_route -- --nocapture --test-threads=1 \
        >"$out/$lane.out" 2>"$out/$lane.log"; then
        cat "$out/$lane.out"
        tail -80 "$out/$lane.log" >&2
        return 1
    fi
    cat "$out/$lane.out"
}

check_route() {
    python3 scripts/check-layout-selected.py --phase geometry --phase paint \
        --engine "$2" --reason "$3" "$out/$1.log"
}

run_case ordinary cpu-render,image-png
# The ordinary build's passing geometry/pixel test must not silently qualify
# as trace evidence. Its markers must exist, with no selected event.
for phase in geometry paint; do
    grep -Fxq "[layout-gate] end $phase" "$out/ordinary.log"
done
if grep -Fq '[layout-selected]' "$out/ordinary.log"; then
    echo "ordinary build emitted route diagnostics" >&2
    exit 1
fi
if check_route ordinary ng default >"$out/ordinary-as-diagnostic.log" 2>&1; then
    echo "ordinary build incorrectly passed the route gate" >&2
    exit 1
fi

trace_features=cpu-render,image-png,layout-ng-trace
run_case default "$trace_features" W3COS_LAYOUT_NG_TRACE=1
check_route default ng default
run_case forced-legacy "$trace_features" W3COS_LAYOUT_NG_TRACE=1 W3COS_LAYOUT_NG=0
check_route forced-legacy legacy forced
run_case verify "$trace_features" W3COS_LAYOUT_NG_TRACE=1 W3COS_LAYOUT_NG_VERIFY=1
check_route verify legacy verify
