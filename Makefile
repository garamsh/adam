.PHONY: lint lint-docs lint-links lint-workflows lint-commits lint-proto lint-generated lint-rust lint-go lint-python \
	breaking generate format test test-rust test-go test-stability bench-check bench-tasks build build-rust build-go \
	build-conformance fetch-sluice audit ci

# The check tools run from images pinned by digest, with no network and the tree read-only, so a
# machine and CI run the same bytes and need only Docker. Moved by: the PM, by hand.
MARKDOWNLINT := davidanson/markdownlint-cli2@sha256:b08223e17462fa15145e5ec429cd965cda4f9bc006ead6cd4dacc7de1a4edb06 # v0.25.0
LYCHEE := lycheeverse/lychee@sha256:eaff3e0a13603c9a701accfcc84f44158bb77bf36ecfa4622b626056c3463892 # 0.24.2
ACTIONLINT := rhysd/actionlint@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667 # 1.7.12
COMMITLINT := commitlint/commitlint@sha256:62fd292ea9765218ae76b2db37d61d58b97ed11f1e15bc75d5419376e051ac5a # 21.3.0

# The release of sluice that the tests of the launcher run has the version of its modules in go.mod. These
# are the digests of its files, from the release's SHA256SUMS. Moved with that version: the PM, by hand.
SLUICE_SHA256_linux_amd64 := 53bacc210d19d12412a2e96aaf8937c13c06e40aa168fd796bb39876ff239d82
SLUICE_SHA256_linux_arm64 := c63445a289161612ed35d1ba4036de39822b8edfd668f4256e9714e970c1d529

RUN = docker run --rm --network none -v "$(CURDIR):/repo:ro" -w /repo

# Tracked files and new ones git does not ignore.
FILES = git ls-files --cached --others --exclude-standard
SELECTED = selected by $(FILES)

# The commits lint-commits reads are BASE..HEAD_REF. PR_TITLE, which CI sets, is checked too.
BASE ?= origin/dev
HEAD_REF ?= HEAD

# Rust lint levels are in Cargo.toml; a caller's flags could lift them.
unexport RUSTFLAGS
unexport CARGO_ENCODED_RUSTFLAGS

# buf and the Go generators, pinned in tools/go.mod. Moved by Dependabot.
BUF = go tool -modfile=tools/go.mod buf

COMMON_KINDS := command files text tools

# The Python project of the comparison. The versions are in bench/pyproject.toml and bench/uv.lock.
UV_RUN = uv run --directory bench --locked
# A task folder holds what an agent is given, not code of the project.
PY_FILES = $(FILES) -- 'bench/*.py' ':!bench/tasks' ':!bench/practice'

lint: lint-docs lint-links lint-workflows lint-commits lint-proto lint-generated lint-rust lint-go lint-python

lint-docs:
	@set -e; \
	files=$$($(FILES) -- '*.md'); \
	if [ -z "$$files" ]; then echo "$@: no *.md file $(SELECTED)" >&2; exit 1; fi; \
	echo "$@: $$(echo "$$files" | wc -l) *.md file(s) $(SELECTED)"; \
	$(RUN) $(MARKDOWNLINT) $$files

# Links between files of this repository, anchors included; web addresses are not fetched.
lint-links:
	@set -e; \
	files=$$($(FILES) -- '*.md'); \
	if [ -z "$$files" ]; then echo "$@: no *.md file $(SELECTED)" >&2; exit 1; fi; \
	echo "$@: $$(echo "$$files" | wc -l) *.md file(s) $(SELECTED)"; \
	$(RUN) $(LYCHEE) --offline --include-fragments --no-progress $$files

lint-workflows:
	@set -e; \
	files=$$($(FILES) -- '.github/workflows/*.yml'); \
	if [ -z "$$files" ]; then echo "$@: no workflow $(SELECTED)" >&2; exit 1; fi; \
	echo "$@: $$(echo "$$files" | wc -l) workflow(s) $(SELECTED)"; \
	$(RUN) $(ACTIONLINT) $$files

