FROM rust:1-slim-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --no-create-home syncuser \
    && mkdir -p /data/rooms \
    && chown -R 10001:10001 /data
COPY --from=builder /app/target/release/quota-watch-sync /usr/local/bin/quota-watch-sync
USER 10001:10001
ENV BIND_ADDR=0.0.0.0:8790
ENV DATA_DIR=/data
EXPOSE 8790
ENTRYPOINT ["/usr/local/bin/quota-watch-sync"]
