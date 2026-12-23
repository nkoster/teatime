.PHONY: release static-release package install-desktop

DATADIR ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)
RELEASE_TARGET_DIR = $(or $(CARGO_TARGET_DIR),target)
STATIC_TARGET ?= $(shell uname -m)-unknown-linux-musl

release:
	cargo build --workspace --release --target-dir "$(RELEASE_TARGET_DIR)"
	install -d "$(HOME)/.local/bin"
	install -m 755 "$(RELEASE_TARGET_DIR)/release/teatime" "$(RELEASE_TARGET_DIR)/release/teatimed" "$(HOME)/.local/bin/"

static-release:
	cargo build --workspace --release --no-default-features --target "$(STATIC_TARGET)" --target-dir "$(RELEASE_TARGET_DIR)"

package:
	cargo build --workspace --release --locked
	sh packaging/package.sh "$${CARGO_TARGET_DIR:-target}/release"

install-desktop:
	install -D -m 644 packaging/linux/io.teatime.Terminal.desktop "$(DESTDIR)$(DATADIR)/applications/io.teatime.Terminal.desktop"
	install -D -m 644 packaging/linux/io.teatime.Terminal.png "$(DESTDIR)$(DATADIR)/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
	install -D -m 644 packaging/linux/io.teatime.Terminal.svg "$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/io.teatime.Terminal.svg"
	for size in 16 22 24 32 48 64 256 512; do \
		install -D -m 644 "packaging/linux/icons/$${size}x$${size}/io.teatime.Terminal.png" \
			"$(DESTDIR)$(DATADIR)/icons/hicolor/$${size}x$${size}/apps/io.teatime.Terminal.png"; \
	done
