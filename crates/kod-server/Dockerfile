# From the root of the repository: docker build -f crates/kod-server/Dockerfile -t kod-server .
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/kod-server crates/kod-server
# The other crates need big downloads. The versions still come from Cargo.lock.
RUN sed -i 's|members = .*|members = ["crates/kod-server"]|' Cargo.toml && \
    cargo build --release --package kod-server

FROM alpine:3
COPY --from=build /src/target/release/kod-server /usr/local/bin/
USER nobody
EXPOSE 4455
ENTRYPOINT ["kod-server"]
CMD ["--listen", "0.0.0.0:4455"]
