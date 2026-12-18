# Multi-stage build for the guttersnipe Python bindings.
#
# Stage 1 builds the guttersnipe worker binary + the PyO3 wheel inside the
# official manylinux-based maturin image, so the wheel runs on far older
# glibc than this (or any) build host provides natively.
#
# Stage 2 is a slim runtime image with the wheel installed, ready to
# `import guttersnipe`.
#
# Build:
#   docker build -t guttersnipe .
#
# Run (parse a PDF mounted from the host):
#   docker run --rm -v /path/to/pdfs:/data guttersnipe \
#       python3 -c "import guttersnipe; print(guttersnipe.parse('/data/input.pdf').markdown[:200])"
#
# Extract the wheel to install elsewhere instead of running the image:
#   docker build -t guttersnipe .
#   docker create --name rpp_extract guttersnipe
#   docker cp rpp_extract:/wheel/. ./dist
#   docker rm rpp_extract

# Pinned by digest, not `:latest`. An unpinned base in a released Dockerfile means
# "this builds until it doesn't", and the pin is what makes the manylinux glibc
# floor of the resulting wheel a known quantity rather than whatever upstream last
# moved to. A digest also cannot be retagged underneath us, which a version tag
# can. Multi-arch index (linux/amd64 + linux/arm64), resolved 2026-09-02.
#
# To bump: docker pull ghcr.io/pyo3/maturin:latest && \
#          docker inspect --format='{{index .RepoDigests 0}}' ghcr.io/pyo3/maturin:latest
# Then rebuild and run the tests -- `docker build` is a CI job, so a bad bump
# surfaces there.
FROM ghcr.io/pyo3/maturin@sha256:1c897d72a79c083cdea8829662f7b28e7657cf5b0d7f44fb4231e55998cf52ed AS builder
WORKDIR /io
COPY . .
RUN cargo build --release --bin guttersnipe \
    && mkdir -p python/guttersnipe/bin \
    && cp target/release/guttersnipe python/guttersnipe/bin/guttersnipe \
    && maturin build --release -i /opt/python/cp312-cp312/bin/python3 --out /wheel

FROM python:3.12-slim
COPY --from=builder /wheel /wheel
RUN pip install --no-cache-dir /wheel/guttersnipe-*.whl
WORKDIR /data
