.PHONY: lint lint-docs lint-links lint-workflows lint-commits lint-proto lint-generated lint-rust lint-go lint-python \
	breaking generate format test test-rust test-rust-stops test-rust-root test-go test-go-root test-cluster test-bot test-guide test-stability bench-check bench-tasks build build-rust build-go \
	build-conformance fetch-sluice audit package package-check package-apparmor image plan ci

# The check tools run from images pinned by digest, with no network and the tree read-only, so a
# machine and CI run the same bytes and need only Docker. Moved by: the PM, by hand.
MARKDOWNLINT := davidanson/markdownlint-cli2@sha256:b08223e17462fa15145e5ec429cd965cda4f9bc006ead6cd4dacc7de1a4edb06 # v0.25.0
LYCHEE := lycheeverse/lychee@sha256:eaff3e0a13603c9a701accfcc84f44158bb77bf36ecfa4622b626056c3463892 # 0.24.2
ACTIONLINT := rhysd/actionlint@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667 # 1.7.12
COMMITLINT := commitlint/commitlint@sha256:62fd292ea9765218ae76b2db37d61d58b97ed11f1e15bc75d5419376e051ac5a # 21.3.0

# The release of sluice that the tests of the launcher run has the version of its modules in go.mod. These
# are the digests of its files, from the release's SHA256SUMS. Moved with that version: the PM, by hand.
SLUICE_SHA256_linux_amd64 := 7f1899c2090f7ba39bec1df3c8ce58e5b22979217495c6d9496c6c15f73962a9
SLUICE_SHA256_linux_arm64 := b488ec5c52a1b703838414d6592b4c673dfe185e999eb78bce7c41a31f144c7b

# The systems that the packages are installed on, clean. Arch has no image for arm64. Moved by: the PM, by hand.
UBUNTU := ubuntu@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09 # 24.04
DEBIAN := debian@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 # 13-slim
FEDORA := fedora@sha256:15da97ed9aa94dd3d92c3925eb89520f6c80e07ea7ee24cba848d1f8b6912b3e # 44
ARCHLINUX := archlinux@sha256:ff915a70e9b20e35d4bd0b596df4d5955ad252c3df03b9fcc8f71890ea5ae334 # base

# What builds the image. Another version may write another image of the same programs. Moved by: the PM, by hand.
BUILDKIT := moby/buildkit@sha256:806a47f64ca083ba5729962932a9a5221cce2caf09948e20e671161835091f0c # v0.35.2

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

# buf and the Go generators, pinned in packaging/tools/go.mod. Moved by Dependabot.
BUF = go tool -modfile=packaging/tools/go.mod buf

# Each with its version.
COMMON_KINDS := command/v1beta1 files/v1beta1 keyboard/v1alpha1 microphone/v1alpha1 monitor/v1alpha1 pointer/v1alpha1 \
	speaker/v1alpha1 text/v1beta1 tools/v1alpha1
# The same kinds in their forms of the Link contract, whose packages are in the crate adam-kinds.
LINK_KINDS := command/v1beta2 files/v1beta2 keyboard/v1alpha2 microphone/v1alpha2 monitor/v1alpha2 pointer/v1alpha2 \
	speaker/v1alpha2 text/v1beta2 tools/v1alpha2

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
	@files=$$($(FILES) -- 'contract/proto/*.proto'); \
	if [ -z "$$files" ]; then echo "$@: no *.proto file $(SELECTED)" >&2; exit 1; fi; \
	echo "$@: $$(echo "$$files" | wc -l) *.proto file(s) $(SELECTED)"
	$(BUF) lint contract
	$(BUF) format contract --diff --exit-code