# The commit and PR title format of docs/convention/git.md, as .commitlintrc.yml states it.
lint-commits:
	@set -e; \
	subjects=$$(git log --no-merges --format=%s "$(BASE)..$(HEAD_REF)"); \
	n=0; \
	if [ -n "$$subjects" ]; then \
	  while IFS= read -r subject; do \
	    printf '%s\n' "$$subject" | $(RUN) -i $(COMMITLINT); n=$$((n+1)); \
	  done <<<"$$subjects"; \
	fi; \
	echo "$@: $$n commit subject(s) selected by git log --no-merges $(BASE)..$(HEAD_REF)"; \
	if [ -n "$${PR_TITLE:-}" ]; then \
	  printf '%s\n' "$$PR_TITLE" | $(RUN) -i $(COMMITLINT); echo "$@: PR title checked"; \
	else echo "$@: PR_TITLE not set, no PR title checked"; fi

lint-commits: SHELL := bash

lint-proto:
	@files=$$($(FILES) -- 'proto/*.proto'); \
	if [ -z "$$files" ]; then echo "$@: no *.proto file $(SELECTED)" >&2; exit 1; fi; \
	echo "$@: $$(echo "$$files" | wc -l) *.proto file(s) $(SELECTED)"
	$(BUF) lint
	$(BUF) format --diff --exit-code

# A break in a beta or v1 name fails. One in an alpha name is only shown. buf's own switch for this
# lets breaks in beta names pass too, so the path decides. A changed rule of a kind counts as a break;
# buf does not look at options.
breaking:
	@set -e; \
	if ! git cat-file -e "$(BASE):proto" 2>/dev/null; then \
	  echo "$@: no proto/ in $(BASE), nothing to compare with"; exit 0; fi; \
	old=$$(mktemp -d); trap 'rm -rf "$$old"' EXIT; \
	git archive "$(BASE)" proto buf.yaml | tar -x -C "$$old"; \
	rc=0; $(BUF) breaking --against "$$old" >"$$old/found" || rc=$$?; \
	cat "$$old/found"; \
	if [ "$$rc" -ne 0 ] && [ ! -s "$$old/found" ]; then exit "$$rc"; fi; \
	$(BUF) build "$$old" --as-file-descriptor-set -o "$$old/old.binpb"; \
	$(BUF) build --as-file-descriptor-set -o "$$old/new.binpb"; \
	go run ./internal/kindrules "$$old/old.binpb" "$$old/new.binpb" >"$$old/rules"; \
	cat "$$old/rules"; cat "$$old/rules" >>"$$old/found"; \
	if grep -vE '^[^:]*/v[0-9]+alpha[0-9]+/|^<input>:.* file "[^"]*/v[0-9]+alpha[0-9]+/' "$$old/found"; then \
	  echo "$@: the lines above, printed twice, break a name that is not an alpha" >&2; exit 1; fi; \
	echo "$@: compared with $(BASE), $$(wc -l <"$$old/found") break(s), all in alpha names"

# Writes the Go types and the packages of the common kinds below OUT. Rust makes its types when it
# builds.
OUT ?= .
generate:
	@$(BUF) generate -o "$(OUT)"
	@mkdir -p "$(OUT)/proto/kindpkg"
	@for kind in $(COMMON_KINDS); do \
	  $(BUF) build --path "proto/adam/$$kind/v1alpha1" --as-file-descriptor-set --exclude-source-info \
	    -o "$(OUT)/proto/kindpkg/$$kind.v1alpha1.binpb" || exit 1; \
	done
	@echo "$@: Go types and $(words $(COMMON_KINDS)) kind package(s) written below $(OUT)"

# What `make generate` writes is what is committed.
lint-generated:
	@set -e; \
	new=$$(mktemp -d); trap 'rm -rf "$$new"' EXIT; \
	$(MAKE) --no-print-directory generate OUT="$$new"; \
	diff -r "$$new/pkg/sdk/contract" pkg/sdk/contract; \
	diff -r -x '*.go' "$$new/proto/kindpkg" proto/kindpkg; \
	echo "$@: $$(find "$$new" -type f | wc -l) generated file(s) are as committed"

