#!/usr/bin/env bash
set -euo pipefail

# Container contract smoke-test suite for the Tachyon ephemeral runner image.
# Verifies:
#   1. Non-root `runner` privilege drop (UID/GID 1001), no `sudo`, env contract, and mountpoints.
#   2. Presence and executability of core CI binaries and stock `actions/runner`.
#   3. Fail-fast behavior when `JIT_CONFIG` is empty and no-op CA mode when no CA is provided.
#   4. Dynamic runtime CA injection (read-only mount + PEM env var) trusted by curl, OpenSSL,
#      Python, and Node against a local TLS listener.
#   5. Clean SIGTERM forwarding and termination under `tini`.

IMAGE="${1:-tachyon-runner:local}"

pass() {
    echo "PASS: $1"
}

fail() {
    echo "FAIL: $1" >&2
    exit 1
}

echo "==> Verifying Tachyon runner image contract: ${IMAGE}"

# ---------------------------------------------------------------------------
# 1. Non-root privilege drop, no sudo, env contract, and cache mountpoints
# ---------------------------------------------------------------------------
echo "==> [1/5] Checking non-root privilege drop, env contract, and mountpoints"
docker run --rm "${IMAGE}" bash -euo pipefail -c '
    test "$(id -u)" -eq 1001
    test "$(id -g)" -eq 1001
    test "$(id -un)" = "runner"
    ! command -v sudo >/dev/null 2>&1

    test "${RUNNER_MANUALLY_TRAP_SIG}" = "1"
    test "${ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT}" = "1"
    test "${ImageOS}" = "ubuntu24"
    test "${RUNNER_TOOL_CACHE}" = "/opt/hostedtoolcache"
    test "${AGENT_TOOLSDIRECTORY}" = "/opt/hostedtoolcache"

    for dir in \
        /home/runner \
        /home/runner/actions-runner \
        /home/runner/_work \
        /home/runner/.cache \
        /home/runner/.cache/sccache \
        /home/runner/.cache/pnpm \
        /home/runner/.cache/composer \
        /home/runner/.cache/uv \
        /home/runner/.cargo \
        /home/runner/.npm \
        /home/runner/go \
        /home/runner/go/pkg \
        /home/runner/go/pkg/mod \
        /opt/hostedtoolcache
    do
        test -d "${dir}"
        test "$(stat -c "%u:%g" "${dir}")" = "1001:1001"
    done

    # No-op CA mode when neither TACHYON_CA_CERT_PATH nor TACHYON_CA_CERT_PEM is provided.
    test ! -e /usr/local/share/ca-certificates/tachyon-proxy.crt
    test -z "${SSL_CERT_FILE:-}"
'
pass "Non-root runner (1001:1001), no sudo, env contract, mountpoints, and no-op CA mode"

# ---------------------------------------------------------------------------
# 2. Required CI binaries and actions/runner executables
# ---------------------------------------------------------------------------
echo "==> [2/5] Checking required binaries and actions/runner layout"
docker run --rm "${IMAGE}" bash -euo pipefail -c '
    for bin in git curl jq zstd docker gh sccache python3 openssl; do
        command -v "${bin}" >/dev/null 2>&1
    done

    git --version >/dev/null
    curl --version >/dev/null
    jq --version >/dev/null
    zstd --version >/dev/null
    docker --version >/dev/null
    gh --version >/dev/null
    sccache --version >/dev/null
    python3 --version >/dev/null

    test -x ./run.sh
    test -x ./bin/Runner.Listener
    test -x /usr/bin/tini
'
pass "All required CI binaries and ./bin/Runner.Listener are present and executable"

# ---------------------------------------------------------------------------
# 3. Fail-fast when JIT config is empty & accept ACTIONS_RUNNER_INPUT_JITCONFIG
# ---------------------------------------------------------------------------
echo "==> [3/5] Checking JIT config env handling (ACTIONS_RUNNER_INPUT_JITCONFIG / JIT_CONFIG)"
set +e
empty_jit_output="$(docker run --rm -e JIT_CONFIG="" -e ACTIONS_RUNNER_INPUT_JITCONFIG="" "${IMAGE}" 2>&1)"
empty_jit_status=$?
set -e
if [[ "${empty_jit_status}" -eq 0 ]]; then
    fail "Expected non-zero exit when JIT config is empty"
