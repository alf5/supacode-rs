// Thin xterm.js management layer exposed on `window.SupaTerm`.
// Keyed by PTY surface id so the Leptos/wasm side can stay simple: it only
// passes ids + strings across the boundary, never JS objects.
(function () {
  const terms = {}; // id -> { term, fit }

  function create(id, el) {
    if (terms[id]) {
      // Re-attach an existing terminal to a (possibly new) DOM node.
      try { terms[id].term.open(el); fit(id); } catch (e) {}
      return dims(id);
    }
    const term = new window.Terminal({
      fontFamily: "JetBrains Mono, Menlo, Consolas, monospace",
      fontSize: 13,
      cursorBlink: true,
      allowProposedApi: true,
      scrollback: 10000,
      theme: {
        background: "#0d1117",
        foreground: "#e6edf3",
        cursor: "#2f81f7",
        selectionBackground: "#264f78",
      },
    });
    // The addon-fit UMD bundle exposes the class as `window.FitAddon.FitAddon`
    // (an object namespace), not `window.FitAddon` directly. Tolerate both.
    const FitAddonCtor =
      (window.FitAddon && window.FitAddon.FitAddon) || window.FitAddon;
    const fitAddon = new FitAddonCtor();
    term.loadAddon(fitAddon);
    term.open(el);
    try { fitAddon.fit(); } catch (e) {}
    terms[id] = { term, fit: fitAddon };
    return dims(id);
  }

  function dims(id) {
    const t = terms[id];
    return t ? { cols: t.term.cols, rows: t.term.rows } : null;
  }

  // cb receives the user's typed/pasted string; the wasm side forwards it to the PTY.
  function onData(id, cb) {
    const t = terms[id];
    if (t) t.term.onData(cb);
  }

  function write(id, data) {
    const t = terms[id];
    if (t) t.term.write(data);
  }

  // PTY output arrives base64-encoded (raw bytes) so multibyte UTF-8 sequences
  // split across reads aren't corrupted; xterm decodes the Uint8Array itself.
  function writeBytes(id, b64) {
    const t = terms[id];
    if (!t) return;
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    t.term.write(bytes);
  }

  function fit(id) {
    const t = terms[id];
    if (t) {
      try { t.fit.fit(); } catch (e) {}
      return dims(id);
    }
    return null;
  }

  function focus(id) {
    const t = terms[id];
    if (t) t.term.focus();
  }

  function clear(id) {
    const t = terms[id];
    if (t) t.term.clear();
  }

  function dispose(id) {
    const t = terms[id];
    if (t) {
      try { t.term.dispose(); } catch (e) {}
      delete terms[id];
    }
  }

  function exists(id) {
    return !!terms[id];
  }

  window.SupaTerm = { create, onData, write, writeBytes, fit, focus, clear, dispose, exists, dims };
})();
