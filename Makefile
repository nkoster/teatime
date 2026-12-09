.PHONY: release

release:
	cargo build --workspace --release
	install -d $(HOME)/.local/bin
	install -m 755 target/release/teatime $(HOME)/.local/bin/
	install -m 755 target/release/teatimed $(HOME)/.local/bin/
