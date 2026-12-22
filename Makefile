.PHONY: lint test build install

# From the PATH, or else where rustup puts it.
CARGO ?= $(or $(shell command -v cargo),$(HOME)/.cargo/bin/cargo)

lint:
	$(CARGO) clippy --all-targets -- -D warnings

test:
	$(CARGO) test

build:
	$(CARGO) build --release

install: build
	mkdir -p $(HOME)/.srpls
	install -m 755 target/release/srpls $(HOME)/.srpls/srpls