# A break in a beta or v1 name fails. One in an alpha name is only shown, and so is a new type of a field
# that had one of an alpha package, which is as little promised as what it held, or a new name of an
# extension that was an alpha's. buf's own switch for this lets breaks in beta names pass too, so the path
# and the name before decide. A changed rule of a kind
# counts as a break; buf does not look at options.
breaking:
	@set -e; \
	at=contract; if ! git cat-file -e "$(BASE):contract/proto" 2>/dev/null; then at=; fi; \
	if ! git cat-file -e "$(BASE):$${at:-.}/proto" 2>/dev/null; then \
	  echo "$@: no .proto files in $(BASE), nothing to compare with"; exit 0; fi; \
	old=$$(mktemp -d); trap 'rm -rf "$$old"' EXIT; \
	git archive "$(BASE):$$at" proto buf.yaml | tar -x -C "$$old"; \
	rc=0; $(BUF) breaking contract --against "$$old" >"$$old/found" || rc=$$?; \
	cat "$$old/found"; \
	if [ "$$rc" -ne 0 ] && [ ! -s "$$old/found" ]; then exit "$$rc"; fi; \
	$(BUF) build "$$old" --as-file-descriptor-set -o "$$old/old.binpb"; \
	$(BUF) build contract --as-file-descriptor-set -o "$$old/new.binpb"; \
	go run ./internal/kindrules "$$old/old.binpb" "$$old/new.binpb" >"$$old/rules"; \
	cat "$$old/rules"; cat "$$old/rules" >>"$$old/found"; \
	if grep -vE '^[^:]*/v[0-9]+alpha[0-9]+/|^<input>:.* file "[^"]*/v[0-9]+alpha[0-9]+/| changed (type|name) from "[^"]*\.v[0-9]+alpha[0-9]+\.[^"]*" to ' "$$old/found"; then \
	  echo "$@: the lines above, printed twice, break a name that is not an alpha" >&2; exit 1; fi; \
	echo "$@: compared with $(BASE), $$(wc -l <"$$old/found") break(s), all in alpha names"

# Writes the Go types and the packages of the common kinds below OUT. Rust makes its types when it
# builds.
OUT ?= .
generate:
	@$(BUF) generate contract --template contract/buf.gen.yaml -o "$(OUT)"
	@mkdir -p "$(OUT)/contract/proto/kindpkg"
	@for kind in $(COMMON_KINDS); do \
	  $(BUF) build contract --path "contract/proto/adam/$$kind" --as-file-descriptor-set --exclude-source-info \
	    -o "$(OUT)/contract/proto/kindpkg/$${kind%/*}.$${kind#*/}.binpb" || exit 1; \
	done
	@mkdir -p "$(OUT)/contract/kinds/packages"
	@for kind in $(LINK_KINDS); do \
	  $(BUF) build contract --path "contract/proto/adam/$$kind" --as-file-descriptor-set --exclude-source-info \
	    --exclude-imports -o "$(OUT)/contract/kinds/packages/$${kind%/*}.$${kind#*/}.binpb" || exit 1; \
	done
	@echo "$@: Go types and $(words $(COMMON_KINDS) $(LINK_KINDS)) kind package(s) written below $(OUT)"

# What `make generate` writes is what is committed.
lint-generated:
	@set -e; \
	new=$$(mktemp -d); trap 'rm -rf "$$new"' EXIT; \
	$(MAKE) --no-print-directory generate OUT="$$new"; \
	diff -r "$$new/sdk/go/contract" sdk/go/contract; \
	diff -r -x '*.go' "$$new/contract/proto/kindpkg" contract/proto/kindpkg; \
	diff -r "$$new/contract/kinds/packages" contract/kinds/packages; \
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

