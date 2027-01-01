#!/bin/sh
# Install the pinned upstream releases used by the Linux dependency-policy job.
set -eu

arch=$(uname -m)
case "$arch" in
    x86_64)
        # The GNU x86_64 audit release links against a newer glibc than Bookworm.
        audit_libc=musl
        audit_sha=7fb9497f8594b389e5fce5ef9b92db08432996895b2e0c5a0167a69ed445c428
        deny_sha=9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f
        ;;
    aarch64)
        audit_libc=gnu
        audit_sha=c6603814ddaa45e51263dafd31c0ac98808f688d26f7395804f9670b0fd599dd
        deny_sha=995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d
        ;;
    *) echo "Unsupported Linux architecture: $arch" >&2; exit 1 ;;
esac

temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
bin_dir="${CARGO_HOME:-$HOME/.cargo}/bin"
mkdir -p "$bin_dir"

install_release() {
    tool=$1 url=$2 member=$3 digest=$4
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --max-time 90 "$url" -o "$temp/archive"
    printf '%s  %s\n' "$digest" "$temp/archive" | sha256sum --check
    tar -xzf "$temp/archive" -C "$temp" "$member"
    install -m 755 "$temp/$member" "$bin_dir/$tool"
}

audit="cargo-audit-$arch-unknown-linux-$audit_libc-v0.22.2"
deny="cargo-deny-0.20.2-$arch-unknown-linux-musl"
install_release cargo-audit "https://github.com/rustsec/rustsec/releases/download/cargo-audit/v0.22.2/$audit.tgz" "$audit/cargo-audit" "$audit_sha"
install_release cargo-deny "https://github.com/EmbarkStudios/cargo-deny/releases/download/0.20.2/$deny.tar.gz" "$deny/cargo-deny" "$deny_sha"
