#!/usr/bin/env bash
# Single source of truth for pre-merge checks: used locally, by the /check skill and by CI.
# In CI (CI=true) formatting is verified; locally it is applied.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ ! -f Cargo.toml ]]; then
    echo "check: no Cargo workspace yet, nothing to check"
    exit 0
fi

stage=${CHECK_STAGE:-all}
case "$stage" in
    all|lint|test) ;;
    *) echo "check: unknown CHECK_STAGE '$stage' (expected all, lint or test)" >&2; exit 1 ;;
esac

# The always-loaded files pay on every model step (AGENTS.md, "Цена контекста"): the caps are
# checked where agent-kit's ctx-cost is installed, skipped elsewhere (CI has no ctx-cost).
if [[ $stage == all || $stage == lint ]] && command -v ctx-cost >/dev/null; then
    ctx-cost --cap 2000 AGENTS.md HANDOFF.md
fi

# Windows CI proves cross-platform determinism only: fmt and clippy are OS-independent, and
# Linux runs them (compiling the workspace twice is most of a run). A local Windows keeps them.
if [[ $stage == all || $stage == lint ]] && [[ ${CI:-} != true || $(uname) == Linux ]]; then
    bash scripts/test-install-starter-library.sh
    bash scripts/test-install-release-files.sh
    cargo fmt --all ${CI:+-- --check}
    cargo clippy --workspace --all-targets -- -D warnings
fi
if [[ $stage == lint ]]; then
    exit 0
fi
cargo test --workspace

# The test profile the tests just built (the kernel at opt-level 2): a release build of its
# own was a third compilation of the workspace, the longest step on Windows CI. Building the
# CLI with that same profile reuses its libraries, and Rust keeps IEEE float semantics at
# every opt level, so the hashes are the release ones.
mcadr_bin=""
if [[ -d apps/mcadr-cli && -d tests/models ]]; then
    cargo build -q --profile test -p mcadr-cli
    mcadr_bin="${CARGO_TARGET_DIR:-target}/debug/mcadr"
    [[ -f $mcadr_bin ]] || mcadr_bin="$mcadr_bin.exe"
fi

# STEP read back by OpenCASCADE (D130): valid solids, the validation properties met. Needs Python
# with OCP (`pip install cadquery-ocp`, or MCADR_OCP_PYTHON naming a Python that has it); CI on
# Linux installs it, elsewhere it is skipped. Files up to 1 MB: OCCT reads a large perforation
# for minutes. It runs in parallel with determinism-check; both only read the built binary.
python=${MCADR_OCP_PYTHON:-${DATUM_OCP_PYTHON:-python3}}
has_ocp=false
if [[ -n $mcadr_bin ]] && "$python" -c "import OCP" 2>/dev/null; then
    has_ocp=true
fi
step_pid=""
step_log=""
step_out=""
cleanup() {
    if [[ -n $step_pid ]]; then
        kill "$step_pid" 2>/dev/null || true
    fi
    [[ -z $step_log ]] || rm -f "$step_log"
    [[ -z $step_out ]] || rm -rf "$step_out"
}
trap cleanup EXIT
if $has_ocp; then
    step_log=$(mktemp)
    step_out=$(mktemp -d)
    (
        for m in tests/models/*.json; do
            # B-splines where STEP has no exact type (D147): OCCT checks them too. A model with
            # levels (D152): each part and variant; its frame, if it holds no body, is not exported.
            levels=$("$python" -c 'import json, sys; print("\n".join(json.load(open(sys.argv[1], encoding="utf-8")).get("levels", {})))' "$m")
            if [[ -z $levels ]]; then
                "$mcadr_bin" build "$m" --out "$step_out/$(basename "$m" .json).step" --approximate >/dev/null
            fi
            while IFS= read -r level; do
                [[ -n $level ]] && "$mcadr_bin" build "$m" --level "$level" --out "$step_out/$(basename "$m" .json) [$level].step" --approximate >/dev/null
            done <<< "$levels"
        done
        find "$step_out" -name '*.step' -size -1024k -print0 | sort -z | xargs -0 "$python" scripts/step_check.py
    ) >"$step_log" 2>&1 &
    step_pid=$!
fi
if [[ -n $mcadr_bin ]]; then
    "$mcadr_bin" determinism-check tests/models
fi
if [[ -n $step_pid ]]; then
    set +e
    wait "$step_pid"
    status=$?
    set -e
    step_pid=""
    cat "$step_log"
    [[ $status -eq 0 ]] || exit "$status"
elif [[ ${CI:-} == true && $(uname) == Linux ]]; then
    echo "check: CI on Linux needs OCP for the STEP read-back" >&2
    exit 1
else
    echo "check: no OCP (pip install cadquery-ocp), STEP read-back skipped"
fi