# The crates that a chip without an operating system runs too, so they build without std.
ON_A_CHIP = adam-link adam-core-decide adam-kinds
lint-rust:
	$(count_rust)
	@if grep -rIi mica core sdk/rust old/core old/sdk; then echo "$@: the core knows no provider of computers" >&2; exit 1; fi
	@if grep -rIiE 'adam.arm|maker\.example' core sdk/rust old/core old/sdk contract/proto; then echo "$@: the core knows no kind of a maker" >&2; exit 1; fi
	@if grep -rIiwE 'monitor|pointer|keyboard' core/*/src old/core/src; then echo "$@: the core looks at no kind of a screen" >&2; exit 1; fi
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo clippy -p adam-pod --test cluster --locked -- -D warnings
	cargo clippy $(addprefix -p ,$(ON_A_CHIP)) --target thumbv7m-none-eabi --locked -- -D warnings

lint-go:
	$(count_go)
	@files=$$($(GO_FILES) | xargs -0 gofmt -l); if [ -n "$$files" ]; then echo "not formatted: $$files" >&2; exit 1; fi
	go vet ./...
	go vet -tags stoppoints ./...
	go vet -tags cluster ./internal/wrapper/...
	go vet -tags guide ./tests/guide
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
	$(BUF) format contract -w

test: test-rust test-rust-stops test-go

# The crates whose tests run. ci.yml splits them between two jobs.
RUST_TESTS = --workspace
# run/sluice is tested with a real sluice.
test-rust: fetch-sluice
	$(count_rust)
	ADAM_SLUICE="$(CURDIR)/target/sluice/sluice" cargo test $(RUST_TESTS) --locked

# A conversation through the core, the launcher and real parts, with a fake model, and the rows of
# docs/architecture/failure.md that kill one of them or fill the disk. It needs ADAM_BOT_CA, docker, bubblewrap and unshare.
test-first: fetch-sluice
	cargo build --locked -p adam-launcher -p adam-brain-llm -p adam-sandbox -p adam-host -p adam-tools --features adam-launcher/stop-points,adam-sandbox/stop-points
	cargo build --locked -p adam-mica-link --bin adam-mica-link --example fake-node
	ADAM_SLUICE="$(CURDIR)/target/sluice/sluice" cargo test --locked -p adam-core-linux --features stop-points --test first --test rows -- --ignored $(FIRST_ARGS)
	ADAM_SLUICE="$(CURDIR)/target/sluice/sluice" cargo test --locked -p adam-mica-link --test whole_body -- --ignored $(FIRST_ARGS)

# The launcher stopped at each of its writes, which only a build with the stop points can be.
test-rust-stops:
	cargo test -p adam-launcher --features stop-points --test kill --locked

# A write held halfway in the kernel takes root: the test is built as the caller and run with sudo.
test-rust-root:
	cargo test --locked -p adam-sandbox --test half_write --no-run --message-format=json \
	| sed -n 's/.*"executable":"\([^"]*half_write[^"]*\)".*/\1/p' > target/half_write.path
	sudo "$$(cat target/half_write.path)" --ignored

# Go tests run the suites of tests/conformance, and a real sluice.
test-go: build-conformance fetch-sluice
	$(count_go)
	ADAM_SLUICE="$(CURDIR)/target/sluice/sluice" go test ./...
	go test -tags stoppoints ./internal/brain/...

# Plugin containers in the cluster and the namespace that KUBECONFIG, ADAM_TEST_CONTEXT and ADAM_TEST_NAMESPACE
# name. It makes two Pods there and deletes them. One has the folder of a gateway as a hostPath, and the other
# makes that folder on the node, as root. A namespace with the Pod Security level baseline or restricted
# refuses both, so it takes one with the level privileged. /run/adam-wrapper-test stays on the node, empty.
# The Pod's containers run an image without the libraries of this machine. With --target, what a build
# runs on this machine is not linked that way.
HOST = $(shell rustc --print host-tuple)
HOST_TARGET = --target $(HOST)
STATIC = RUSTFLAGS="-C target-feature=+crt-static"

test-cluster:
	$(STATIC) cargo build --locked $(HOST_TARGET) -p adam-launcher -p adam-pod --bins
	ADAM_TEST_PROGRAMS="$(CURDIR)/target/$(HOST)/debug" $(STATIC) cargo test --locked $(HOST_TARGET) -p adam-pod --test cluster

# Holding a write halfway takes userfaultfd, which only root has: the tests skip in test-go. Only the
# built test runs as root.
test-go-root:
	go test -c -o target/files.test ./internal/sandbox/files
	cd internal/sandbox/files && sudo "$(CURDIR)/target/files.test" -test.run HalfOfAWrite -test.v -test.timeout 5m

