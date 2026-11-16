.PHONY: build test test-python test-e2e check clean

build:
	export PATH="$$HOME/.cargo/bin:$$PATH" && cargo build

test: test-python test-e2e

test-python:
	python3 -m unittest tests/test_davinci_adapter.py

test-e2e:
	python3 -m unittest tests/test_e2e_vit.py

check:
	export PATH="$$HOME/.cargo/bin:$$PATH" && cargo check
