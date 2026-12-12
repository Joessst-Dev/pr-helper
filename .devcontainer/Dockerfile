FROM mcr.microsoft.com/devcontainers/base:ubuntu-24.04

# Same Linux packages as the Rust job in .github/workflows/ci.yml, plus git for the
# repo cache tests.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        build-essential pkg-config git \
        libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev \
        libayatana-appindicator3-dev libssl-dev \
    && rm -rf /var/lib/apt/lists/*