# The whole bot, said test by test: how many scenarios ran has to be readable. ADAM_BOT_CA names an
# authority that the machine trusts; without it the scenarios with the brain are skipped.
test-bot: build-conformance fetch-sluice
	ADAM_SLUICE="$(CURDIR)/target/sluice/sluice" go test -count=1 -v ./tests/bot

# Follows docs/guide word by word with what package made: installs it, runs its bodies and takes it off again.
# It needs ADAM_BOT_CA. It changes the machine as package-apparmor does, so it is for a runner that is thrown away.
test-guide:
	# The guide asks a provider's model. The test stands a fake in its place, which no release ships.
	cargo build --locked -p adam-conformance
	ADAM_GUIDE_VERSION="$(VERSION)" ADAM_GUIDE_FAKE_MODEL="$(CURDIR)/target/debug/adam-conformance" go test -tags guide -count=1 -v -timeout 20m ./tests/guide

# Real bodies with a fake model and the faults of failure.md: each row in its short form, or with FULL=1 its
# full numbers. ADAM_BOT_CA is as for test-bot.
test-stability: fetch-sluice
	ADAM_SLUICE="$(CURDIR)/target/sluice/sluice" tests/stability/run.sh

# The script comes with the comparison. Without it there is nothing to run.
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

# With the other programs that Go tests start. Tests that build them themselves name the same ones, or cargo
# would build adam-conformance anew under the tests that run it.
build-conformance:
	cargo build --locked -p adam-conformance -p adam-core -p adam-fake-sound -p adam-arm

# Without sluice in go.mod no test needs it. A download that stands still for 30 s is started again.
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
	check 2>/dev/null || curl --fail --silent --show-error --location --retry 3 --retry-all-errors --connect-timeout 20 --speed-limit 10000 --speed-time 30 --output "$$name.tar.gz" "https://dl.garam.sh/sluice/$$version/$$name.tar.gz"; \
	check || { echo "$@: $$name.tar.gz does not have the digest in the Makefile" >&2; exit 1; }; \
	tar --extract --gzip --file "$$name.tar.gz" --strip-components 1 "$$name/sluice"; \
	echo "$@: $$name"

# Needs cargo-deny and the network, so it is not a part of ci; the pipeline runs it as a job.
audit:
	cargo deny --locked check advisories bans sources

# The tag that the packages are for.
VERSION ?= v0.0.0-dev.0
# nfpm, pinned in packaging/tools/release/go.mod. Moved by Dependabot.
RELEASE_TOOL = go tool -modfile=packaging/tools/release/go.mod
PACKAGES = target/package
STAGE = $(PACKAGES)/stage
CONFORMANCE = $(PACKAGES)/conformance

