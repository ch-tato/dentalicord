# Static musl binary on a distroless base: no shell, no package manager, runs as non-root.
FROM docker.io/library/rust:1.99.1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .sqlx .sqlx
COPY migrations migrations
COPY src src
# Embedded at compile time: templates, translations, password list, static files.
COPY templates templates
COPY locales locales
COPY assets assets
COPY web/static web/static
# Queries are checked against the committed .sqlx cache; no database at build time.
ENV SQLX_OFFLINE=true
RUN cargo build --release --locked

FROM gcr.io/distroless/static-debian13:nonroot
COPY --from=build /src/target/release/dentalicord /usr/local/bin/dentalicord
USER 65532:65532
ENV DENTALICORD_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/dentalicord"]
CMD ["serve"]
