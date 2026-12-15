.PHONY: lint test build install

lint:
	cargo clippy --all-targets -- -D warnings

test:
	cargo test

build:
	cargo build --release

install: build
	mkdir -p $(HOME)/.srpls
	install -m 755 target/release/srpls $(HOME)/.srpls/srpls