# The packages and archives for this machine's processor. The tools for the notices fail for a library
# whose licence they do not find or that packaging/about.toml does not name. Needs cargo-about and, for
# its crates and sluice, the network, so it is not a part of ci; the pipeline runs it as a job.
package: export SOURCE_DATE_EPOCH = $(shell git log -1 --format=%ct)
package: fetch-sluice
	rm -rf $(PACKAGES)
	mkdir -p $(STAGE)/bin $(STAGE)/libexec/adam $(STAGE)/share/doc/adam $(CONFORMANCE)
	# Each alone, so that no other package turns a feature on in it that its notices do not know of.
	$(call program,run/cli,adam-cli,adam,adam)
	mv $(STAGE)/libexec/adam/adam $(STAGE)/bin/adam
	$(call program,core/linux,adam-core-linux,adam-core-linux,adam-core)
	$(call program,run/launcher,adam-launcher,adam-launcher,adam-launcher)
	$(call program,run/pod,adam-pod,adam-wrapper,adam-wrapper)
	$(call program,parts/brain-llm,adam-brain-llm,adam-brain-llm,adam-brain-llm)
	$(call program,parts/mica,adam-mica-link,adam-mica-link,adam-mica)
	$(call program,parts/tools,adam-tools,adam-tools,adam-tools)
	$(call program,parts/sandbox,adam-sandbox,adam-sandbox,adam-sandbox)
	$(call program,parts/host,adam-host,adam-host,adam-host)
	cp target/sluice/sluice $(STAGE)/libexec/adam/
	# The checks of the Link contract, and the brain that the first body of docs/guide/run.md is tried with.
	cargo build --release --locked -p adam-conformance-link
	cp target/release/adam-conformance-link $(CONFORMANCE)/adam-conformance
	$(call notices,tests/conformance/link,$(CONFORMANCE),crates.txt)
	mkdir $(STAGE)/share/doc/adam/sluice
	tar --extract --gzip --file "target/sluice/sluice-$$(go list -m -f '{{.Version}}' github.com/garamsh/sluice/egressapi)-linux-$$(go env GOARCH).tar.gz" --strip-components 1 \
		--directory $(STAGE)/share/doc/adam/sluice --wildcards --exclude '*/sluice' '*/*'
	chmod -R u=rwX,go=rX $(STAGE) $(CONFORMANCE)
	find $(STAGE) $(CONFORMANCE) -exec touch --no-dereference --date "@$$SOURCE_DATE_EPOCH" {} +
	mkdir $(PACKAGES)/out
	set -e; for format in deb rpm archlinux; do \
		ARCH="$$(go env GOARCH)" VERSION="$(VERSION)" STAGE="$(STAGE)" \
			$(RELEASE_TOOL) nfpm package --config packaging/nfpm.yaml --packager "$$format" --target $(PACKAGES)/out/; done
	$(call archive,adam,$(STAGE))
	$(call archive,adam-conformance,$(CONFORMANCE))
	cd $(PACKAGES)/out && sha256sum -- * && test "$$(ls | wc -l)" -eq 5

# $(call program,<crate's folder>,<package>,<binary>,<name in the package>): the program, with its notices.
define program
	ADAM_VERSION="$(VERSION)" cargo build --release --locked -p $(2) --bin $(3)
	cp target/release/$(3) $(STAGE)/libexec/adam/$(4)
	$(call notices,$(1),$(STAGE)/share/doc/adam,crates-$(4).txt)

endef

# $(call notices,<crate's folder>,<folder>,<name of the crates' file>)
define notices
	cargo about generate --locked --fail --config packaging/about.toml --manifest-path $(1)/Cargo.toml --output-file $(2)/$(3) packaging/crates.hbs
	cp "$$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" $(2)/rust.html
endef

# $(call archive,<name>,<folder>): a .tar.gz with one folder of its own name in it.
define archive
	name="$(1)-$(VERSION)-linux-$$(go env GOARCH)"; \
	tar --sort=name --owner=0 --group=0 --numeric-owner --directory $(2) --transform "s,^\.,$$name," --create . | gzip --no-name >"$(PACKAGES)/out/$$name.tar.gz"
endef

