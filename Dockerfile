# syntax=docker/dockerfile:1
# KryptonDB — a disposable document store for agents.
#
# Build from the repository root:
#   docker build -t kryptondb .
#
# The build stage compiles the release binary with the workspace's
# locked dependencies; the runtime stage ships only that binary on a
# slim base, run by an unprivileged user.

FROM rust:1.91-slim AS build
WORKDIR /src

# The manifests and the readme the workspace's crates name, first: a
# change to a source file does not have to re-resolve the dependencies.
COPY Cargo.toml Cargo.lock README.md ./
COPY crates/kryptondb-core/Cargo.toml crates/kryptondb-core/Cargo.toml
COPY crates/kryptondb-protocol/Cargo.toml crates/kryptondb-protocol/Cargo.toml
COPY crates/kryptondb-storage/Cargo.toml crates/kryptondb-storage/Cargo.toml
COPY crates/kryptondb-server/Cargo.toml crates/kryptondb-server/Cargo.toml
COPY crates/kryptondb-cli/Cargo.toml crates/kryptondb-cli/Cargo.toml
# Stub sources, so this pass builds the dependency graph and caches it;
# the real sources arrive next.
RUN mkdir -p crates/kryptondb-core/src \
              crates/kryptondb-protocol/src \
              crates/kryptondb-storage/src \
              crates/kryptondb-server/src \
              crates/kryptondb-cli/src \
 && : > crates/kryptondb-core/src/lib.rs \
 && : > crates/kryptondb-protocol/src/lib.rs \
 && : > crates/kryptondb-storage/src/lib.rs \
 && : > crates/kryptondb-server/src/lib.rs \
 && echo 'fn main() {}' > crates/kryptondb-cli/src/main.rs \
 && cargo build --release --locked --bin kryptondb

# The real sources, over the stubs.
COPY crates/ crates/
RUN touch crates/kryptondb-cli/src/main.rs crates/kryptondb-*/src/lib.rs \
 && cargo build --release --locked --bin kryptondb

FROM debian:trixie-slim
# The data directory a `--data-dir /data` server writes to.
VOLUME ["/data"]

# An unprivileged user: the server never needs root, and a container
# that is compromised stops at its filesystem's edges.
RUN groupadd --system --gid 27017 kryptondb \
 && useradd --system --uid 27017 --gid kryptondb --home-dir /data --shell /usr/sbin/nologin kryptondb \
 && mkdir -p /data \
 && chown kryptondb:kryptondb /data
COPY --from=build /src/target/release/kryptondb /usr/local/bin/kryptondb

USER kryptondb
WORKDIR /data
EXPOSE 27017

# The same binary probes the server's own wire protocol: `ls` runs a
# real round trip and exits 0 when the server answers. Exec form, so no
# shell is needed in the image.
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
  CMD ["/usr/local/bin/kryptondb", "ls", "--uri", "mongodb://127.0.0.1:27017"]

ENTRYPOINT ["/usr/local/bin/kryptondb"]
# Loopback in a container is unreachable from outside, so the default
# binds every interface; there is no authentication, and the image is
# meant for a development host you trust.
CMD ["run", "--bind", "0.0.0.0"]
