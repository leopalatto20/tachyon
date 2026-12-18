#!/usr/bin/env bash
set -euo pipefail

# Tachyon ephemeral runner entrypoint.
# Runs as root under tini (PID 1) solely to:
#   1. Inject Tachyon's local proxy CA certificate into the OS and multi-runtime trust stores.
#   2. Map the non-root `runner` user onto the mounted Docker socket's GID when present.
#   3. Perform a one-way privilege drop via `exec gosu runner` into `actions/runner` JIT mode.

readonly CA_DEST="/usr/local/share/ca-certificates/tachyon-proxy.crt"
readonly CA_BUNDLE="/etc/ssl/certs/ca-certificates.crt"
readonly DEFAULT_CA_PATH="/run/tachyon/ca.crt"
readonly DOCKER_SOCK="/var/run/docker.sock"

inject_ca_trust() {
    local ca_injected=0

    if [[ -n "${TACHYON_CA_CERT_PEM:-}" ]]; then
        printf '%s\n' "${TACHYON_CA_CERT_PEM}" > "${CA_DEST}"
        chmod 0644 "${CA_DEST}"
        ca_injected=1
    elif [[ -n "${TACHYON_CA_CERT_PATH:-}" ]]; then
        if [[ ! -f "${TACHYON_CA_CERT_PATH}" || ! -s "${TACHYON_CA_CERT_PATH}" ]]; then
            echo "tachyon-entrypoint: TACHYON_CA_CERT_PATH '${TACHYON_CA_CERT_PATH}' does not exist or is empty" >&2
            exit 1
        fi
        cp "${TACHYON_CA_CERT_PATH}" "${CA_DEST}"
        chmod 0644 "${CA_DEST}"
        ca_injected=1
    elif [[ -f "${DEFAULT_CA_PATH}" && -s "${DEFAULT_CA_PATH}" ]]; then
        cp "${DEFAULT_CA_PATH}" "${CA_DEST}"
        chmod 0644 "${CA_DEST}"
        ca_injected=1
    fi

    if [[ "${ca_injected}" -eq 1 ]]; then
        local ca_output
        if ! ca_output="$(update-ca-certificates 2>&1)"; then
            echo "tachyon-entrypoint: update-ca-certificates failed: ${ca_output}" >&2
            exit 1
        fi
        export SSL_CERT_FILE="${CA_BUNDLE}"
        export NODE_EXTRA_CA_CERTS="${CA_DEST}"
        export REQUESTS_CA_BUNDLE="${CA_BUNDLE}"
        export CURL_CA_BUNDLE="${CA_BUNDLE}"
        export GIT_SSL_CAINFO="${CA_BUNDLE}"
    fi
}

configure_docker_socket() {
    if [[ ! -S "${DOCKER_SOCK}" ]]; then
        return 0
    fi

    local sock_gid
    sock_gid="$(stat -c '%g' "${DOCKER_SOCK}")"

    local existing_group
    existing_group="$(getent group "${sock_gid}" | cut -d: -f1 || true)"

    if [[ -n "${existing_group}" ]]; then
        usermod -aG "${existing_group}" runner
    elif getent group docker >/dev/null 2>&1; then
        groupmod -g "${sock_gid}" docker
        usermod -aG docker runner
    else
        groupadd --gid "${sock_gid}" docker
        usermod -aG docker runner
    fi
}

inject_ca_trust
configure_docker_socket

# Allow explicit command overrides (used by contract verification and diagnostics)
# while still enforcing CA injection, docker.sock GID mapping, and one-way privilege drop.
if [[ "$#" -gt 0 ]]; then
    exec gosu runner "$@"
fi

jit_config="${ACTIONS_RUNNER_INPUT_JITCONFIG:-${JIT_CONFIG:-}}"
if [[ -z "${jit_config}" ]]; then
    echo "tachyon-entrypoint: ACTIONS_RUNNER_INPUT_JITCONFIG (or JIT_CONFIG) is required and must be non-empty" >&2
    exit 1
fi

unset ACTIONS_RUNNER_INPUT_JITCONFIG JIT_CONFIG

exec gosu runner ./run.sh --jitconfig "${jit_config}"
