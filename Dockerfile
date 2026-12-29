# syntax=docker/dockerfile:1.7
#
# Образ демона schedd. Multi-stage: сборка на rust, рантайм — distroless (без
# shell и пакетного менеджера). Переменные можно переопределить при сборке:
#   docker build --build-arg RUST_IMAGE=rust:1.100-slim-bookworm .

ARG RUST_IMAGE=rust:1.100-slim-bookworm

# --- builder ----------------------------------------------------------------
FROM ${RUST_IMAGE} AS builder

WORKDIR /src
ENV CARGO_TERM_COLOR=never

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p sched-cli \
 && cp target/release/schedd /usr/local/bin/schedd

# --- runtime ----------------------------------------------------------------
FROM gcr.io/distroless/cc-debian12:nonroot AS runtime

COPY --from=builder /usr/local/bin/schedd /usr/local/bin/schedd

# Временная модель — конфигурация экземпляра (см. docs/distribution.md, §5).
ENV SCHED_TIMEZONE=Europe/Moscow

USER nonroot:nonroot
EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/schedd"]
CMD ["run"]
