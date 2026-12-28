FROM rust:1-alpine AS build
RUN apk add --no-cache build-base cmake
WORKDIR /app
COPY . .
RUN cargo build --release --locked --bin lt-server

FROM scratch
COPY --from=build /app/target/release/lt-server /lt-server
ENTRYPOINT ["/lt-server"]
