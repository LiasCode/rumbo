# The checks of AGENTS.md.
.PHONY: check release

# The systems rumbo runs on. The code is checked for each of them, whichever
# one the checks run on.
TARGETS := x86_64-unknown-linux-gnu aarch64-apple-darwin x86_64-pc-windows-msvc

# The checks every change runs.
check:
	cargo fmt --all --check
	for target in $(TARGETS); do \
		cargo clippy --workspace --all-targets --target $$target -- -D warnings || exit 1; \
	done
	cargo test --workspace
	cargo build --workspace --release

# Publishes a release on GitHub: the next version, or the one in VERSION.
release:
	python3 scripts/release.py $(VERSION)
