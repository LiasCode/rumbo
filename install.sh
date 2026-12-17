#!/bin/sh
# Keep the entire installation in one subshell, including when piped to sh.
(
    set -eu

    fail() {
        echo "rumbo: $*" >&2
        exit 1
    }

    download() {
        curl -qfsSL --proto '=https' --retry 2 -o "$2" "$1" ||
            fail "cannot download $1; check that the release is published"
    }

    bin=${HOME:?}/.local/bin
    target=$bin/rumbo
    if [ "${RUMBO_UPDATE_FROM:-$target}" != "$target" ]; then
        fail "update only manages $target; use the original installation method (such as cargo install)"
    fi
    if [ -L "$target" ] || [ -d "$target" ]; then
        fail "refusing to replace a symlink or directory at $target"
    fi

    case $(uname -s) in
        Linux) system=linux ;;
        Darwin) system=darwin ;;
        *) fail 'expected Linux or macOS; on Windows use install.ps1' ;;
    esac
    case $(uname -m) in
        x86_64|amd64) arch=amd64 ;;
        arm64|aarch64) arch=arm64 ;;
        *) fail 'expected AMD64 or ARM64' ;;
    esac

    releases=https://github.com/LiasCode/rumbo/releases
    version=${RUMBO_VERSION:-}
    if [ -n "$version" ]; then
        version=${version#v}
        case $version in
            *[!0-9a-z.-]*) fail 'invalid release version' ;;
        esac
        echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$' || fail 'invalid release version'
        manifest=$releases/download/v$version/SHA256SUMS
    else
        manifest=$releases/latest/download/SHA256SUMS
    fi

    mkdir -p "$bin"
    tmp=$(mktemp -d "$bin/.rumbo.XXXXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    download "$manifest" "$tmp/SHA256SUMS"
    if [ -z "$version" ]; then
        version=$(awk -F- '/ rumbo-[0-9]+\.[0-9]+\.[0-9]+-(linux|darwin)-/ { print $2; exit }' "$tmp/SHA256SUMS")
        [ -n "$version" ] || fail 'no stable binary release found; set RUMBO_VERSION to a published candidate'
    fi

    name=rumbo-$version-$system-$arch
    archive=$name.tar.gz
    expected=$(awk -v file="$archive" '$2 == file { print $1 }' "$tmp/SHA256SUMS")
    [ ${#expected} -eq 64 ] || fail "missing or ambiguous checksum for $archive"
    download "$releases/download/v$version/$archive" "$tmp/$archive"
    if command -v sha256sum >/dev/null; then
        actual=$(sha256sum < "$tmp/$archive")
    else
        actual=$(shasum -a 256 < "$tmp/$archive")
    fi
    [ "${actual%% *}" = "$expected" ] || fail "checksum mismatch for $archive"

    tar -xOzf "$tmp/$archive" "$name/rumbo" > "$tmp/rumbo"
    chmod 755 "$tmp/rumbo"
    reported=$("$tmp/rumbo" version) || fail 'cannot run the downloaded binary'
    [ "$reported" = "rumbo $version" ] || fail 'unexpected binary version'
    mv -f "$tmp/rumbo" "$target"
    echo "Installed rumbo $version at $target"

    active=$(command -v rumbo || true)
    if [ "$active" != "$target" ]; then
        if [ -n "$active" ]; then
            echo "Warning: $active takes precedence (possibly an older Go installation)." >&2
        fi
        echo 'Add this to your shell profile and restart your shell: export PATH="$HOME/.local/bin:$PATH"' >&2
    fi
)
