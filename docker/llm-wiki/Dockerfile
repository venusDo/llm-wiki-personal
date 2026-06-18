FROM node:20-bookworm-slim AS build

ENV DEBIAN_FRONTEND=noninteractive
ENV TZ=Asia/Shanghai
ENV LANG=C.UTF-8
ENV LC_ALL=C.UTF-8
ENV NPM_CONFIG_UPDATE_NOTIFIER=false
ARG NPM_REGISTRY="https://registry.npmmirror.com"
ARG DEBIAN_MIRROR="http://mirrors.aliyun.com/debian"
ARG DEBIAN_SECURITY_MIRROR="http://mirrors.aliyun.com/debian-security"
ARG RUST_VERSION="stable"

RUN npm config set registry "${NPM_REGISTRY}" \
    && npm config set fetch-retries 5 \
    && npm config set fetch-retry-mintimeout 20000 \
    && npm config set fetch-retry-maxtimeout 120000 \
    && npm config set audit false \
    && npm config set fund false

RUN sed -i "s|http://deb.debian.org/debian|${DEBIAN_MIRROR}|g" /etc/apt/sources.list.d/debian.sources \
    && sed -i "s|http://security.debian.org/debian-security|${DEBIAN_SECURITY_MIRROR}|g" /etc/apt/sources.list.d/debian.sources

RUN apt-get -o Acquire::Retries=10 -o Acquire::http::Timeout=30 update \
    && apt-get -o Acquire::Retries=10 -o Acquire::http::Timeout=30 install -y --no-install-recommends \
    build-essential \
    ca-certificates \
    curl \
    file \
    git \
    libayatana-appindicator3-dev \
    librsvg2-dev \
    libsoup-3.0-dev \
    libssl-dev \
    libwebkit2gtk-4.1-dev \
    libxdo-dev \
    patchelf \
    pkg-config \
    python3 \
    && rm -rf /var/lib/apt/lists/*

RUN curl https://sh.rustup.rs -sSf | sh -s -- -y --profile minimal --default-toolchain "${RUST_VERSION}"
ENV PATH="/root/.cargo/bin:${PATH}"

WORKDIR /build

COPY package.json package-lock.json ./
COPY src-tauri/Cargo.toml src-tauri/Cargo.lock ./src-tauri/
COPY mcp-server/package.json ./mcp-server/package.json

RUN npm ci

COPY . .

RUN npm run build \
    && cargo build --manifest-path src-tauri/Cargo.toml --release


FROM debian:bookworm-slim AS runtime

ENV DEBIAN_FRONTEND=noninteractive
ENV TZ=Asia/Shanghai
ENV LANG=C.UTF-8
ENV LC_ALL=C.UTF-8
ARG DEBIAN_MIRROR="http://mirrors.aliyun.com/debian"
ARG DEBIAN_SECURITY_MIRROR="http://mirrors.aliyun.com/debian-security"

RUN sed -i "s|http://deb.debian.org/debian|${DEBIAN_MIRROR}|g" /etc/apt/sources.list.d/debian.sources \
    && sed -i "s|http://security.debian.org/debian-security|${DEBIAN_SECURITY_MIRROR}|g" /etc/apt/sources.list.d/debian.sources

RUN apt-get -o Acquire::Retries=10 -o Acquire::http::Timeout=30 update \
    && apt-get -o Acquire::Retries=10 -o Acquire::http::Timeout=30 install -y --no-install-recommends \
    ca-certificates \
    curl \
    jq \
    libayatana-appindicator3-1 \
    librsvg2-2 \
    libsoup-3.0-0 \
    libwebkit2gtk-4.1-0 \
    libxdo3 \
    procps \
    socat \
    xauth \
    xvfb \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/llm-wiki

COPY --from=build /build/src-tauri/target/release/llm-wiki /opt/llm-wiki/llm-wiki
COPY --from=build /build/src-tauri/pdfium/libpdfium.so /opt/llm-wiki/libpdfium.so
COPY docker/llm-wiki/entrypoint.sh /usr/local/bin/llm-wiki-entrypoint.sh

RUN chmod +x /usr/local/bin/llm-wiki-entrypoint.sh /opt/llm-wiki/llm-wiki \
    && mkdir -p /data/projects /root/.local/share/com.llmwiki.app

EXPOSE 29828

ENTRYPOINT ["/usr/local/bin/llm-wiki-entrypoint.sh"]
