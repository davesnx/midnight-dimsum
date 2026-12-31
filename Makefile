# The algorithm is Rust (crates/midnight-dimsum); the bench is a web page running it as
# wasm (crates/midnight-dimsum-bench -> bench/pkg/). `make help` lists targets.

SHELL := bash
export PATH := $(HOME)/.cargo/bin:$(PATH)

## Decoded corpus (RGBA PAM) used by bench, pkg-test and android-test
PAM_DIR      ?= corpus/pam
## Longest side when decoding the corpus
MAX_SIDE     ?= 480
## Git ref that make changed compares against
BASE         ?= origin/main
## Iterations per stage in make bench
ITERS        ?= 5
## Port for make serve
PORT         ?= 8719
## Android SDK with the NDK
ANDROID_HOME ?= $(HOME)/Android/Sdk
## JDK with javac, for Gradle
JAVA_HOME    ?= $(HOME)/.local/share/jdk-21
export JAVA_HOME
export ANDROID_HOME

WASM         := target/wasm32-unknown-unknown/wasm/midnight_dimsum_bench.wasm
PKG          := bench/pkg
GOLDEN_NOW   := target/golden-now
CHANGED      := target/changed
PKG_JS       := packages/midnight-dimsum
WASM_JS      := target/wasm32-unknown-unknown/wasm/midnight_dimsum_js.wasm
EXT          := extension/src
GRADLE       := cd android && ./gradlew -q
ANDROID_PAM  := target/android/pam
ANDROID_GOLD := target/android/golden
ANDROID_IMGS := hn-50589784 reddit-comics-1y5jhca reddit-coolguides-1y5gfks reddit-MapPorn-1y5jnf1 x-DanHollick-HYHlgkxXcAAOC01

