#!/usr/bin/env bash
set -euo pipefail

# Build (and by default smoke-test) the Tachyon ephemeral runner OCI image.
#
# Usage:
#   ./scripts/build-runner-image.sh [OPTIONS]
#
# Options:
#   --tag <ref>       Image tag (default: tachyon-runner:local)
#   --multi-arch      Build multi-platform OCI Image Index (linux/amd64,linux/arm64)
#   --push            Push image/index to registry (typically paired with --multi-arch)
#   --no-verify       Skip running docker/verify.sh after a local --load build
#   -h, --help        Show this help message

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

TAG="tachyon-runner:local"
MULTI_ARCH=0
PUSH=0
VERIFY=1

usage() {
    sed -n '3,14p' "$0" | sed 's/^# \{0,1\}//'
}

while [[ "$#" -gt 0 ]]; do
    case "$1" in
        --tag)
            TAG="${2:?--tag requires a value}"
            shift 2
            ;;
        --multi-arch)
            MULTI_ARCH=1
            shift
            ;;
        --push)
            PUSH=1
            shift
            ;;
        --no-verify)
            VERIFY=0
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

detect_host_platform() {
    local arch
    arch="$(uname -m)"
    case "${arch}" in
        x86_64|amd64)
            echo "linux/amd64"
            ;;
        arm64|aarch64)
            echo "linux/arm64"
            ;;
        *)
            echo "Unsupported host architecture: ${arch}" >&2
            exit 1
            ;;
    esac
}

BUILD_ARGS=(
    docker buildx build
    --file "${REPO_ROOT}/docker/Dockerfile"
    --tag "${TAG}"
)

if [[ "${MULTI_ARCH}" -eq 1 ]]; then
    BUILD_ARGS+=(--platform "linux/amd64,linux/arm64")
    if [[ "${PUSH}" -eq 1 ]]; then
        BUILD_ARGS+=(--push)
    else
        echo "==> Note: building multi-arch OCI index without --push (image stays in buildx cache; pass --push to publish)"
    fi
else
    HOST_PLATFORM="$(detect_host_platform)"
    BUILD_ARGS+=(--platform "${HOST_PLATFORM}")
    if [[ "${PUSH}" -eq 1 ]]; then
        BUILD_ARGS+=(--push)
    else
        BUILD_ARGS+=(--load)
    fi
fi

BUILD_ARGS+=("${REPO_ROOT}/docker")

echo "==> Running: ${BUILD_ARGS[*]}"
"${BUILD_ARGS[@]}"

if [[ "${VERIFY}" -eq 1 && "${MULTI_ARCH}" -eq 0 && "${PUSH}" -eq 0 ]]; then
    "${REPO_ROOT}/docker/verify.sh" "${TAG}"
elif [[ "${VERIFY}" -eq 1 && "${MULTI_ARCH}" -eq 1 ]]; then
    echo "==> Skipping local smoke test for --multi-arch build (run without --multi-arch to --load and verify on host arch)"
elif [[ "${VERIFY}" -eq 1 && "${PUSH}" -eq 1 ]]; then
    echo "==> Skipping local smoke test for --push build (run without --push to --load and verify locally)"
fi