# The small images of Debian, Ubuntu and Arch leave out the folder with the notices, which a person's system
# does not.
DOCS = rm -f /etc/dpkg/dpkg.cfg.d/*; if [ -e /etc/pacman.conf ]; then sed -i /^NoExtract/d /etc/pacman.conf; fi

# Installs what package made on clean systems, starts each program there and takes it off again. On the
# first, the program of the archive adam-conformance checks the installed adam-tools once.
CHECKS_TOOLS = mkdir /tmp/checks; tar -xzf /out/adam-conformance-*.tar.gz -C /tmp/checks --strip-components 1; /tmp/checks/adam-conformance suite tools -- /usr/libexec/adam/adam-tools
package-check:
	$(call install,$(UBUNTU),$(DOCS); apt-get -qq update && apt-get -qq install -y /out/*.deb >/dev/null; $(CHECKS_TOOLS),apt-get -qq purge -y adam >/dev/null)
	$(call install,$(DEBIAN),$(DOCS); apt-get -qq update && apt-get -qq install -y /out/*.deb >/dev/null,apt-get -qq purge -y adam >/dev/null)
	$(call install,$(FEDORA),dnf -q -y install /out/*.rpm >/tmp/log 2>&1 || { cat /tmp/log; exit 1; },dnf -q -y remove adam >/dev/null 2>&1)
	if [ "$$(go env GOARCH)" = amd64 ]; then \
		$(call install,$(ARCHLINUX),$(DOCS); pacman -Syu --noconfirm >/dev/null && pacman -U --noconfirm /out/*.pkg.tar.zst >/dev/null,pacman -R --noconfirm adam >/dev/null); \
	else echo "$@: Arch has no image for this processor, its package was not installed"; fi

# What a body in a cluster starts (packaging/deploy/pod.yaml, and the programs that a spec names): the packages and
# the image have to hold each.
BODY = adam-core adam-launcher adam-wrapper adam-brain-llm adam-mica adam-tools adam-sandbox adam-host

# Each program answers when it is started wrongly. One that lacks a library, or needs a later C library, does not.
STARTS = adam help >/dev/null; test "$$(adam version)" = "adam $(VERSION)"; \
	for name in $(BODY); do test -x /usr/libexec/adam/$$name || { echo "$$name is not there" >&2; exit 1; }; done; \
	for program in /usr/libexec/adam/*; do \
		code=0; said=$$(timeout 10 $$program --no-such-flag 2>&1 </dev/null) || code=$$?; \
		case "$$code $$said" in 0* | 12[4-7]* | *GLIBC_*) echo "$$program: $$code $$said" >&2; exit 1 ;; esac; \
		echo "$$program starts"; done; \
	command -v bwrap systemd-run busctl >/dev/null; \
	for name in adam $(BODY); do test -s /usr/share/doc/adam/crates-$$name.txt; done; test -s /usr/share/doc/adam/sluice/NOTICE; \
	if [ -e /usr/share/adam/apparmor ]; then test -s /usr/share/doc/adam/apparmor/NOTICE; test -s /usr/share/doc/adam/apparmor/GPL-2.0.txt; fi

# $(call install,<image>,<command that installs>,<command that removes>)
install = docker run --rm -v "$(CURDIR)/$(PACKAGES)/out:/out:ro" $(firstword $(1)) sh -ec '$(2); $(STARTS); $(3); \
	for left in /usr/bin/adam /usr/libexec/adam /usr/share/doc/adam /usr/share/adam; do test ! -e $$left || { echo "$$left is left"; exit 1; }; done; . /etc/os-release; echo "installed, started and removed on $$PRETTY_NAME"'

# Installs the .deb on this machine and makes boxes with it, while AppArmor keeps bubblewrap from it. It
# changes the machine, so it is for a runner that is thrown away.
package-apparmor: OWN = /usr/libexec/adam/bwrap
package-apparmor:
	sudo sysctl --write kernel.apparmor_restrict_unprivileged_userns=1
	sudo apt-get install --yes ./$(PACKAGES)/out/*.deb
	@if /usr/bin/bwrap --unshare-user --unshare-net --ro-bind / / true 2>/dev/null; then \
		echo "$@: AppArmor lets the system's bubblewrap make a box, so this shows nothing" >&2; exit 1; fi
	$(OWN) --unshare-user --unshare-net --cap-add ALL --ro-bind / / cat /proc/self/attr/current | grep adam-box
	@if $(OWN) --unshare-user --unshare-net --cap-add ALL --ro-bind / / ip link add other type dummy; then \
		echo "$@: what runs in a box has rights over its network" >&2; exit 1; fi
	ADAM_BWRAP=$(OWN) cargo test --locked -p adam-box --test box
	sudo apt-get remove --yes adam
	@for left in $(OWN) /etc/apparmor.d/adam-bwrap; do test ! -e $$left || { echo "$$left is left" >&2; exit 1; }; done; \
	if sudo grep adam /sys/kernel/security/apparmor/profiles; then echo "$@: a profile is still loaded" >&2; exit 1; fi

# The image for a cluster, for both processors, in one file. It holds what the archives of both in
# $(PACKAGES)/out hold, without the command line and sluice, which a body in a cluster has no use for. Each
# program is started once in it for this machine's processor, as the image's user on a root that it cannot
# write.
IMAGE = target/image
image: export SOURCE_DATE_EPOCH = $(shell git log -1 --format=%ct)
image: BUILD = docker buildx build --builder adam-image --file packaging/image/Dockerfile --provenance=false --sbom=false
image:
	rm -rf $(IMAGE)
	set -e; for arch in amd64 arm64; do \
		mkdir -p $(IMAGE)/context/$$arch; \
		tar --extract --gzip --file $(PACKAGES)/out/adam-$(VERSION)-linux-$$arch.tar.gz --strip-components 1 \
			--exclude '*/bin' --exclude '*/sluice' --directory $(IMAGE)/context/$$arch; done
	for arch in amd64 arm64; do for name in $(BODY); do test -x $(IMAGE)/context/$$arch/libexec/adam/$$name \
		|| { echo "$$arch: $$name is not there" >&2; exit 1; }; done; done
	docker buildx create --name adam-image --driver docker-container --driver-opt image=$(firstword $(BUILDKIT))
	trap 'docker buildx rm adam-image' EXIT; set -e; \
	$(BUILD) --platform linux/amd64,linux/arm64 --output type=oci,dest=$(IMAGE)/image.tar,rewrite-timestamp=true $(IMAGE)/context; \
	$(BUILD) --tag adam-image --load $(IMAGE)/context; \
	for program in $(IMAGE)/context/amd64/libexec/adam/*; do \
		code=0; said=$$(timeout 20 docker run --rm --read-only --entrypoint "/usr/libexec/adam/$${program##*/}" adam-image --no-such-flag 2>&1) || code=$$?; \
		case "$$code $$said" in 0* | 12[4-7]* | *GLIBC_*) echo "$$program: $$code $$said" >&2; exit 1 ;; esac; \
		echo "$${program##*/} starts in the image"; done

# What the pipeline runs for the paths that differ from BASE, one name=true or name=false a line. code is all
# but the prose. slow is the package, the tests on arm64 and those in a cluster: a path that PLAIN does not
# name gets them, and so do the launcher, the wrapper, the sandbox and the command line, which hold a body's
# boxes and keys. Of sdk/go/ those are the packages that WALLS names, which the launcher and the wrapper are
# built from. guide is what the guides are made of: it has the package built and followed.
PLAIN = \.md$$|^docs/|^bench/|^tests/(bot|guide|reach|voice)/|^tests/arm/[^/]+\.go$$|^sdk/go/|^(core/[^/]+|old/core|old/mica|old/sdk|contract/(kinds|link|rust)|sdk/rust|parts/[^/]+|tests/[^/]+)/(src|tests)/|^internal/(brain|kindrules|tools)/
WALLS = ^sdk/go/(descriptor|frame|contract/adam/(core|kind|launcher|plugin|text))/
GUIDE = ^docs/(guide|example)/|^tests/(guide|reach)/
plan:
	@set -e; files=$$(git diff --name-only --no-renames "$(BASE)...HEAD"); \
	if [ -z "$$files" ]; then echo "$@: nothing differs from $(BASE)" >&2; exit 1; fi; \
	echo "$@: $$(echo "$$files" | wc -l) path(s) selected by git diff $(BASE)...HEAD" >&2; \
	echo "base=$(BASE)"; \
	other() { if echo "$$files" | grep -qvE "$$1"; then echo true; else echo false; fi; }; \
	echo "code=$$(other '\.md$$')"; \
	if echo "$$files" | grep -qE '$(WALLS)'; then echo slow=true; else echo "slow=$$(other '$(PLAIN)')"; fi; \
	if echo "$$files" | grep -qE '$(GUIDE)'; then echo guide=true; else echo guide=false; fi; \
	if echo "$$files" | grep -qE '^(bench/|Makefile$$|\.github/)'; then echo tasks=true; else echo tasks=false; fi

ci: lint breaking test bench-check build