CRATES = cargo metadata --no-deps --format-version 1 --locked | grep -o '"manifest_path"' | wc -l
GO_PACKAGES = go list ./... | wc -l
GO_FILES = $(FILES) -z -- '*.go'
# Prints how many packages the next command covers, and fails at none.
define count_go
	@n=$$($(GO_PACKAGES)); echo "$@: $$n package(s) selected by go list ./..."; test "$$n" -gt 0
endef
define count_rust
	@echo "$@: $$($(CRATES)) crate(s) selected by --workspace"
endef

lint-rust:
	$(count_rust)
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings

lint-go:
	$(count_go)
	@files=$$($(GO_FILES) | xargs -0 gofmt -l); if [ -n "$$files" ]; then echo "not formatted: $$files" >&2; exit 1; fi
	go vet ./...
	go vet -tags stoppoints ./...
	go mod tidy -diff

lint-python:
	@files=$$($(PY_FILES)); \
	if [ -z "$$files" ]; then echo "$@: no Python file $(SELECTED)" >&2; exit 1; fi; \
	echo "$@: $$(echo "$$files" | wc -l) Python file(s) $(SELECTED)"
	$(UV_RUN) ruff check .
	$(UV_RUN) ruff format --check .
	$(UV_RUN) mypy .

format:
	$(UV_RUN) ruff format .
	cargo fmt --all
	$(GO_FILES) | xargs -0 gofmt -w
	$(BUF) format -w

test: test-rust test-go

test-rust:
	$(count_rust)
	cargo test --workspace --locked

# Go tests run the suites of crates/adam-conformance, and a real sluice.
test-go: build-conformance fetch-sluice
	$(count_go)
	ADAM_SLUICE="$(CURDIR)/target/sluice/sluice" go test ./...
	go test -tags stoppoints ./internal/brain/...

# The two below belong to other areas, which bring the script. Without it there is nothing to run.
test-stability:
	@if [ -d crates/adam-stability ]; then crates/adam-stability/run.sh; \
	else echo "$@: no crates/adam-stability, nothing run"; fi

bench-check:
	@if [ -d bench ]; then bench/check.sh; else echo "$@: no bench, nothing run"; fi

build: build-rust build-go

build-rust:
	$(count_rust)
	cargo build --workspace --locked

build-go:
	$(count_go)
	go build ./...
	go build -tags stoppoints ./...

# The task folders that differ from BASE, or the shard SHARD of them: solutions pass and doing nothing fails.
# The comparison's own change brings the script. Without it there is nothing to run.
bench-tasks:
	@if [ -f bench/tasks-check.sh ]; then BASE="$(BASE)" SHARD="$(SHARD)" bench/tasks-check.sh; \
	else echo "$@: no bench/tasks-check.sh, nothing run"; fi

build-conformance:
	cargo build --locked -p adam-conformance

# Without sluice in go.mod no test needs it.
fetch-sluice:
	@set -e; \
	version=$$(go list -m -f '{{.Version}}' github.com/garamsh/sluice/egressapi 2>/dev/null) || { echo "$@: no sluice in go.mod, nothing fetched"; exit 0; }; \
	platform="$$(go env GOOS)-$$(go env GOARCH)"; \
	case "$$platform" in \
	linux-amd64) digest=$(SLUICE_SHA256_linux_amd64) ;; \
	linux-arm64) digest=$(SLUICE_SHA256_linux_arm64) ;; \
	*) echo "$@: the launcher is not tested on $$platform, nothing fetched"; exit 0 ;; \
	esac; \
	name="sluice-$$version-$$platform"; \
	mkdir -p target/sluice; cd target/sluice; \
	check() { echo "$$digest  $$name.tar.gz" | sha256sum --check --status; }; \
	check 2>/dev/null || curl --fail --silent --show-error --location --retry 3 --output "$$name.tar.gz" "https://dl.garam.sh/sluice/$$version/$$name.tar.gz"; \
	check || { echo "$@: $$name.tar.gz does not have the digest in the Makefile" >&2; exit 1; }; \
	tar --extract --gzip --file "$$name.tar.gz" --strip-components 1 "$$name/sluice"; \
	echo "$@: $$name"

# Needs cargo-deny and the network, so it is not a part of ci; the pipeline runs it as a job.
audit:
	cargo deny --locked check advisories sources

ci: lint breaking test bench-check build