fi
if [[ "${empty_jit_output}" != *"is required"* ]]; then
    fail "Unexpected error output for empty JIT config: ${empty_jit_output}"
fi
set +e
actions_jit_output="$(docker run --rm -e ACTIONS_RUNNER_INPUT_JITCONFIG="invalid-smoke-test-token" "${IMAGE}" 2>&1)"
actions_jit_status=$?
set -e
if [[ "${actions_jit_output}" == *"is required"* ]]; then
    fail "Entrypoint rejected ACTIONS_RUNNER_INPUT_JITCONFIG: ${actions_jit_output}"
fi
pass "JIT config env handling verified (empty fails fast with exit ${empty_jit_status}; ACTIONS_RUNNER_INPUT_JITCONFIG accepted, runner exited ${actions_jit_status})"

# ---------------------------------------------------------------------------
# 4. Ephemeral CA injection & multi-runtime TLS trust (curl, OpenSSL, Python, Node)
# ---------------------------------------------------------------------------
echo "==> [4/5] Checking runtime CA injection and multi-runtime TLS trust"
tmpdir="$(mktemp -d)"
cleanup() {
    rm -rf "${tmpdir}"
}
trap cleanup EXIT

# Generate an ephemeral Root CA + localhost/127.0.0.1 leaf cert using the image's own openssl.
docker run --rm \
    --user "$(id -u):$(id -g)" \
    --entrypoint bash \
    -v "${tmpdir}:/certs" \
    "${IMAGE}" -euo pipefail -c '
        openssl req -x509 -newkey rsa:2048 -sha256 -days 1 -nodes \
            -subj "/CN=Tachyon Ephemeral Test CA" \
            -addext "basicConstraints=critical,CA:TRUE" \
            -addext "keyUsage=critical,keyCertSign,cRLSign" \
            -keyout /certs/ca.key \
            -out /certs/ca.crt 2>/dev/null

        openssl req -newkey rsa:2048 -nodes \
            -subj "/CN=localhost" \
            -keyout /certs/server.key \
            -out /certs/server.csr 2>/dev/null

        cat > /certs/server.ext <<EOF
basicConstraints=CA:FALSE
keyUsage=digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=DNS:localhost,IP:127.0.0.1
EOF

        openssl x509 -req -in /certs/server.csr \
            -CA /certs/ca.crt -CAkey /certs/ca.key -CAcreateserial \
            -out /certs/server.crt -days 1 -sha256 \
            -extfile /certs/server.ext 2>/dev/null
    '

# 4a. Default read-only file mount (/run/tachyon/ca.crt)
docker run --rm \
    -v "${tmpdir}/ca.crt:/run/tachyon/ca.crt:ro" \
    -v "${tmpdir}/server.crt:/tmp/tls/server.crt:ro" \
    -v "${tmpdir}/server.key:/tmp/tls/server.key:ro" \
    "${IMAGE}" bash -euo pipefail -c '
        test "${SSL_CERT_FILE}" = "/etc/ssl/certs/ca-certificates.crt"
        test "${NODE_EXTRA_CA_CERTS}" = "/usr/local/share/ca-certificates/tachyon-proxy.crt"
        test "${REQUESTS_CA_BUNDLE}" = "/etc/ssl/certs/ca-certificates.crt"
        test "${CURL_CA_BUNDLE}" = "/etc/ssl/certs/ca-certificates.crt"
        test "${GIT_SSL_CAINFO}" = "/etc/ssl/certs/ca-certificates.crt"

        # Start an ephemeral local HTTPS listener on an unprivileged port.
        python3 - <<'\''PYEOF'\'' &
import http.server, ssl

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"ok\n")
    def log_message(self, format, *args):
        pass

ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain("/tmp/tls/server.crt", "/tmp/tls/server.key")
srv = http.server.HTTPServer(("127.0.0.1", 18443), Handler)
srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
srv.serve_forever()
PYEOF
        server_pid=$!
        trap "kill ${server_pid} 2>/dev/null || true" EXIT

        # Wait for the TLS listener to accept connections.
        for _ in $(seq 1 30); do
            if curl -fsS https://localhost:18443/health >/dev/null 2>&1; then
                break
            fi
            sleep 0.1
        done

        # 1) curl
        body="$(curl -fsS https://localhost:18443/health)"
        test "${body}" = "ok"

        # 2) OpenSSL
        openssl s_client -connect 127.0.0.1:18443 -servername localhost -verify_return_error </dev/null >/dev/null 2>&1

        # 3) Python stdlib ssl/urllib
        python3 -c '\''
