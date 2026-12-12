# Compile and link against each distribution's own C library, libcurl and OpenSSL.
ARG BASE=rockylinux/rockylinux:9
FROM rust:1.85-bookworm AS toolchain
FROM ${BASE}
RUN if command -v zypper >/dev/null; then \
        zypper --non-interactive install --no-recommends \
            bash coreutils gcc make binutils rpm-build tar gzip findutils diffutils gawk \
            pkg-config libcurl-devel libopenssl-devel zlib-devel ca-certificates && \
        zypper clean --all; \
    else \
        dnf -y --setopt=install_weak_deps=False --allowerasing install \
            bash coreutils gcc make binutils rpm-build tar gzip findutils diffutils gawk \
            pkgconf-pkg-config libcurl-devel openssl-devel zlib-devel ca-certificates && \
        dnf clean all; \
    fi
COPY --from=toolchain /usr/local/rustup/toolchains/*/ /opt/rust/
ENV PATH="/opt/rust/bin:${PATH}" CARGO_TARGET_DIR=/build
RUN rustc --version && cargo --version && rpmbuild --version
WORKDIR /src
