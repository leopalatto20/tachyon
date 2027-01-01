# syntax=docker/dockerfile:1

# Digest-pinned static Docker CLI binary (multi-arch OCI Image Index: linux/amd64, linux/arm64).
FROM docker:29-cli@sha256:cc8dfc3346c62e18fef4a763004e6a4a09edbe23c2796b5a531bc416fea27439 AS docker-cli

# Digest-pinned Ubuntu 24.04 LTS base image (multi-arch OCI Image Index: linux/amd64, linux/arm64).
FROM ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18

ARG TARGETARCH

# Pinned release versions and SHA-256 checksums for multi-arch tarballs.
ARG RUNNER_VERSION=2.339.1
ARG RUNNER_SHA256_AMD64=54f810059f43463d2caf9d57fec2fc04fab8f57fd207c6d77be57ff7f07ba11f
ARG RUNNER_SHA256_ARM64=e281e58381a03c67a5f4387b0323ac57c879e24872a46e14570b1ef0690f49d0

ARG SCCACHE_VERSION=0.21.0
ARG SCCACHE_SHA256_AMD64=178e37c0b0d48f8f95f72b6ea9e1f2c1327be93822dc98de36d25c851dc65c80
ARG SCCACHE_SHA256_ARM64=3665b29aa28a6bf40eb13cbc559a0597822d3cf6c868015de1dacd8372266918

ARG GH_VERSION=2.108.0
ARG GH_SHA256_AMD64=09e70fd99387e52be0194131aafbac111d3404970ccc0a936f77654bba5f691e
ARG GH_SHA256_ARM64=46bb1b078dc84ce817b6a14dc1eeb3e1d7c7e6c16f61a84b73ed8a2f4466df02

ENV DEBIAN_FRONTEND=noninteractive \
    RUNNER_MANUALLY_TRAP_SIG=1 \
    ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT=1 \
    ImageOS=ubuntu24 \
    RUNNER_TOOL_CACHE=/opt/hostedtoolcache \
    AGENT_TOOLSDIRECTORY=/opt/hostedtoolcache

# Install core CI utilities and runner runtime dependencies using BuildKit cache mounts.
RUN --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    set -eux; \
    rm -f /etc/apt/apt.conf.d/docker-clean; \
    echo 'Binary::apt::APT::Keep-Downloaded-Packages "true";' > /etc/apt/apt.conf.d/keep-cache; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        curl \
        git \
        gnupg \
        gosu \
        jq \
        libatomic1 \
        libicu74 \
        libssl3 \
        openssl \
        pkg-config \
        python3 \
        tar \
        tini \
        unzip \
        zstd

# Install digest-pinned static Docker CLI binary (without pulling in dockerd).
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker

# Install pinned GitHub CLI (gh) and sccache with SHA-256 checksum verification.
RUN set -eux; \
    case "${TARGETARCH}" in \
        amd64) \
            gh_arch="amd64"; \
            gh_sha256="${GH_SHA256_AMD64}"; \
            sccache_arch="x86_64"; \
            sccache_sha256="${SCCACHE_SHA256_AMD64}"; \
            ;; \
        arm64) \
            gh_arch="arm64"; \
            gh_sha256="${GH_SHA256_ARM64}"; \
            sccache_arch="aarch64"; \
            sccache_sha256="${SCCACHE_SHA256_ARM64}"; \
            ;; \
        *) \
            echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; \
            exit 1; \
            ;; \
    esac; \
    tmpdir="$(mktemp -d)"; \
    trap 'rm -rf "${tmpdir}"' EXIT; \
    \
    gh_tarball="gh_${GH_VERSION}_linux_${gh_arch}.tar.gz"; \
    curl -fsSL "https://github.com/cli/cli/releases/download/v${GH_VERSION}/${gh_tarball}" -o "${tmpdir}/${gh_tarball}"; \
    echo "${gh_sha256}  ${tmpdir}/${gh_tarball}" | sha256sum -c -; \
    tar -xzf "${tmpdir}/${gh_tarball}" -C "${tmpdir}"; \
    install -m 0755 "${tmpdir}/gh_${GH_VERSION}_linux_${gh_arch}/bin/gh" /usr/local/bin/gh; \
    \
    sccache_dir="sccache-v${SCCACHE_VERSION}-${sccache_arch}-unknown-linux-musl"; \
    sccache_tarball="${sccache_dir}.tar.gz"; \
    curl -fsSL "https://github.com/mozilla/sccache/releases/download/v${SCCACHE_VERSION}/${sccache_tarball}" -o "${tmpdir}/${sccache_tarball}"; \
    echo "${sccache_sha256}  ${tmpdir}/${sccache_tarball}" | sha256sum -c -; \
    tar -xzf "${tmpdir}/${sccache_tarball}" -C "${tmpdir}"; \
    install -m 0755 "${tmpdir}/${sccache_dir}/sccache" /usr/local/bin/sccache

# Create non-root runner user (UID/GID 1001, no sudo) and pre-create tool/cache mountpoints for T-07.
RUN set -eux; \
    groupadd --gid 1001 runner; \
    useradd --uid 1001 --gid 1001 --create-home --home-dir /home/runner --shell /bin/bash runner; \
    install -d -o runner -g runner -m 0755 \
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
        /opt/hostedtoolcache; \
    install -d -o root -g root -m 0755 /run/tachyon

# Install pinned stock actions/runner tarball with SHA-256 checksum verification.
RUN set -eux; \
    case "${TARGETARCH}" in \
        amd64) \
            runner_arch="x64"; \
            runner_sha256="${RUNNER_SHA256_AMD64}"; \
            ;; \
        arm64) \
            runner_arch="arm64"; \
            runner_sha256="${RUNNER_SHA256_ARM64}"; \
            ;; \
        *) \
            echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; \
            exit 1; \
            ;; \
    esac; \
    tmpdir="$(mktemp -d)"; \
    trap 'rm -rf "${tmpdir}"' EXIT; \
    runner_tarball="actions-runner-linux-${runner_arch}-${RUNNER_VERSION}.tar.gz"; \
    curl -fsSL "https://github.com/actions/runner/releases/download/v${RUNNER_VERSION}/${runner_tarball}" -o "${tmpdir}/${runner_tarball}"; \
    echo "${runner_sha256}  ${tmpdir}/${runner_tarball}" | sha256sum -c -; \
    tar -xzf "${tmpdir}/${runner_tarball}" -C /home/runner/actions-runner; \
    chown -R runner:runner /home/runner/actions-runner

COPY --chmod=0755 entrypoint.sh /usr/local/bin/entrypoint.sh

WORKDIR /home/runner/actions-runner

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/entrypoint.sh"]
