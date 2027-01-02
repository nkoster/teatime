.PHONY: release static-release package install-desktop

DATADIR ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)
RELEASE_TARGET_DIR = $(or $(CARGO_TARGET_DIR),target)
HOST_OS := $(shell uname -s)
HOST_ARCH := $(shell uname -m)
STATIC_TARGET ?= $(HOST_ARCH)-unknown-linux-musl

release:
	cargo build --workspace --release --target-dir "$(RELEASE_TARGET_DIR)"
	install -d "$(HOME)/.local/bin"
	install -m 755 "$(RELEASE_TARGET_DIR)/release/teatime" "$(RELEASE_TARGET_DIR)/release/teatimed" "$(HOME)/.local/bin/"
ifeq ($(HOST_OS),Linux)
	$(MAKE) static-release
	install -d "$(HOME)/.local/libexec/teatime"
	install -m 755 "$(RELEASE_TARGET_DIR)/$(STATIC_TARGET)/release/teatime" "$(HOME)/.local/libexec/teatime/teatime-linux-$(HOST_ARCH)"
	@for arch in x86_64 aarch64; do \
		[ "$$arch" = "$(HOST_ARCH)" ] && continue; \
		case "$$arch" in \
			x86_64) bin="$${TEATIME_MUSL_X86_64:-$${TEATIME_MUSL_X86_64_DIR:-$(RELEASE_TARGET_DIR)/x86_64-unknown-linux-musl/release}/teatime}" ;; \
			aarch64) bin="$${TEATIME_MUSL_AARCH64:-$${TEATIME_MUSL_AARCH64_DIR:-$(RELEASE_TARGET_DIR)/aarch64-unknown-linux-musl/release}/teatime}" ;; \
		esac; \
		if [ -f "$$bin" ]; then \
			install -m 755 "$$bin" "$(HOME)/.local/libexec/teatime/teatime-linux-$$arch"; \
		fi; \
	done
endif

static-release:
	@musl_cc=""; \
	if command -v musl-gcc >/dev/null 2>&1; then \
		case "$(STATIC_TARGET)" in \
			x86_64-unknown-linux-musl) musl_cc="CC_x86_64_unknown_linux_musl=$${CC_x86_64_unknown_linux_musl:-musl-gcc}" ;; \
			aarch64-unknown-linux-musl) musl_cc="CC_aarch64_unknown_linux_musl=$${CC_aarch64_unknown_linux_musl:-musl-gcc}" ;; \
		esac; \
	fi; \
	env $$musl_cc cargo build --workspace --release --no-default-features --target "$(STATIC_TARGET)" --target-dir "$(RELEASE_TARGET_DIR)"

package:
	cargo build --workspace --release --locked
ifeq ($(HOST_OS),Linux)
	@musl_cc=""; \
	if command -v musl-gcc >/dev/null 2>&1; then \
		case "$(STATIC_TARGET)" in \
			x86_64-unknown-linux-musl) musl_cc="CC_x86_64_unknown_linux_musl=$${CC_x86_64_unknown_linux_musl:-musl-gcc}" ;; \
			aarch64-unknown-linux-musl) musl_cc="CC_aarch64_unknown_linux_musl=$${CC_aarch64_unknown_linux_musl:-musl-gcc}" ;; \
		esac; \
	fi; \
	env $$musl_cc cargo build --workspace --release --locked --no-default-features --target "$(STATIC_TARGET)" --target-dir "$(RELEASE_TARGET_DIR)"
endif
	sh packaging/package.sh "$(RELEASE_TARGET_DIR)/release"

install-desktop:
	install -D -m 644 packaging/linux/io.teatime.Terminal.desktop "$(DESTDIR)$(DATADIR)/applications/io.teatime.Terminal.desktop"
	install -D -m 644 packaging/linux/io.teatime.Terminal.png "$(DESTDIR)$(DATADIR)/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
	install -D -m 644 packaging/linux/io.teatime.Terminal.svg "$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/io.teatime.Terminal.svg"
	for size in 16 22 24 32 48 64 256 512; do \
		install -D -m 644 "packaging/linux/icons/$${size}x$${size}/io.teatime.Terminal.png" \
			"$(DESTDIR)$(DATADIR)/icons/hicolor/$${size}x$${size}/apps/io.teatime.Terminal.png"; \
	done
