(function() {
  'use strict';

  var THEME    = FXTEMAJS9;
  var GIST_URL = FXURLJS9;
  var SLUG     = FXSLUGJS9;
  var FILES    = FXFILESJS9;

  var COLORS = {
    zine: {
      bg:      '#121212',
      card:    '#1a1a1a',
      border:  '#2e2e2e',
      text:    '#e0e0e0',
      muted:   '#888',
      yellow:  '#f5e642',
      codeBg:  '#0d0d0d',
      tabBg:   '#1e1e1e',
      tabAct:  '#2a2a2a',
      fontMono: 'monospace',
    },
    acad: {
      bg:      '#f6f6f0',
      card:    '#ffffff',
      border:  '#d4d0c8',
      text:    '#222',
      muted:   '#666',
      yellow:  '#8b6914',
      codeBg:  '#f0f0ea',
      tabBg:   '#e8e8e0',
      tabAct:  '#ffffff',
      fontMono: 'monospace',
    }
  };

  var C = COLORS[THEME] || COLORS.zine;

  function esc(s) {
    return String(s)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function buildStyles() {
    return [
      '.fuxico-gist-embed{font-family:system-ui,sans-serif;background:' + C.bg + ';color:' + C.text + ';border:1px solid ' + C.border + ';border-radius:8px;overflow:hidden;margin:1em 0;font-size:14px;}',
      '.fuxico-gist-embed .fg-header{background:' + C.card + ';border-bottom:1px solid ' + C.border + ';padding:10px 14px;display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px;}',
      '.fuxico-gist-embed .fg-title{font-weight:700;color:' + C.yellow + ';}',
      '.fuxico-gist-embed .fg-link{font-size:0.8em;color:' + C.muted + ';text-decoration:none;}',
      '.fuxico-gist-embed .fg-link:hover{color:' + C.yellow + ';}',
      '.fuxico-gist-embed .fg-tabs{display:flex;overflow-x:auto;background:' + C.tabBg + ';border-bottom:1px solid ' + C.border + ';}',
      '.fuxico-gist-embed .fg-tab{padding:7px 14px;cursor:pointer;border:none;background:transparent;color:' + C.muted + ';font-size:0.85em;white-space:nowrap;border-bottom:2px solid transparent;}',
      '.fuxico-gist-embed .fg-tab.active{background:' + C.tabAct + ';color:' + C.yellow + ';border-bottom-color:' + C.yellow + ';}',
      '.fuxico-gist-embed .fg-pane{display:none;}',
      '.fuxico-gist-embed .fg-pane.active{display:block;}',
      '.fuxico-gist-embed .fg-meta{padding:6px 14px;font-size:0.78em;color:' + C.muted + ';background:' + C.card + ';border-bottom:1px solid ' + C.border + ';}',
      '.fuxico-gist-embed pre{margin:0;padding:14px;overflow-x:auto;background:' + C.codeBg + ';}',
      '.fuxico-gist-embed code{font-family:' + C.fontMono + ';font-size:0.85em;line-height:1.6;color:' + C.text + ';}',
      '.fuxico-gist-embed .fg-footer{padding:8px 14px;font-size:0.75em;color:' + C.muted + ';background:' + C.card + ';border-top:1px solid ' + C.border + ';text-align:center;}',
      '.fuxico-gist-embed .fg-footer a{color:' + C.yellow + ';text-decoration:none;}',
    ].join('');
  }

  function buildTabs() {
    if (FILES.length <= 1) return '';
    return FILES.map(function(f, i) {
      var active = i === 0 ? ' active' : '';
      return '<button class="fg-tab' + active + '" onclick="(function(btn,id){' +
        'var w=btn.closest(\'.fuxico-gist-embed\');' +
        'w.querySelectorAll(\'.fg-tab\').forEach(function(t){t.classList.remove(\'active\')});' +
        'w.querySelectorAll(\'.fg-pane\').forEach(function(p){p.classList.remove(\'active\')});' +
        'btn.classList.add(\'active\');var p=w.querySelector(\'#\'+id);if(p)p.classList.add(\'active\');' +
        '})(this,\'fg-pane-' + i + '\')">' + esc(f.name) + '</button>';
    }).join('');
  }

  function buildPanes() {
    return FILES.map(function(f, i) {
      var active = i === 0 ? ' active' : '';
      var meta   = f.lines + ' linhas · ' + (f.size / 1024).toFixed(1) + ' KB';
      return '<div class="fg-pane' + active + '" id="fg-pane-' + i + '">' +
        '<div class="fg-meta">' + esc(f.name) + ' — ' + meta + '</div>' +
        '<pre><code>' + esc(f.content) + '</code></pre>' +
        '</div>';
    }).join('');
  }

  function buildHTML(uid) {
    var title  = FILES.length === 1 ? FILES[0].name : SLUG;
    var tabsHtml = FILES.length > 1 ? '<div class="fg-tabs">' + buildTabs() + '</div>' : '';
    return '<style>' + buildStyles() + '</style>' +
      '<div class="fuxico-gist-embed" id="' + uid + '">' +
        '<div class="fg-header">' +
          '<span class="fg-title">⚡ ' + esc(title) + '</span>' +
          (GIST_URL ? '<a class="fg-link" href="' + esc(GIST_URL) + '" target="_blank" rel="noopener">Ver no Fuxico ↗</a>' : '') +
        '</div>' +
        tabsHtml +
        buildPanes() +
        '<div class="fg-footer">Embed via <a href="https://2lp.in" target="_blank" rel="noopener">Fuxico</a></div>' +
      '</div>';
  }

  function inject() {
    var script = document.currentScript;
    if (!script) return;
    var uid = 'fuxico-embed-' + Math.random().toString(36).slice(2, 9);
    var container = document.createElement('div');
    container.innerHTML = buildHTML(uid);
    script.parentNode.insertBefore(container, script.nextSibling);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', inject);
  } else {
    inject();
  }
})();