# Builds the pikko .deb inside Ubuntu 26.04, then installs and tests it in a clean image.
FROM ubuntu:26.04 AS build
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl build-essential pkg-config && rm -rf /var/lib/apt/lists/*
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.93.1
ENV PATH=/root/.cargo/bin:$PATH
RUN cargo install cargo-deb --version ~2.12 --locked
WORKDIR /src
COPY core/ /src/
RUN cargo build --release --workspace && cargo deb -p agentd --no-build --output /out/

FROM ubuntu:26.04 AS test
RUN apt-get update && apt-get install -y --no-install-recommends systemd procps sudo && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/ /debs/
COPY core/docker/package-test.sh /package-test.sh
CMD ["sh", "/package-test.sh"]