import urllib.request
with urllib.request.urlopen("https://localhost:18443/health", timeout=5) as r:
    assert r.status == 200 and r.read().strip() == b"ok"
'\''

        # 4) Node (actions/runner bundled runtime via NODE_EXTRA_CA_CERTS)
        node_bin="$(find ./externals -maxdepth 3 -type f -path "*/bin/node" | sort -V | tail -n 1)"
        test -n "${node_bin}"
        test -x "${node_bin}"
        "${node_bin}" -e '\''
const https = require("https");
https.get("https://localhost:18443/health", (res) => {
  if (res.statusCode !== 200) process.exit(1);
  let data = "";
  res.on("data", (c) => data += c);
  res.on("end", () => {
    if (data.trim() !== "ok") process.exit(1);
    process.exit(0);
  });
}).on("error", (err) => { console.error(err); process.exit(1); });
'\''
    '
pass "Ephemeral CA mounted at /run/tachyon/ca.crt trusted by curl, OpenSSL, Python, and Node"

# 4b. TACHYON_CA_CERT_PEM env var injection
ca_pem="$(cat "${tmpdir}/ca.crt")"
docker run --rm \
    -e TACHYON_CA_CERT_PEM="${ca_pem}" \
    -v "${tmpdir}/server.crt:/tmp/tls/server.crt:ro" \
    -v "${tmpdir}/server.key:/tmp/tls/server.key:ro" \
    "${IMAGE}" bash -euo pipefail -c '
        python3 - <<'\''PYEOF'\'' &
import http.server, ssl

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"ok-pem\n")
    def log_message(self, format, *args):
        pass

ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain("/tmp/tls/server.crt", "/tmp/tls/server.key")
srv = http.server.HTTPServer(("127.0.0.1", 18444), Handler)
srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
srv.serve_forever()
PYEOF
        server_pid=$!
        trap "kill ${server_pid} 2>/dev/null || true" EXIT

        for _ in $(seq 1 30); do
            if curl -fsS https://localhost:18444/health >/dev/null 2>&1; then
                break
            fi
            sleep 0.1
        done

        body="$(curl -fsS https://localhost:18444/health)"
        test "${body}" = "ok-pem"
    '
pass "Ephemeral CA injected via TACHYON_CA_CERT_PEM trusted by curl"

# ---------------------------------------------------------------------------
# 5. Clean SIGTERM handling under tini
# ---------------------------------------------------------------------------
echo "==> [5/5] Checking clean SIGTERM handling under tini"
cid="$(docker run -d "${IMAGE}" bash -c '
    trap "echo caught_sigterm; exit 0" TERM
    echo ready
    while :; do
        sleep 1 &
        wait $! || true
    done
')"

cleanup_container() {
    docker rm -f "${cid}" >/dev/null 2>&1 || true
    rm -rf "${tmpdir}"
}
trap cleanup_container EXIT

# Wait for the process inside the container to signal readiness.
for _ in $(seq 1 50); do
    if docker logs "${cid}" 2>&1 | grep -q "ready"; then
        break
    fi
    sleep 0.1
done

start_ts="$(date +%s)"
docker stop -t 5 "${cid}" >/dev/null
end_ts="$(date +%s)"
elapsed="$((end_ts - start_ts))"

exit_code="$(docker inspect -f '{{.State.ExitCode}}' "${cid}")"
logs="$(docker logs "${cid}" 2>&1)"

if [[ "${exit_code}" -ne 0 ]]; then
    fail "Expected exit code 0 on SIGTERM, got ${exit_code} (logs: ${logs})"
fi
if [[ "${logs}" != *"caught_sigterm"* ]]; then
    fail "Container did not observe SIGTERM (logs: ${logs})"
fi
if [[ "${elapsed}" -ge 5 ]]; then
    fail "Container took ${elapsed}s to stop (expected clean SIGTERM exit before 5s timeout)"
fi
pass "SIGTERM forwarded cleanly by tini (exit 0 in ${elapsed}s)"

echo "All Tachyon runner image contract checks passed."
