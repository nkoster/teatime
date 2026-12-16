(function () {
  "use strict";

  const INSTALL_SCRIPT_URL =
    "https://raw.githubusercontent.com/nkoster/teatime/main/www/install.sh";

  const HERO_TABS = {
    curl: {
      raw: `curl -fsSL ${INSTALL_SCRIPT_URL} | sh`,
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fsSL</span> <span class="cmd-url">${INSTALL_SCRIPT_URL}</span> <span class="cmd-op">|</span> <span class="cmd-bin">sh</span>`,
      note: "Auto-detects x86_64 or aarch64 · installs teatime & teatimed to ~/.local/bin",
    },
    "tarball-x86": {
      raw: "curl -fLO https://github.com/nkoster/teatime/releases/latest/download/teatime-linux-x86_64.tar.gz",
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fLO</span> <span class="cmd-url">https://github.com/nkoster/teatime/releases/latest/download/teatime-linux-x86_64.tar.gz</span>`,
      note: "Latest Linux x86_64 release tarball · contains binaries, desktop entry & icon",
    },
    "tarball-arm": {
      raw: "curl -fLO https://github.com/nkoster/teatime/releases/latest/download/teatime-linux-aarch64.tar.gz",
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fLO</span> <span class="cmd-url">https://github.com/nkoster/teatime/releases/latest/download/teatime-linux-aarch64.tar.gz</span>`,
      note: "Latest Linux ARM64 (aarch64) release tarball · Ubuntu 22.04+ / glibc 2.35+",
    },
    deb: {
      raw: "curl -fLO https://github.com/nkoster/teatime/releases/download/v0.1.0/teatime_0.1.0_amd64.deb && sudo apt install ./teatime_0.1.0_amd64.deb",
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">curl</span> <span class="cmd-flag">-fLO</span> <span class="cmd-url">https://github.com/nkoster/teatime/releases/download/v0.1.0/teatime_0.1.0_amd64.deb</span> <span class="cmd-op">&amp;&amp;</span> <span class="cmd-bin">sudo apt install</span> <span class="cmd-url">./teatime_0.1.0_amd64.deb</span>`,
      note: "Debian & Ubuntu package · automatically resolves Wayland/X11 runtime libraries",
    },
    source: {
      raw: "git clone https://github.com/nkoster/teatime.git && cd teatime && make release",
      html: `<span class="cmd-prompt">$</span><span class="cmd-bin">git clone</span> <span class="cmd-url">https://github.com/nkoster/teatime.git</span> <span class="cmd-op">&amp;&amp;</span> <span class="cmd-bin">cd</span> teatime <span class="cmd-op">&amp;&amp;</span> <span class="cmd-bin">make release</span>`,
      note: "Builds workspace with stable Rust and installs teatime & teatimed to ~/.local/bin",
    },
  };

  const SCENARIOS = {
    persist: {
      status: "teatimed · unix://control.sock",
      activeSidebar: "dev",
      leftTitle: "pane 1 · dev · zsh",
      rightTitle: "pane 2 · teatimed · session inspector",
      leftHtml: `<span class="t-green">$</span> teatime new dev
<span class="t-dim">created session</span> <span class="t-mint">dev</span> <span class="t-dim">(pid 4182, pty /dev/pts/4)</span>

<span class="t-green">$</span> teatime attach dev
<span class="t-amber">~/teatime</span> <span class="t-green">❯</span> cargo test --workspace
   <span class="t-mint">Compiling</span> teatimed v0.1.0
     <span class="t-mint">Running</span> integration suite...
<span class="t-dim">[Press Ctrl-] — detached. Shell keeps running.]</span>

<span class="t-green">$</span> teatime attach dev
<span class="t-teal">✓ restored live snapshot + 10,000-line scrollback</span>
<span class="t-green">test result: ok.</span> 42 passed; 0 failed`,
      rightHtml: `<span class="t-green">$</span> teatime list --json
{
  <span class="t-mint">"sessions"</span>: [
    {
      <span class="t-mint">"name"</span>: <span class="t-amber">"dev"</span>,
      <span class="t-mint">"pid"</span>: <span class="t-teal">4182</span>,
      <span class="t-mint">"windows"</span>: <span class="t-teal">1</span>,
      <span class="t-mint">"panes"</span>: <span class="t-teal">2</span>,
      <span class="t-mint">"clients"</span>: <span class="t-teal">1</span>
    }
  ]
}
<span class="t-green">$</span> teatime pane split dev 1 right
<span class="t-dim">split pane 1 -&gt; pane 2 (balanced)</span>`,
    },
    remote: {
      status: "tailscale://alice@lab.ts.net · synced",
      activeSidebar: "tail",
      leftTitle: "pane 1 · tail-lab/prod · remote zsh",
      rightTitle: "pane 2 · remote deployment",
      leftHtml: `<span class="t-green">$</span> teatime remote add tail-lab tailscale://alice@lab.ts.net
<span class="t-mint">added remote</span> tail-lab

<span class="t-green">$</span> teatime remote test tail-lab
<span class="t-green">✓</span> Tailscale SSH verified · protocol v1 · daemon alive

<span class="t-green">$</span> teatime attach tail-lab/prod
<span class="t-amber">alice@lab</span> <span class="t-green">❯</span> journalctl -fu api.service
<span class="t-dim">[wifi dropped for 14s — reconnecting with jitter...]</span>
<span class="t-teal">✓ reconnected · fresh snapshot synced seamlessly</span>
<span class="t-mint">Dec 15 18:42:11</span> api[902]: listening on :8080`,
      rightHtml: `<span class="t-green">$</span> teatime remote install lab --yes --enable-service
<span class="t-dim">streaming linux-x86_64 binary over SSH...</span>
<span class="t-green">✓</span> sha256 verified on remote host
<span class="t-green">✓</span> atomic install -&gt; ~/.local/bin/teatime
<span class="t-green">✓</span> systemd user service enabled

<span class="t-green">$</span> teatime server tailscale status
  node:      <span class="t-mint">lab.example.ts.net</span>
  ssh:       <span class="t-green">enabled</span>
  socket:    <span class="t-dim">/run/user/1000/teatime/control.sock</span>`,
    },
    config: {
      status: "init.lua · hot-reload active",
      activeSidebar: "build",
      leftTitle: "pane 1 · ~/.config/teatime/init.lua",
      rightTitle: "pane 2 · migration & agent skills",
      leftHtml: `<span class="t-dim">-- Hot-reloaded Lua configuration</span>
<span class="t-violet">local</span> teatime = <span class="t-mint">require</span>(<span class="t-amber">"teatime"</span>)

teatime.<span class="t-teal">appearance</span>({
  mode = <span class="t-amber">"dark"</span>,
  dark_theme = <span class="t-amber">"Juniper"</span>,
  surface = <span class="t-amber">"glass"</span>,
})

teatime.<span class="t-teal">bind</span>(<span class="t-amber">"prefix + |"</span>, <span class="t-amber">"pane.split"</span>, {
  direction = <span class="t-amber">"right"</span>,
})
teatime.<span class="t-teal">bind</span>(<span class="t-amber">"ctrl+shift+b"</span>, <span class="t-amber">"client.sidebar.toggle"</span>)`,
      rightHtml: `<span class="t-green">$</span> teatime config migrate ghostty --dry-run
<span class="t-mint">theme:</span>      Juniper -&gt; imported palette (16 ANSI)
<span class="t-mint">font:</span>       JetBrains Mono 13pt
<span class="t-mint">bindings:</span>   14 mapped · 0 conflicts

<span class="t-green">$</span> teatime skill setup
<span class="t-green">✓</span> installed Codex workflow skills
<span class="t-dim">  session control · remote setup · config migration</span>

<span class="t-green">$</span> teatime session layout dev --json
<span class="t-teal">{"session":"dev","windows":1,"panes":2}</span>`,
    },
  };

  // Fallback embedded install.sh text in case page is opened directly via file://
  const FALLBACK_INSTALL_SH = `#!/bin/sh
# Teatime installer for Linux (x86_64 and aarch64)
# Full source at ./install.sh (https://raw.githubusercontent.com/nkoster/teatime/main/www/install.sh)
#
# 1. Detects Linux architecture (x86_64 or aarch64)
# 2. Downloads teatime-linux-<arch>.tar.gz from GitHub Releases (nkoster/teatime)
# 3. Atomically installs teatime and teatimed into ~/.local/bin (or --prefix)
# 4. Installs Linux desktop launcher and icon into ~/.local/share (unless --no-desktop)
# 5. Verifies installation with 'teatime --version'
#
# Options:
#   --version TAG   Install a specific release tag (e.g. v0.1.0)
#   --prefix DIR    Custom install prefix (default: ~/.local)
#   --no-desktop    Skip desktop launcher & icon
#   --dry-run       Preview URL and install paths without downloading`;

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
    logoEngine = new window.TeatimeAsciiLogo(canvas, { theme: "obsidian" });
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

  // ---------- Theme Switcher (Juniper / Obsidian / Ember / Porcelain) ----------
  const themeBtns = document.querySelectorAll("[data-set-theme]");
  const themeLabel = document.getElementById("ascii-theme-label");

  function applyTheme(name) {
    document.documentElement.setAttribute("data-theme", name);
    themeBtns.forEach((btn) => {
      btn.setAttribute("aria-pressed", String(btn.dataset.setTheme === name));
    });
    if (themeLabel) themeLabel.textContent = `theme: ${name}`;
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
    const savedTheme = localStorage.getItem("teatime-www-theme");
    if (savedTheme && ["juniper", "obsidian", "ember", "porcelain"].includes(savedTheme)) {
      applyTheme(savedTheme);
    }
  } catch (_) {}

  // ---------- Hero Install Tabs ----------
  let activeHeroTab = "curl";
  const heroTabs = document.querySelectorAll("[data-install-tab]");
  const heroCmdDisplay = document.getElementById("hero-cmd-display");
  const heroCmdNote = document.getElementById("hero-cmd-note");
  const heroCopyBtn = document.getElementById("hero-copy-btn");

  heroTabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      const key = tab.dataset.installTab;
      if (!HERO_TABS[key]) return;
      activeHeroTab = key;
      heroTabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
      if (heroCmdDisplay) heroCmdDisplay.innerHTML = HERO_TABS[key].html;
      if (heroCmdNote) heroCmdNote.textContent = HERO_TABS[key].note;
    });
  });

  if (heroCopyBtn) {
    heroCopyBtn.addEventListener("click", () => {
      copyText(HERO_TABS[activeHeroTab].raw, heroCopyBtn);
    });
  }

  // ---------- Individual Copy Buttons ----------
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

  archBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      const arch = btn.dataset.arch;
      const debArch = arch === "aarch64" ? "arm64" : "amd64";
      archBtns.forEach((b) => b.setAttribute("aria-pressed", String(b === btn)));

      const tarCmd = `curl -fLO https://github.com/nkoster/teatime/releases/latest/download/teatime-linux-${arch}.tar.gz`;
      const debCmd = `curl -fLO https://github.com/nkoster/teatime/releases/download/v0.1.0/teatime_0.1.0_${debArch}.deb && sudo apt install ./teatime_0.1.0_${debArch}.deb`;

      if (tarballBadge) tarballBadge.textContent = `linux-${arch}`;
      if (tarballPre) tarballPre.innerHTML = `<span class="cmd-prompt">$</span>${tarCmd}`;
      if (tarballCopy) tarballCopy.setAttribute("data-copy-text", tarCmd);

      if (debBadge) debBadge.textContent = debArch;
      if (debPre) debPre.innerHTML = `<span class="cmd-prompt">$</span>${debCmd}`;
      if (debCopy) debCopy.setAttribute("data-copy-text", debCmd);
    });
  });

  // ---------- Interactive Terminal Scenarios ----------
  const scenarioBtns = document.querySelectorAll("[data-scenario]");
  const mockStatus = document.getElementById("mock-status-text");
  const leftTitle = document.getElementById("pane-left-title");
  const rightTitle = document.getElementById("pane-right-title");
  const leftBody = document.getElementById("pane-left-body");
  const rightBody = document.getElementById("pane-right-body");
  const sideItems = document.querySelectorAll("[data-side]");

  function renderScenario(key) {
    const s = SCENARIOS[key];
    if (!s) return;
    scenarioBtns.forEach((b) => b.setAttribute("aria-selected", String(b.dataset.scenario === key)));
    if (mockStatus) mockStatus.textContent = s.status;
    if (leftTitle) leftTitle.textContent = s.leftTitle;
    if (rightTitle) rightTitle.textContent = s.rightTitle;
    if (leftBody) leftBody.innerHTML = s.leftHtml;
    if (rightBody) rightBody.innerHTML = s.rightHtml;
    sideItems.forEach((item) => {
      item.classList.toggle("active", item.dataset.side === s.activeSidebar);
    });
  }

  scenarioBtns.forEach((btn) => {
    btn.addEventListener("click", () => renderScenario(btn.dataset.scenario));
  });
  renderScenario("persist");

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
