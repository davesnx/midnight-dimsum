# The algorithm is Rust (crates/midnight-dimsum); the bench is a web page running it as
# wasm (crates/midnight-dimsum-bench -> bench/pkg/). `make help` lists targets.

SHELL := bash
export PATH := $(HOME)/.cargo/bin:$(PATH)

PAM_DIR    := corpus/pam
WASM       := target/wasm32-unknown-unknown/wasm/midnight_dimsum_bench.wasm
PKG        := bench/pkg
# The JS reference: src/ as released in 0.1.0, before the port to Rust.
REF        := 0.1.0
REF_DIR    := target/js-ref
GOLDEN_JS  := target/golden-js
GOLDEN_RS  := target/golden-rust
ITERS      ?= 5
MAX_SIDE   ?= 480

.DEFAULT_GOAL := help
.PHONY: help setup build test lint fmt fmt-check wasm corpus fetch-corpus serve \
        bench golden parity check clean pkg pkg-test android android-test android-check \
        extension extension-check

help: ## List targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  %-12s %s\n", $$1, $$2}'

setup: ## Install the Rust toolchain and wasm-bindgen; check node and ffmpeg
	rustup show active-toolchain || rustup toolchain install
	@v=$$(grep -A1 'name = "wasm-bindgen"' Cargo.lock | sed -n 's/version = "\(.*\)"/\1/p'); \
	  wasm-bindgen --version 2>/dev/null | grep -q "$$v" || cargo install wasm-bindgen-cli --version "$$v" --locked
	@command -v node >/dev/null || { echo "node missing"; exit 1; }
	@command -v ffmpeg >/dev/null || { echo "ffmpeg missing (needed by make corpus)"; exit 1; }

build: ## Build the Rust workspace (release)
	cargo build --release

test: ## Rust tests
	cargo test

lint: fmt-check ## rustfmt check and clippy with warnings as errors
	cargo clippy --all-targets -- -D warnings

fmt: ## Format Rust code
	cargo fmt

fmt-check:
	cargo fmt --check

wasm: ## Build the wasm module and its JS glue into bench/pkg/
	cargo build -p midnight-dimsum-bench --target wasm32-unknown-unknown --profile wasm
	wasm-bindgen --target web --no-typescript --out-dir $(PKG) $(WASM)
	@ls -l $(PKG)/*.wasm

fetch-corpus: ## Download the corpus images
	npm run fetch-corpus

corpus: ## Decode the corpus to RGBA PAM for bench and parity (MAX_SIDE=480)
	MAX_SIDE=$(MAX_SIDE) scripts/corpus-pam.sh $(PAM_DIR)

$(PAM_DIR):
	MAX_SIDE=$(MAX_SIDE) scripts/corpus-pam.sh $(PAM_DIR)

serve: wasm ## Build wasm and serve the bench at http://127.0.0.1:4719/bench/
	npm run serve

bench: | $(PAM_DIR) ## Time the v3 pixel stages in Rust (ITERS=5)
	cargo bench -p midnight-dimsum --bench kernel -- --iters $(ITERS) $(CURDIR)/$(PAM_DIR)

$(REF_DIR)/src:
	mkdir -p $(REF_DIR)
	git archive $(REF) src | tar -x -C $(REF_DIR)

$(GOLDEN_JS): | $(REF_DIR)/src $(PAM_DIR)
	node scripts/golden.mjs $(REF_DIR)/src $(PAM_DIR) $(GOLDEN_JS)

golden: $(GOLDEN_JS) ## Run the JS reference (tag 0.1.0) on the corpus once

parity: $(GOLDEN_JS) ## Rust against the JS reference on the corpus: pixels ±1, features, decisions, metrics
	rm -rf $(GOLDEN_RS)
	cargo run --release -q -p midnight-dimsum-bench --bin corpus -- --0.1.0 $(PAM_DIR) $(GOLDEN_RS)
	node scripts/compare-golden.mjs $(GOLDEN_JS) $(GOLDEN_RS)

check: lint test wasm parity ## Everything CI would run

clean: ## Remove Rust builds, bench/pkg and corpus runs (keeps corpus/pam)
	cargo clean
	rm -rf $(PKG) packages/midnight-dimsum/wasm extension/src/wasm

PKG_JS     := packages/midnight-dimsum
WASM_JS    := target/wasm32-unknown-unknown/wasm/midnight_dimsum_js.wasm

pkg: ## Build the midnight-dimsum JS package (wasm) into packages/midnight-dimsum/wasm/
	cargo build -p midnight-dimsum-js --target wasm32-unknown-unknown --profile wasm
	wasm-bindgen --target web --no-typescript --out-dir $(PKG_JS)/wasm $(WASM_JS)
	@ls -l $(PKG_JS)/wasm/*.wasm

pkg-test: pkg | $(PAM_DIR) ## Test the JS package on Node (and Bun if installed)
	cd $(PKG_JS) && node --test 'test/*.test.js'
	@if command -v bun >/dev/null; then cd $(PKG_JS) && bun test --timeout 120000 test/; fi

ANDROID_HOME ?= $(HOME)/Android/Sdk
JAVA_HOME    ?= $(HOME)/.local/share/jdk-21
export JAVA_HOME
export ANDROID_HOME
GRADLE       := cd android && ./gradlew -q
ANDROID_PAM  := target/android/pam
ANDROID_GOLD := target/android/golden
ANDROID_IMGS := hn-50589784 reddit-comics-1y5jhca reddit-coolguides-1y5gfks reddit-MapPorn-1y5jnf1 x-DanHollick-HYHlgkxXcAAOC01

android: ## Debug APK of the overlay app (Rust for arm64-v8a and x86_64)
	$(GRADLE) :app:assembleDebug
	@ls -l android/app/build/outputs/apk/debug/app-debug.apk

android-test: | $(PAM_DIR) ## Android library on the host JVM against the Rust corpus runner, byte for byte
	rm -rf $(ANDROID_PAM) $(ANDROID_GOLD)
	mkdir -p $(ANDROID_PAM)
	for n in $(ANDROID_IMGS); do ln -s $(abspath $(PAM_DIR))/$$n.pam $(ANDROID_PAM)/; done
	cargo run --release -q -p midnight-dimsum-bench --bin corpus -- $(ANDROID_PAM) $(ANDROID_GOLD)
	$(GRADLE) :lib:testDebugUnitTest -Pcorpus=$(CURDIR)/$(ANDROID_PAM) -Pgolden=$(CURDIR)/$(ANDROID_GOLD)

android-check: android-test android ## Android test and APK (needs the Android SDK and NDK, see android_PLAN.md)

EXT        := extension/src

extension: pkg ## Build the browser extension into extension/src/ (load it unpacked)
	wasm-bindgen --target no-modules --no-typescript --out-dir $(EXT)/wasm $(WASM_JS)

extension-check: extension ## Playwright tests of the extension in Chromium and Firefox
	cd extension && npm ci --no-audit --no-fund && npm test
