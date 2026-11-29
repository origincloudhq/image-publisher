FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app
COPY --from=build /src/target/release/image-publisher /app/image-publisher
# The catalog and the pinned vendor keys travel with the binary.
COPY catalog.yaml /app/catalog.yaml
COPY keys /app/keys
ENTRYPOINT ["/app/image-publisher"]
CMD ["check"]
