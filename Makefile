.PHONY: lint lint-docs lint-links lint-workflows lint-commits ci

# The check tools run from images pinned by digest, with no network and the tree read-only, so a
# machine and CI run the same bytes and need only Docker. Moved by: the PM, by hand.
MARKDOWNLINT := davidanson/markdownlint-cli2@sha256:b08223e17462fa15145e5ec429cd965cda4f9bc006ead6cd4dacc7de1a4edb06 # v0.25.0
LYCHEE := lycheeverse/lychee@sha256:eaff3e0a13603c9a701accfcc84f44158bb77bf36ecfa4622b626056c3463892 # 0.24.2
ACTIONLINT := rhysd/actionlint@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667 # 1.7.12
COMMITLINT := commitlint/commitlint@sha256:62fd292ea9765218ae76b2db37d61d58b97ed11f1e15bc75d5419376e051ac5a # 21.3.0

RUN = docker run --rm --network none -v "$(CURDIR):/repo:ro" -w /repo

# Tracked files and new ones git does not ignore.
FILES = git ls-files --cached --others --exclude-standard
SELECTED = selected by $(FILES)

# The commits lint-commits reads are BASE..HEAD_REF. PR_TITLE, which CI sets, is checked too.
BASE ?= origin/dev
HEAD_REF ?= HEAD

# Code adds its lint, format, test and build names here as it arrives.
lint: lint-docs lint-links lint-workflows lint-commits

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

ci: lint
