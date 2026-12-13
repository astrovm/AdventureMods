FROM docker.io/library/rust:1.100.1-slim-trixie@sha256:6a8589f7477584a6dc4e8a573a3469fd8ce973e6c8124089da5bf37820d1c780

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
       ca-certificates curl g++ git libegl1 libgl1-mesa-dri libudev-dev \
       libxcursor1 libxi6 libxinerama1 libxkbcommon-x11-0 libxrandr2 \
       pkg-config util-linux xauth xvfb \
    && rm -rf /var/lib/apt/lists/*

RUN rustup component add clippy rustfmt llvm-tools-preview

RUN case "$(uname -m)" in \
      x86_64) \
        target=x86_64-unknown-linux-gnu; \
        cov_sha=b3f68e625481fed9b16444174f3fa5ebcdbde4a1878803a35eabe2dcefcdc41a; \
        nextest_sha=d039b43c3e0958441b6ad0a39c8884d018b3d2e8fb9928f209074b1100b5e17a ;; \
      aarch64) \
        target=aarch64-unknown-linux-gnu; \
        cov_sha=abf5f13c1520f8756d2192bfaaeadb0208f5b7eaa8cadc15bf847befa42b7360; \
        nextest_sha=ca1f81a5b86533eb45ab97e0064aa88e925e53aab9a698ca6331a7cad1f85f07 ;; \
      *) echo 'Unsupported container architecture' >&2; exit 1 ;; \
    esac \
    && curl --fail --location --silent --show-error \
       "https://github.com/taiki-e/cargo-llvm-cov/releases/download/v0.9.1/cargo-llvm-cov-${target}.tar.gz" \
       --output /tmp/cov.tar.gz \
    && echo "$cov_sha  /tmp/cov.tar.gz" | sha256sum --check - \
    && tar -xzf /tmp/cov.tar.gz -C /usr/local/cargo/bin cargo-llvm-cov \
    && curl --fail --location --silent --show-error \
       "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-0.9.152/cargo-nextest-0.9.152-${target}.tar.gz" \
       --output /tmp/nextest.tar.gz \
    && echo "$nextest_sha  /tmp/nextest.tar.gz" | sha256sum --check - \
    && tar -xzf /tmp/nextest.tar.gz -C /usr/local/cargo/bin cargo-nextest \
    && rm /tmp/cov.tar.gz /tmp/nextest.tar.gz

WORKDIR /workspace
