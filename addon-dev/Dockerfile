# Local HAOS add-on: builds the patched `govee` binary from source, then drops
# it onto the standard Home Assistant Debian base (same as the upstream add-on).
ARG BUILD_FROM

FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      pkg-config libssl-dev perl make cmake ca-certificates git \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
# Override with --build-arg if you fork/rename or want a different branch.
ARG GOVEE_REPO=https://github.com/jschmall/govee2mqtt
ARG GOVEE_REF=fix/mqtt-stall-selfheal
RUN git clone --depth 1 --branch "${GOVEE_REF}" "${GOVEE_REPO}" .
RUN cargo build --release --bin govee && strip target/release/govee

FROM ${BUILD_FROM}
RUN apt-get update && apt-get install -y --no-install-recommends \
      libssl3 ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY run.sh /run.sh
RUN chmod a+x /run.sh
COPY --from=build /src/target/release/govee /app/govee
COPY --from=build /src/AmazonRootCA1.pem /app/AmazonRootCA1.pem
COPY --from=build /src/assets /app/assets
ENV RUST_BACKTRACE=full \
    RUST_LOG_STYLE=always \
    PATH=/app:$PATH \
    XDG_CACHE_HOME=/data
CMD [ "/run.sh" ]
