.DEFAULT_GOAL := help

SHELL := /usr/bin/env bash
UNAME_S := $(shell uname -s)

# Configurable overrides
STEP ?=
STATE ?=
PORT ?= 8787
DB ?= homestead.db
SNAPSHOT_DIR ?= /tmp/homestead-snapshots

MAC_MOCK_FLAGS := --mock
ifneq ($(strip $(STEP)),)
  MAC_MOCK_FLAGS += --step=$(STEP)
endif
ifneq ($(strip $(STATE)),)
  MAC_MOCK_FLAGS += --mock-state=$(STATE)
endif

.PHONY: help \
	mac-dev mac-isolated mac-fresh mac-mock mac-build mac-release mac-dmg \
	mac-test mac-test-live mac-snapshots mac-xcode \
	hub hub-release hub-run cli \
	web-install web-build web-console web-examples web-dev \
	test test-rust test-js check lint-js registry-validate \
	clean clean-mac clean-all

help: ## Show available targets
	@awk 'BEGIN {FS = ":.*##"; printf "\n\033[1mHomestead2 Make Targets\033[0m\n"} \
		/^### / { printf "\n\033[36m%s\033[0m\n", substr($$0, 5) } \
		/^[a-zA-Z0-9_-]+:.*##/ { printf "  \033[32m%-20s\033[0m %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@printf "\n\033[2mExamples:\033[0m\n"
	@printf "  make mac-mock STEP=phone\n"
	@printf "  make mac-mock STATE=error\n"
	@printf "  make mac-fresh\n"
	@printf "  make mac-snapshots SNAPSHOT_DIR=/tmp/shots\n\n"

### macOS App (fast inner loop)

mac-dev: ## Build debug Homestead-Dev.app and launch it
	./desktop-macos/dev.sh

mac-isolated: ## Launch debug app with isolated dev DB & port 18787
	./desktop-macos/dev.sh --isolated

mac-fresh: ## Launch clean first-run onboarding on port 18787
	./desktop-macos/dev.sh --fresh

mac-mock: ## Instant UI-only launch with mock data (optional STEP=... STATE=...)
	./desktop-macos/dev.sh $(MAC_MOCK_FLAGS)

mac-build: ## Build debug Homestead-Dev.app without launching
	./desktop-macos/dev.sh --no-run

mac-release: ## Build signed release desktop-macos/build/Homestead.app
	./desktop-macos/build-app.sh

mac-dmg: mac-release ## Build release .app and package Homestead-macOS.dmg
	hdiutil create \
		-volname "Homestead" \
		-srcfolder desktop-macos/build/Homestead.app \
		-ov -format UDZO \
		desktop-macos/build/Homestead-macOS.dmg

mac-test: ## Run Swift unit, state-machine, and headless snapshot tests
	swift test --package-path desktop-macos

mac-test-live: hub ## Build hub (debug) and run all Swift tests incl. live hub contract test
	HOMESTEAD_LIVE_HUB_TEST=1 swift test --package-path desktop-macos

mac-snapshots: ## Render PNG screenshots of all views + recovery-kit.pdf into SNAPSHOT_DIR
	HOMESTEAD_WRITE_SNAPSHOTS="$(SNAPSHOT_DIR)" swift test --package-path desktop-macos --filter SnapshotRenderTests
	@echo "Snapshots written to $(SNAPSHOT_DIR)"

mac-xcode: ## Open the macOS Swift package in Xcode
	open desktop-macos/Package.swift

### Rust Server & CLI

hub: ## Build homestead (debug)
	cargo build -p homestead-cli --bin homestead

hub-release: ## Build homestead (release)
	cargo build --release -p homestead-cli --bin homestead

hub-run: ## Run homestead server locally (DB=homestead.db PORT=8787)
	cargo run -p homestead-cli --bin homestead -- serve --db "$(DB)" --listen "127.0.0.1:$(PORT)"

homebase: ## Build standalone homebase (debug)
	cargo build -p homebase --bin homebase

cli: ## Build homestead CLI (debug)
	cargo build -p homestead-cli

### Web UI (React + Tailwind v4 + shadcn/ui)

web-install: ## Install web frontend dependencies
	npm --prefix web install

web-console: ## Build Console UI into crates/homebase-server/console/
	npm --prefix web run build:console

web-runtime: ## Build shared React + shadcn/ui + Lucide runtime into crates/homebase-server/runtime/
	npm --prefix web run build:runtime

web-build: ## Build console and shared hub UI runtime + typecheck
	npm --prefix web run typecheck
	npm --prefix web run build

web-dev: ## Run Vite dev server for console (proxies /v1 to 127.0.0.1:8787)
	npm --prefix web run dev:console

### Testing & Verification

test-rust: ## Run Rust workspace tests
	cargo test

test-js: ## Run JS SDK tests
	npm --prefix sdk/js test

lint-js: ## Syntax-check JS files (sdk, examples, console, e2e)
	@for f in $$(find sdk/js examples crates/homebase-server/console e2e -type f \( -name '*.js' -o -name '*.mjs' \)); do \
		node --check "$$f" || exit 1; \
	done
	@echo "✓ JS syntax checks passed"

registry-validate: ## Validate app registry entries, hashes, and index
	cargo run -p homestead-cli -- registry validate

test: test-rust test-js ## Run Rust, JS SDK, and (on macOS) Swift tests
ifeq ($(UNAME_S),Darwin)
	swift test --package-path desktop-macos
endif

check: test-rust lint-js ## Run full pre-commit checks (cargo test, clippy, JS, Swift)
	cargo clippy --all-targets -- -D warnings
ifeq ($(UNAME_S),Darwin)
	swift build --package-path desktop-macos
	swift test --package-path desktop-macos
endif

### Cleanup

clean-mac: ## Remove desktop-macos build artifacts
	rm -rf desktop-macos/build desktop-macos/.build

clean: clean-mac ## Clean macOS build artifacts

clean-all: clean-mac ## Clean both macOS and Rust target artifacts
	cargo clean
