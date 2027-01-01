#!/usr/bin/env bash
# Install only the components used by this isolated check job.
set -euo pipefail

channel=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
[[ $channel =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Expected a pinned Rust release" >&2; exit 1; }
job=$1
case "$job" in
    static) set -- --component clippy,rustfmt ;;
    integration|policy) set -- ;;
    *) echo "Unknown CI Rust job" >&2; exit 1 ;;
esac

# Fetch the pinned official bootstrap directly, not a mutable installer script.
arch=$(uname -m)
case "$arch" in
    x86_64) digest=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;;
    aarch64) digest=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;;
    *) echo "Unsupported Linux architecture: $arch" >&2; exit 1 ;;
esac
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
installer="$tmp/rustup-init"
curl --proto '=https' --tlsv1.2 -fsS --retry 3 --connect-timeout 10 --max-time 90 \
    "https://static.rust-lang.org/rustup/archive/1.29.3/$arch-unknown-linux-gnu/rustup-init" -o "$installer"
printf '%s  %s\n' "$digest" "$installer" | sha256sum -c || {
    echo "Invalid rustup-init checksum" >&2
    exit 1
}
chmod 700 "$installer"
"$installer" -y --no-modify-path --default-toolchain "$channel" --profile minimal "$@"
echo "$HOME/.cargo/bin" >> "$GITHUB_PATH"
# Don't let the directory override pull clippy and rustfmt into the other jobs.
echo "RUSTUP_TOOLCHAIN=$channel" >> "$GITHUB_ENV"

if [[ $job == integration ]]; then
    # Use the pinned toolchain's GNU driver shim, including on hosts where
    # rustc doesn't default to LLD. Don't size each linker for the whole host.
    libdir=$(RUSTUP_TOOLCHAIN="$channel" "$HOME/.cargo/bin/rustc" --print target-libdir)
    driver="$libdir/../bin/gcc-ld"
    test -x "$driver/ld.lld"
    echo "RUSTFLAGS=$RUSTFLAGS -C link-arg=-B$driver -C link-arg=-fuse-ld=lld -C link-arg=-Wl,--threads=$CARGO_BUILD_JOBS" >> "$GITHUB_ENV"
fi
