.PHONY: release package install-desktop

DATADIR ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)

release:
	cargo build --workspace --release
	install -d $(HOME)/.local/bin
	install -m 755 target/release/teatime $(HOME)/.local/bin/
	install -m 755 target/release/teatimed $(HOME)/.local/bin/

package:
	cargo build --workspace --release --locked
	sh packaging/package.sh "$${CARGO_TARGET_DIR:-target}/release"

install-desktop:
	install -D -m 644 packaging/linux/io.teatime.Terminal.desktop "$(DESTDIR)$(DATADIR)/applications/io.teatime.Terminal.desktop"
	install -D -m 644 packaging/linux/io.teatime.Terminal.png "$(DESTDIR)$(DATADIR)/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
