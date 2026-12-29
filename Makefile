WINDOWS_TARGET := x86_64-pc-windows-msvc

.DEFAULT_GOAL := help

.PHONY: help
help: ## Show the commands
	@awk -F ':.*## ' '/^[a-z-]+:.*## / { printf "  %-16s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

.PHONY: run
run: ## Run kod in this folder
	cargo run --package kod -- --foreground .

.PHONY: build
build: ## Build dist/kod for this system
	cargo build --release --locked --package kod
	mkdir -p dist
	cp target/release/kod dist/kod

.PHONY: build-server
build-server: ## Build dist/kod-server, which connects people in rooms
	cargo build --release --locked --package kod-server
	mkdir -p dist
	cp target/release/kod-server dist/kod-server

.PHONY: build-windows
build-windows: ## Build dist/kod.exe for Windows, from Linux or WSL
	@cargo xwin --version >/dev/null 2>&1 || { echo "cargo-xwin is missing. Run: cargo install --locked cargo-xwin"; exit 1; }
	rustup target add $(WINDOWS_TARGET)
	scripts/get-ghostty
	cargo xwin build --release --locked --package kod --target $(WINDOWS_TARGET)
	mkdir -p dist
	cp target/$(WINDOWS_TARGET)/release/kod.exe dist/kod.exe

.PHONY: install-windows
install-windows: build-windows ## Install kod.exe, and the command kod for WSL
	scripts/install-windows.sh

.PHONY: test
test: ## Run the tests
	cargo test --workspace --locked

.PHONY: lint
lint: ## Check formatting and run clippy
	cargo fmt --check
	cargo clippy --workspace --all-targets --locked -- -D warnings

.PHONY: clean
clean: ## Delete everything that was built
	cargo clean
	rm -rf dist
