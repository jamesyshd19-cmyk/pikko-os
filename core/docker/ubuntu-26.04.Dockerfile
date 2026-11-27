# Linux integration test image for the agentd core.
# Build from the repository root:
#   docker build -f core/docker/ubuntu-26.04.Dockerfile -t pikko-core-test .
#   docker run --rm pikko-core-test
FROM ubuntu:26.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential ca-certificates curl pkg-config util-linux \
      brightnessctl wireplumber \
 && rm -rf /var/lib/apt/lists/*

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --profile minimal --default-toolchain 1.93.1
ENV PATH=/root/.cargo/bin:$PATH

WORKDIR /src
COPY core/ core/
CMD ["bash", "core/docker/integration.sh"]
