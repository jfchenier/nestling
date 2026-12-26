# Web app (Flutter), served by the server at /
FROM ghcr.io/cirruslabs/flutter:stable AS web
WORKDIR /app
COPY app/pubspec.yaml app/pubspec.lock ./
RUN flutter pub get
COPY app ./
# Shown in Settings → About (e.g. 0.2.1, or main-<commit>); docker.yml sets it.
ARG NESTLING_VERSION=""
RUN flutter build web --release --no-web-resources-cdn --dart-define=NESTLING_VERSION=$NESTLING_VERSION \
 && sh tool/finish_web_build.sh

# Server (Rust)
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock* ./
COPY migrations migrations
COPY src src
COPY docs/openapi.yaml docs/openapi.yaml
ARG NESTLING_VERSION=""
RUN cargo build --release

# Runtime image. The weekly rebuild (docker.yml) rebuilds this stage without cache, so it
# picks up the newest base image and Debian security updates.
FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home /data nestling \
    && mkdir -p /data && chown nestling /data
COPY --from=build /src/target/release/nestling /usr/local/bin/nestling
COPY --from=web /app/build/web /web
USER nestling
ENV NESTLING_DATABASE_URL=sqlite:///data/nestling.db \
    NESTLING_BIND=0.0.0.0:8080 \
    NESTLING_WEB_DIR=/web
VOLUME /data
EXPOSE 8080
# Baby monitor relay on a port of its own, only when NESTLING_TURN_PORT is set (it is otherwise
# reached through a WebSocket on 8080).
EXPOSE 3478/tcp 3478/udp
CMD ["nestling"]
