FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim
# The probe runs ssh and ssh-keygen inside this container.
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates openssh-client \
    && rm -rf /var/lib/apt/lists/*
# ssh refuses to run as a uid without a passwd entry.
RUN groupadd --gid 65532 nonroot \
    && useradd --uid 65532 --gid nonroot --create-home --shell /usr/sbin/nologin nonroot
WORKDIR /app
COPY --from=build /src/target/release/image-publisher /app/image-publisher
# The catalog and the pinned vendor keys travel with the binary.
COPY catalog.yaml /app/catalog.yaml
COPY keys /app/keys
USER 65532:65532
ENTRYPOINT ["/app/image-publisher"]
CMD ["check"]