.PHONY: help
help: ## Print this help message
	@echo ""
	@echo "List of available make commands"
	@echo ""
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-15s\033[0m %s\n", $$1, $$2}'
	@echo ""
	@echo "Parameters (make <target> NAME=value)"
	@echo ""
	@awk '/^## / {doc = substr($$0, 4); next} doc && /^[A-Z_]+ *\?=/ {split($$0, kv, / *\?= */); printf "  \033[36m%-15s\033[0m %s (default: %s)\n", kv[1], doc, kv[2]} {doc = ""}' $(MAKEFILE_LIST)
	@echo ""

.PHONY: setup
setup: ## Install the Rust toolchain and wasm-bindgen; check node and ffmpeg
	rustup show active-toolchain || rustup toolchain install
	@v=$$(grep -A1 'name = "wasm-bindgen"' Cargo.lock | sed -n 's/version = "\(.*\)"/\1/p'); \
	  wasm-bindgen --version 2>/dev/null | grep -q "$$v" || cargo install wasm-bindgen-cli --version "$$v" --locked
	@command -v node >/dev/null || { echo "node missing"; exit 1; }
	@command -v ffmpeg >/dev/null || { echo "ffmpeg missing (needed by make corpus)"; exit 1; }

.PHONY: build
build: ## Build the Rust workspace (release)
	cargo build --release

.PHONY: test
test: ## Run the Rust tests
	cargo test

.PHONY: lint
lint: fmt-check ## Check formatting and run clippy with warnings as errors
	cargo clippy --all-targets -- -D warnings

.PHONY: fmt
fmt: ## Format the Rust code
	cargo fmt

.PHONY: fmt-check
fmt-check: ## Check that the Rust code is formatted
	cargo fmt --check

.PHONY: wasm
wasm: ## Build the bench's wasm module and its JS glue into bench/pkg/
	cargo build -p midnight-dimsum-bench --target wasm32-unknown-unknown --profile wasm
	@[ $(PKG)/midnight_dimsum_bench_bg.wasm -nt $(WASM) ] || wasm-bindgen --target web --no-typescript --out-dir $(PKG) $(WASM)
	@ls -l $(PKG)/*.wasm

.PHONY: fetch-corpus
fetch-corpus: ## Download the corpus images
	npm run fetch-corpus

.PHONY: corpus
corpus: ## Decode the corpus to RGBA PAM for bench and the corpus tests (uses MAX_SIDE)
	MAX_SIDE=$(MAX_SIDE) scripts/corpus-pam.sh $(PAM_DIR)

$(PAM_DIR):
	MAX_SIDE=$(MAX_SIDE) scripts/corpus-pam.sh $(PAM_DIR)

.PHONY: invertornot
invertornot: ## Score the corpus with the InvertOrNot model into corpus/invertornot.json (review aid for compare.html)
	[ -d node_modules/onnxruntime-web ] || npm ci --no-audit --no-fund
	node scripts/invertornot.mjs

.PHONY: serve
serve: wasm ## Build wasm and serve the bench at http://127.0.0.1:PORT/bench/ (uses PORT)
	node scripts/serve.mjs --port $(PORT)

.PHONY: bench
bench: | $(PAM_DIR) ## Time textInvert and its stages in Rust (uses ITERS)
	cargo bench -p midnight-dimsum --bench kernel -- --iters $(ITERS) $(CURDIR)/$(PAM_DIR)

.PHONY: check
check: lint test wasm ## Run everything CI would run

.PHONY: clean
clean: ## Remove Rust builds and wasm outputs (keeps the decoded corpus)
	cargo clean
	rm -rf $(PKG) $(PKG_JS)/wasm $(EXT)/wasm

.PHONY: pkg
pkg: ## Build the midnight-dimsum JS package (wasm) into packages/midnight-dimsum/wasm/
	cargo build -p midnight-dimsum-js --target wasm32-unknown-unknown --profile wasm
	wasm-bindgen --target web --no-typescript --out-dir $(PKG_JS)/wasm $(WASM_JS)
	@ls -l $(PKG_JS)/wasm/*.wasm

.PHONY: pkg-test
pkg-test: pkg | $(PAM_DIR) ## Test the JS package on Node (and Bun if installed)
	rm -rf $(GOLDEN_NOW)
	cargo run --release -q -p midnight-dimsum-bench --bin corpus -- $(PAM_DIR) $(GOLDEN_NOW)
	cd $(PKG_JS) && node --test 'test/*.test.js'
	@if command -v bun >/dev/null; then cd $(PKG_JS) && bun test --timeout 120000 test/; fi

.PHONY: changed
changed: | $(PAM_DIR) ## List corpus images whose output differs from BASE (held-out apart)
	rm -rf $(CHANGED)
	mkdir -p $(CHANGED)/src
	git archive $(BASE) | tar -x -C $(CHANGED)/src
	cd $(CHANGED)/src && CARGO_TARGET_DIR=$(CURDIR)/$(CHANGED)/target cargo run --release -q -p midnight-dimsum-bench --bin corpus -- $(abspath $(PAM_DIR)) $(CURDIR)/$(CHANGED)/before
	cargo run --release -q -p midnight-dimsum-bench --bin corpus -- $(PAM_DIR) $(CHANGED)/after
	cargo run --release -q -p midnight-dimsum-bench --bin changed -- $(CHANGED)/before $(CHANGED)/after corpus/held-out.txt

.PHONY: ios
ios: ## Build the Swift package's device, simulator and host XCFramework
	bash scripts/ios.sh

.PHONY: ios-test
ios-test: ## Test the Swift package against Rust on macOS
	bash scripts/ios.sh test

.PHONY: android
android: ## Build the debug APK of the overlay app (Rust for arm64-v8a and x86_64)
	$(GRADLE) :app:assembleDebug
	@ls -l android/app/build/outputs/apk/debug/app-debug.apk

.PHONY: android-test
android-test: | $(PAM_DIR) ## Test the Android library on the host JVM against the Rust output, byte for byte
	rm -rf $(ANDROID_PAM) $(ANDROID_GOLD)
	mkdir -p $(ANDROID_PAM)
	for n in $(ANDROID_IMGS); do ln -s $(abspath $(PAM_DIR))/$$n.pam $(ANDROID_PAM)/; done
	cargo run --release -q -p midnight-dimsum-bench --bin corpus -- $(ANDROID_PAM) $(ANDROID_GOLD)
	$(GRADLE) :lib:testDebugUnitTest -Pcorpus=$(CURDIR)/$(ANDROID_PAM) -Pgolden=$(CURDIR)/$(ANDROID_GOLD)

.PHONY: android-check
android-check: android-test android ## Run the Android test and build the APK (needs ANDROID_HOME and JAVA_HOME)

.PHONY: extension
extension: ## Build the browser extension into extension/src/ (load it unpacked)
	cargo build -p midnight-dimsum-js --no-default-features --target wasm32-unknown-unknown --profile wasm --target-dir target/extension
	wasm-bindgen --target no-modules --no-typescript --out-dir $(EXT)/wasm $(WASM_JS:target/%=target/extension/%)

.PHONY: extension-firefox
extension-firefox: extension ## Build the Firefox add-on into target/firefox/
	mkdir -p target/firefox/wasm
	cp $(EXT)/background.js $(EXT)/content.js $(EXT)/content.css $(EXT)/settings.html $(EXT)/settings.js target/firefox/
	cp $(EXT)/wasm/midnight_dimsum_js.js $(EXT)/wasm/midnight_dimsum_js_bg.wasm target/firefox/wasm/
	node -e 'const m = require("./$(EXT)/manifest.json"); \
	  delete m.minimum_chrome_version; \
	  m.background = {scripts: ["wasm/midnight_dimsum_js.js", "background.js"]}; \
	  m.options_ui = {page: m.options_page, open_in_tab: true}; delete m.options_page; \
	  m.browser_specific_settings = {gecko: {id: "midnight-dimsum@davesnx", data_collection_permissions: {required: ["none"]}}}; \
	  console.log(JSON.stringify(m, null, 2))' > target/firefox/manifest.json

.PHONY: extension-check
extension-check: extension pkg ## Run the extension's Playwright tests in Chromium
	cd extension && npm ci --no-audit --no-fund && npm test
