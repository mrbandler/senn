# List recipes
default:
    @just --list

# Install dev tools without Nix (needs cargo-binstall) and the git hooks. Keep in sync with devenv.nix.
setup:
    cargo binstall -y prek cargo-deny cargo-shear cargo-nextest cargo-hack typos-cli zizmor mdbook
    prek install

# Format all code
fmt:
    cargo fmt --all

# Run all pre-commit hooks on every file
lint:
    prek run --all-files

# Run tests (nextest + doc tests)
test *ARGS:
    cargo nextest run --workspace --all-features {{ ARGS }}
    cargo test --doc --workspace --all-features

# Parse the manifest of the fixture herd, built by Nix, with the Rust types of the library
manifest:
    #!/usr/bin/env bash
    set -euo pipefail
    manifest=$(nix build ./tests/fixture#senn-manifest --no-link --print-out-paths)
    SENN_MANIFEST="$manifest" cargo nextest run -p senn --run-ignored only the_fixture_manifest_parses

# Check that every feature compiles on its own
features:
    cargo hack check --workspace --each-feature --no-dev-deps

# Dependency policy and unused dependencies
deps:
    cargo deny check
    cargo shear

# Build API docs
doc:
    cargo doc --workspace --all-features --no-deps

# Serve the mdBook with live reload
book:
    mdbook serve docs --open

# Run everything CI runs
check: lint test manifest features deps doc

# Apply GitHub repo settings: main ruleset, squash-only merges, Pages via Actions (needs gh).
# One-shot: re-running fails (ruleset name exists -> 422, Pages already enabled -> 409).
# --silent: no response body and no pager to quit; errors still show.
gh-setup:
    @gh api --silent --method POST "repos/{owner}/{repo}/rulesets" --input .github/rulesets/main.json
    @echo "ruleset for main created (.github/rulesets/main.json)"
    @gh api --silent --method PATCH "repos/{owner}/{repo}" -F allow_squash_merge=true -F allow_merge_commit=false -F allow_rebase_merge=false -F delete_branch_on_merge=true -f squash_merge_commit_title=PR_TITLE -f squash_merge_commit_message=PR_BODY
    @echo "merges: squash only, PR title and body as commit message, branches deleted after merge"
    @gh api --silent --method POST "repos/{owner}/{repo}/pages" -f build_type=workflow
    @echo "GitHub Pages enabled, built by Actions"

# Fail if a published workspace crate is not on crates.io yet (CI runs this in every PR)
crates-reserved:
    scripts/crates-reserved.sh

# Reserve a new crate name on crates.io and hand it to trusted publishing (needs an API token)
reserve-crate name:
    scripts/reserve-crate.sh {{ name }}
