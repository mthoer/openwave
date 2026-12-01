#!/usr/bin/env bash
# Build OpenWave in a container, install and run it on a Fedora Atomic host.
# Machine-specific values come from .env.local (see .env.example).
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
if [[ -f .env.local ]]; then
    set -a
    # shellcheck source=/dev/null
    . ./.env.local
    set +a
fi
box=${OPENWAVE_DISTROBOX:-}
prefix=${OPENWAVE_PREFIX:-$HOME/.local}

# Run a command in the build container, or on the host when none is set.
in_build_env() {
    local command
    printf -v command '%q ' "$@"
    command="export PATH=\"\$HOME/.cargo/bin:\$PATH\"; cd $(printf %q "$root") && $command"
    if [[ -n $box ]]; then
        distrobox enter "$box" -- bash -lc "$command"
    else
        bash -lc "$command"
    fi
}

usage() {
    cat <<EOF
Usage: scripts/atomic-dev.sh <command>

  build            cargo build --release in \${OPENWAVE_DISTROBOX:-the host}
  test [args]      cargo test in the same environment
  install          build, then make install PREFIX=$prefix on the host
  run [args]       run the freshly built GUI on the host
  snapshot <png>   render the GUI window to a PNG and quit
EOF
}

case ${1:-} in
build)
    in_build_env cargo build --release --locked --workspace --bins
    ;;
test)
    shift
    in_build_env cargo test --locked --workspace "$@"
    ;;
install)
    in_build_env cargo build --release --locked --workspace --bins
    make install PREFIX="$prefix"
    ;;
run)
    shift
    exec "$root/target/release/openwave" "$@"
    ;;
snapshot)
    [[ -n ${2:-} ]] || { usage >&2; exit 2; }
    OPENWAVE_SNAPSHOT=$(realpath -m -- "$2") exec "$root/target/release/openwave"
    ;;
*)
    usage >&2
    exit 2
    ;;
esac
