(function () {
  "use strict";

  const RELEASE_VERSION = (
    document.documentElement.dataset.releaseVersion || "0.1.10"
  )
    .trim()
    .replace(/^v/, "");
  const RELEASE_TAG = `v${RELEASE_VERSION}`;
  const RELEASE_BASE_URL = `https://github.com/nkoster/teatime/releases/download/${RELEASE_TAG}`;
  const INSTALL_SCRIPT_URL = "https://teatime.w3b.net/install.sh";
  const INSTALL_ARGS = `-s -- --version ${RELEASE_TAG}`;

  const THEME_COLORS = {
    juniper: "#090e0d",
    teatime: "#0b0c10",
    ember: "#120e0d",
    porcelain: "#f4f5ee",
  };

  const HERO_TABS = {
    curl: {
      raw: `curl -fsSL ${INSTALL_SCRIPT_URL} | sh ${INSTALL_ARGS}`,
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fsSL</span> <span class="cmd-url">${INSTALL_SCRIPT_URL}</span> <span class="cmd-op">|</span> <span class="cmd-bin">sh</span> <span class="cmd-flag">${INSTALL_ARGS}</span>`,
      note: `Pre-release ${RELEASE_TAG} · detects architecture and verifies SHA-256`,
    },
    "tarball-x86": {
      raw: `curl -fLO ${RELEASE_BASE_URL}/teatime-${RELEASE_VERSION}-linux-x86_64.tar.gz`,
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fLO</span> <span class="cmd-url">${RELEASE_BASE_URL}/teatime-${RELEASE_VERSION}-linux-x86_64.tar.gz</span>`,
      note: `Linux x86_64 release tarball (${RELEASE_TAG}) · contains binaries, desktop entry & icon`,
    },
    "tarball-arm": {
      raw: `curl -fLO ${RELEASE_BASE_URL}/teatime-${RELEASE_VERSION}-linux-aarch64.tar.gz`,
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fLO</span> <span class="cmd-url">${RELEASE_BASE_URL}/teatime-${RELEASE_VERSION}-linux-aarch64.tar.gz</span>`,
      note: `Linux ARM64 (aarch64) release tarball (${RELEASE_TAG}) · contains binaries, desktop entry & icon`,
    },
    deb: {
      raw: `curl -fLO ${RELEASE_BASE_URL}/teatime_${RELEASE_VERSION}_amd64.deb && sudo apt install ./teatime_${RELEASE_VERSION}_amd64.deb`,
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fLO</span> <span class="cmd-url">${RELEASE_BASE_URL}/teatime_${RELEASE_VERSION}_amd64.deb</span> <span class="cmd-op">&amp;&amp;</span> <span class="cmd-bin">sudo apt install</span> <span class="cmd-url">./teatime_${RELEASE_VERSION}_amd64.deb</span>`,
      note: `Debian & Ubuntu package (${RELEASE_TAG}) · automatically resolves Wayland/X11 runtime libraries`,
    },
    source: {
      raw: "git clone https://github.com/nkoster/teatime.git && cd teatime && make release",
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">git clone</span> <span class="cmd-url">https://github.com/nkoster/teatime.git</span> <span class="cmd-op">&amp;&amp;</span> <span class="cmd-bin">cd</span> teatime <span class="cmd-op">&amp;&amp;</span> <span class="cmd-bin">make release</span>`,
      note: "Builds workspace with stable Rust and installs teatime & teatimed to ~/.local/bin",
    },
  };

  // Fallback embedded install.sh text in case page is opened directly via file://
  const FALLBACK_INSTALL_SH = `#!/bin/sh
# Teatime installer for Linux (x86_64 and aarch64)
# Full source at ./install.sh (${INSTALL_SCRIPT_URL})
#
# 1. Detects Linux architecture (x86_64 or aarch64)
# 2. Downloads a tarball and its .sha256 file (latest stable or a selected tag)
# 3. Checks SHA-256 and both programs' release and protocol versions
# 4. Stops on download or verification failure without changing channels
# 5. Installs both programs in ~/.local/bin and optional desktop files in the XDG data directory
# 6. Attempts rollback on replacement errors and reports backups that need manual recovery
#
# Use direct downloads through v0.1.5. Replacing files leaves a running daemon in place.
#
# Options:
#   --version TAG   Select a specific release or pre-release with a checksum
#   --prefix DIR    Custom install prefix (default: ~/.local)
#   --no-desktop    Skip desktop launcher & icon
#   --dry-run       Preview URLs and prefix without downloading`;

  // ---------- Clipboard helper with toast ----------
  let toastTimer = null;
  const toastEl = document.getElementById("copy-toast");
  const toastTextEl = document.getElementById("copy-toast-text");

  function showToast(msg) {
    if (!toastEl || !toastTextEl) return;
    toastTextEl.textContent = msg;
    toastEl.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove("show"), 2200);
  }

  async function copyText(text, triggerBtn) {
    try {
      if (navigator.clipboard && window.isSecureContext) {
        await navigator.clipboard.writeText(text);
      } else {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        document.body.removeChild(ta);
      }
      if (triggerBtn) {
        triggerBtn.classList.add("copied");
        const label = triggerBtn.querySelector(".copy-label");
        const prev = label ? label.textContent : null;
        if (label) label.textContent = "Copied!";
        setTimeout(() => {
          triggerBtn.classList.remove("copied");
          if (label && prev) label.textContent = prev;
        }, 1800);
      }
      showToast("Copied command to clipboard");
    } catch (_) {
      showToast("Copy failed — select and press Ctrl+C");
    }
  }

  // ---------- Initialize ASCII Logo Engine ----------
  const canvas = document.getElementById("teatime-ascii-canvas");
  let logoEngine = null;
  if (canvas && window.TeatimeAsciiLogo) {
    logoEngine = new window.TeatimeAsciiLogo(canvas, { theme: "teatime" });
  }

  const toggleBtn = document.getElementById("ascii-toggle-btn");
  const rippleBtn = document.getElementById("ascii-ripple-btn");
  if (toggleBtn && logoEngine) {
    toggleBtn.addEventListener("click", () => {
      const nextPaused = !logoEngine.paused;
      logoEngine.setPaused(nextPaused);
      toggleBtn.setAttribute("aria-pressed", String(nextPaused));
      toggleBtn.textContent = nextPaused ? "Play" : "Pause";
    });
  }
  if (rippleBtn && logoEngine) {
    rippleBtn.addEventListener("click", () => logoEngine.triggerWave());
  }

  // ---------- Theme Switcher (Juniper / Teatime / Ember / Porcelain) ----------
  const themeBtns = document.querySelectorAll("[data-set-theme]");
  const themeLabel = document.getElementById("ascii-theme-label");
  const themeColorMeta = document.querySelector('meta[name="theme-color"]');

  function applyTheme(name) {
    document.documentElement.setAttribute("data-theme", name);
    themeBtns.forEach((btn) => {
      btn.setAttribute("aria-pressed", String(btn.dataset.setTheme === name));
    });
    if (themeLabel) themeLabel.textContent = `theme: ${name}`;
    if (themeColorMeta && THEME_COLORS[name]) {
      themeColorMeta.setAttribute("content", THEME_COLORS[name]);
    }
    if (logoEngine) logoEngine.setTheme(name);
    try {
      localStorage.setItem("teatime-www-theme", name);
    } catch (_) {
      // Ignore storage errors in private browsing
    }
  }

  themeBtns.forEach((btn) => {
    btn.addEventListener("click", () => applyTheme(btn.dataset.setTheme));
  });

  try {
    const rawSaved = localStorage.getItem("teatime-www-theme");
    const savedTheme = rawSaved === "obsidian" ? "teatime" : rawSaved;
    if (savedTheme && ["juniper", "teatime", "ember", "porcelain"].includes(savedTheme)) {
      applyTheme(savedTheme);
    }
  } catch (_) {}

  // ---------- Hero Install Tabs ----------
  let activeHeroTab = "curl";
  const heroTabs = document.querySelectorAll("[data-install-tab]");
  const heroCmdDisplay = document.getElementById("hero-cmd-display");
  const heroCmdNote = document.getElementById("hero-cmd-note");
  const heroCopyBtn = document.getElementById("hero-copy-btn");

  function selectHeroTab(tab) {
    const key = tab.dataset.installTab;
    if (!HERO_TABS[key]) return;
    activeHeroTab = key;
    heroTabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
    if (heroCmdDisplay) heroCmdDisplay.innerHTML = HERO_TABS[key].html;
    if (heroCmdNote) heroCmdNote.textContent = HERO_TABS[key].note;
  }

  heroTabs.forEach((tab) => {
    if (tab.getAttribute("aria-selected") === "true") selectHeroTab(tab);
    tab.addEventListener("click", () => selectHeroTab(tab));
  });

  if (heroCopyBtn) {
    heroCopyBtn.addEventListener("click", () => {
      copyText(HERO_TABS[activeHeroTab].raw, heroCopyBtn);
    });
  }

  // ---------- Individual Copy Buttons ----------
  setPreCommand(document.getElementById("installer-cmd-pre"), HERO_TABS.curl.raw);
  const installerCopy = document.getElementById("installer-copy-btn");
  if (installerCopy) installerCopy.dataset.copyText = HERO_TABS.curl.raw;

  document.querySelectorAll("[data-copy-text]").forEach((btn) => {
    btn.addEventListener("click", () => {
      copyText(btn.getAttribute("data-copy-text") || "", btn);
    });
  });

  // ---------- Architecture Toggle in Install Section ----------
  const archBtns = document.querySelectorAll("[data-arch]");
  const tarballBadge = document.getElementById("tarball-arch-badge");
  const tarballPre = document.getElementById("tarball-cmd-pre");
  const tarballCopy = document.getElementById("tarball-copy-btn");
  const debBadge = document.getElementById("deb-arch-badge");
  const debPre = document.getElementById("deb-cmd-pre");
  const debCopy = document.getElementById("deb-copy-btn");

  function setPreCommand(preEl, cmd) {
    if (!preEl) return;
    const prompt = document.createElement("span");
    prompt.className = "cmd-prompt";
    prompt.textContent = "$";
    preEl.replaceChildren(prompt, document.createTextNode(cmd));
  }

  archBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      const arch = btn.dataset.arch;
      const debArch = arch === "aarch64" ? "arm64" : "amd64";
      archBtns.forEach((b) => b.setAttribute("aria-pressed", String(b === btn)));

      const tarCmd = `curl -fLO ${RELEASE_BASE_URL}/teatime-${RELEASE_VERSION}-linux-${arch}.tar.gz`;
      const debCmd = `curl -fLO ${RELEASE_BASE_URL}/teatime_${RELEASE_VERSION}_${debArch}.deb && sudo apt install ./teatime_${RELEASE_VERSION}_${debArch}.deb`;

      if (tarballBadge) tarballBadge.textContent = `linux-${arch}`;
      setPreCommand(tarballPre, tarCmd);
      if (tarballCopy) tarballCopy.setAttribute("data-copy-text", tarCmd);

      if (debBadge) debBadge.textContent = debArch;
      setPreCommand(debPre, debCmd);
      if (debCopy) debCopy.setAttribute("data-copy-text", debCmd);
    });
  });

  // ---------- Inspect install.sh Modal ----------
  const modal = document.getElementById("script-modal");
  const modalBody = document.getElementById("modal-script-body");
  const closeModalBtn = document.getElementById("close-script-modal");
  const openModalBtns = document.querySelectorAll("#open-script-modal, [data-open-modal]");
  let scriptLoaded = false;

  async function openScriptModal() {
    if (!modal) return;
    modal.hidden = false;
    requestAnimationFrame(() => modal.classList.add("open"));
    if (!scriptLoaded && modalBody) {
      try {
        const res = await fetch("./install.sh");
        if (!res.ok) throw new Error("fetch failed");
        modalBody.textContent = await res.text();
        scriptLoaded = true;
      } catch (_) {
        modalBody.textContent = FALLBACK_INSTALL_SH;
      }
    }
  }

  function closeScriptModal() {
    if (!modal) return;
    modal.classList.remove("open");
    setTimeout(() => {
      modal.hidden = true;
    }, 180);
  }

  openModalBtns.forEach((btn) => btn.addEventListener("click", openScriptModal));
  if (closeModalBtn) closeModalBtn.addEventListener("click", closeScriptModal);
  if (modal) {
    modal.addEventListener("click", (e) => {
      if (e.target === modal) closeScriptModal();
    });
  }
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && modal && !modal.hidden) {
      closeScriptModal();
    }
  });
})();
