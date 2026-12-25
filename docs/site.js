(function () {
  'use strict';

  /* Progressive enhancement flag so mobile nav degrades cleanly without JS */
  document.documentElement.classList.add('js-enabled');

  /* Shared polite live region for screen-reader copy feedback */
  function getStatusRegion() {
    var el = document.getElementById('copy-status');
    if (!el) {
      el = document.createElement('div');
      el.id = 'copy-status';
      el.className = 'sr-only';
      el.setAttribute('aria-live', 'polite');
      el.setAttribute('aria-atomic', 'true');
      document.body.appendChild(el);
    }
    return el;
  }

  function announce(msg) {
    var region = getStatusRegion();
    region.textContent = '';
    setTimeout(function () {
      region.textContent = msg;
    }, 20);
  }

  function copyText(text) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
      return navigator.clipboard.writeText(text).catch(function () {
        return fallbackCopy(text);
      });
    }
    return fallbackCopy(text);
  }

  function fallbackCopy(text) {
    return new Promise(function (resolve, reject) {
      try {
        var ta = document.createElement('textarea');
        ta.value = text;
        ta.setAttribute('readonly', '');
        ta.style.position = 'fixed';
        ta.style.top = '-9999px';
        ta.style.opacity = '0';
        document.body.appendChild(ta);
        ta.select();
        var ok = document.execCommand('copy');
        document.body.removeChild(ta);
        if (ok) resolve();
        else reject(new Error('execCommand failed'));
      } catch (err) {
        reject(err);
      }
    });
  }

  function resetCopyButton(btn) {
    if (!btn) return;
    clearTimeout(btn._copyTimer);
    if (btn.dataset.origLabel) btn.textContent = btn.dataset.origLabel;
    btn.classList.remove('is-copied');
  }

  window.pdf4ragResetCopy = resetCopyButton;

  function wireCopyButton(btn, getTextFn) {
    if (btn.dataset.copyWired === 'true') return;
    btn.dataset.copyWired = 'true';
    btn.dataset.origLabel = btn.textContent;
    btn.addEventListener('click', function () {
      var text = getTextFn();
      if (!text) return;
      var orig = btn.dataset.origLabel || 'Copy';
      copyText(text).then(function () {
        btn.textContent = 'Copied';
        btn.classList.add('is-copied');
        announce('Copied to clipboard');
        clearTimeout(btn._copyTimer);
        btn._copyTimer = setTimeout(function () {
          btn.textContent = orig;
          btn.classList.remove('is-copied');
        }, 1600);
      }).catch(function () {
        btn.textContent = 'Copy failed';
        btn.classList.remove('is-copied');
        announce('Copy failed. Please select and copy manually.');
        clearTimeout(btn._copyTimer);
        btn._copyTimer = setTimeout(function () {
          btn.textContent = orig;
        }, 2000);
      });
    });
  }

  /* 1. Mobile navigation drawer */
  var toggle = document.querySelector('.nav-toggle');
  var drawer = document.getElementById('mobile-nav');
  if (toggle && drawer) {
    function setDrawer(open) {
      toggle.setAttribute('aria-expanded', open ? 'true' : 'false');
      toggle.setAttribute('aria-label', open ? 'Close navigation menu' : 'Open navigation menu');
      drawer.hidden = !open;
    }

    toggle.addEventListener('click', function () {
      var isOpen = toggle.getAttribute('aria-expanded') === 'true';
      setDrawer(!isOpen);
    });

    drawer.querySelectorAll('a').forEach(function (link) {
      link.addEventListener('click', function () {
        setDrawer(false);
      });
    });

    document.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && toggle.getAttribute('aria-expanded') === 'true') {
        setDrawer(false);
        toggle.focus();
      }
    });

    document.addEventListener('click', function (e) {
      if (
        toggle.getAttribute('aria-expanded') === 'true' &&
        !drawer.contains(e.target) &&
        !toggle.contains(e.target)
      ) {
        setDrawer(false);
      }
    });
  }

  /* 2. Existing explicit copy buttons (homepage + hero install pill) */
  document.querySelectorAll('.copy-btn[data-copy], .copy-btn[data-copy-text]').forEach(function (btn) {
    wireCopyButton(btn, function () {
      var literal = btn.getAttribute('data-copy-text');
      if (literal) return literal;
      var target = document.getElementById(btn.getAttribute('data-copy'));
      return target ? target.innerText : '';
    });
  });

  /* 3. Auto-inject Copy buttons on subpage .code-win blocks */
  document.querySelectorAll('.code-win').forEach(function (win) {
    var bar = win.querySelector('.code-bar');
    var code = win.querySelector('pre code');
    if (!bar || !code || bar.querySelector('.copy-btn')) return;

    var btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'copy-btn';
    btn.textContent = 'Copy';
    btn.setAttribute('aria-label', 'Copy code snippet');

    var spans = bar.querySelectorAll(':scope > span');
    if (spans.length >= 2) {
      var meta = spans[spans.length - 1];
      var actions = document.createElement('span');
      actions.className = 'code-bar-actions';
      bar.insertBefore(actions, meta);
      actions.appendChild(meta);
      actions.appendChild(btn);
    } else {
      bar.appendChild(btn);
    }

    wireCopyButton(btn, function () {
      return code.innerText;
    });
  });

  /* 4. Single-pass non-destructive syntax highlighter (no stashed placeholders) */
  function escapeHtml(s) {
    return s
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;');
  }

  var LANG_PATTERNS = {
    python: /(#.*$)|("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|\b(import|from|as|with|open|for|in|if|else|return|def|class|True|False|None|print)\b/g,
    rust: /(\/\/.*$)|("(?:\\.|[^"\\])*")|\b(use|fn|let|mut|pub|struct|enum|impl|match|if|else|return|Ok|Err|Result|Some|None)\b/g,
    shell: /(#.*$)|("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|\b(pip|uv|uvx|cargo|git|cd|python|python3|pdf4rag|install|add|clone)\b/g,
    json: /("(?:\\.|[^"\\])*")|\b(true|false|null)\b/g
  };

  function highlightLine(line, lang) {
    var re = LANG_PATTERNS[lang];
    if (!re) return escapeHtml(line);
    re.lastIndex = 0;
    var out = '';
    var last = 0;
    var m;
    while ((m = re.exec(line)) !== null) {
      if (m.index > last) out += escapeHtml(line.slice(last, m.index));
      var tok = escapeHtml(m[0]);
      if (lang === 'json') {
        out += m[1] ? '<span class="tok-s">' + tok + '</span>' : '<span class="tok-k">' + tok + '</span>';
      } else if (m[1]) {
        out += '<span class="tok-c">' + tok + '</span>';
      } else if (m[2]) {
        out += '<span class="tok-s">' + tok + '</span>';
      } else {
        out += '<span class="tok-k">' + tok + '</span>';
      }
      last = re.lastIndex;
    }
    if (last < line.length) out += escapeHtml(line.slice(last));
    return out;
  }

  function detectLang(label) {
    var lower = (label || '').toLowerCase();
    if (lower.indexOf('shell') !== -1 || lower.indexOf('cli') !== -1 || lower.indexOf('bash') !== -1) return 'shell';
    if (lower.indexOf('json') !== -1) return 'json';
    if (lower.indexOf('rust') !== -1 || lower.indexOf('.rs') !== -1) return 'rust';
    if (lower.indexOf('python') !== -1 || lower.indexOf('.py') !== -1) return 'python';
    return '';
  }

  function highlightCodeElement(codeEl, lang) {
    if (!codeEl || !lang || !LANG_PATTERNS[lang]) return;
    var raw = codeEl.textContent || '';
    codeEl.innerHTML = raw.split('\n').map(function (l) {
      return highlightLine(l, lang);
    }).join('\n');
  }

  window.pdf4ragHighlight = highlightCodeElement;

  document.querySelectorAll('.code-win').forEach(function (win) {
    var code = win.querySelector('pre code');
    if (!code || code.querySelector('[class^="tok-"]')) return;
    var firstSpan = win.querySelector('.code-bar > span');
    var lang = detectLang(firstSpan ? firstSpan.textContent : '');
    if (lang) highlightCodeElement(code, lang);
  });

  /* 5. Optional manual Light/Dark theme toggle (persisted in localStorage) */
  (function initThemeToggle() {
    var root = document.documentElement;
    var saved = null;
    try { saved = localStorage.getItem('pdf4rag-theme'); } catch (_) {}
    if (saved === 'light' || saved === 'dark') {
      root.setAttribute('data-theme', saved);
    }

    function effectiveTheme() {
      var explicit = root.getAttribute('data-theme');
      if (explicit === 'light' || explicit === 'dark') return explicit;
      return window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
    }

    var footer = document.querySelector('footer.site-footer .foot-inner');
    if (!footer) return;
    var btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'theme-toggle';
    function syncLabel() {
      var cur = effectiveTheme();
      btn.textContent = cur === 'dark' ? 'Light theme' : 'Dark theme';
      btn.setAttribute('aria-label', 'Switch to ' + (cur === 'dark' ? 'light' : 'dark') + ' theme');
    }
    syncLabel();
    btn.addEventListener('click', function () {
      var next = effectiveTheme() === 'dark' ? 'light' : 'dark';
      root.setAttribute('data-theme', next);
      try { localStorage.setItem('pdf4rag-theme', next); } catch (_) {}
      syncLabel();
    });
    footer.appendChild(btn);
  })();
})();
