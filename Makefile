.PHONY: build test test-rust test-python check fmt clippy install

build:
	export PATH="$$HOME/.cargo/bin:$$PATH" && cargo build

test: build test-rust test-python

test-rust:
	export PATH="$$HOME/.cargo/bin:$$PATH" && cargo test

test-python: build
	python3 -m unittest discover -s tests -p "test_*.py"

check:
	export PATH="$$HOME/.cargo/bin:$$PATH" && cargo check

fmt:
	export PATH="$$HOME/.cargo/bin:$$PATH" && cargo fmt --check

clippy:
	export PATH="$$HOME/.cargo/bin:$$PATH" && cargo clippy --all-targets -- -D warnings

install:
	./install.sh
