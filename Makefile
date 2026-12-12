.PHONY: release package install-desktop

DATADIR ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)
RELEASE_TARGET_DIR = $(or $(CARGO_TARGET_DIR),target)

release:
	cargo clean --release --target-dir "$(RELEASE_TARGET_DIR)"
	cargo build --workspace --release --target-dir "$(RELEASE_TARGET_DIR)"
	install -d "$(HOME)/.local/bin"
	install -m 755 "$(RELEASE_TARGET_DIR)/release/teatime" "$(RELEASE_TARGET_DIR)/release/teatimed" "$(HOME)/.local/bin/"

package:
	cargo build --workspace --release --locked
	sh packaging/package.sh "$${CARGO_TARGET_DIR:-target}/release"

install-desktop:
	install -D -m 644 packaging/linux/io.teatime.Terminal.desktop "$(DESTDIR)$(DATADIR)/applications/io.teatime.Terminal.desktop"
	install -D -m 644 packaging/linux/io.teatime.Terminal.png "$(DESTDIR)$(DATADIR)/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
