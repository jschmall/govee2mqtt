# Home Assistant builds this on the box. The govee binary is compiled from the
# fork's `main` branch and dropped onto the standard HA Debian base.
ARG BUILD_FROM

FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      pkg-config libssl-dev perl make cmake ca-certificates git \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
ARG GOVEE_REPO=https://github.com/jschmall/govee2mqtt
ARG GOVEE_REF=main
# BUILD_VERSION is supplied by the HA Supervisor from config.yaml `version:`.
# Referencing it here busts the layer cache (fresh git clone) on every bump.
ARG BUILD_VERSION=dev
RUN echo "building govee2mqtt add-on ${BUILD_VERSION} from ${GOVEE_REPO}@${GOVEE_REF}" \
    && git clone --depth 1 --branch "${GOVEE_REF}" "${GOVEE_REPO}" .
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
