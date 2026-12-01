/* Consent Mode v2 + Google Tag Manager. GTM loads only after the visitor accepts. */
(function () {
  var GTM_ID = 'GTM-N6SD2WP9';
  if (!GTM_ID) return;

  var KEY = 'mudahlg_consent';
  window.dataLayer = window.dataLayer || [];
  function gtag() { window.dataLayer.push(arguments); }
  gtag('consent', 'default', {
    ad_storage: 'denied', ad_user_data: 'denied',
    ad_personalization: 'denied', analytics_storage: 'denied'
  });

  function read() { try { return localStorage.getItem(KEY); } catch (e) { return null; } }
  function save(v) { try { localStorage.setItem(KEY, v); } catch (e) {} }

  var loaded = false;
  function loadGtm() {
    // The banner only describes analytics, so only analytics is granted.
    gtag('consent', 'update', { analytics_storage: 'granted' });
    if (loaded) return;
    loaded = true;
    window.dataLayer.push({ 'gtm.start': Date.now(), event: 'gtm.js' });
    var s = document.createElement('script');
    s.async = true;
    s.src = 'https://www.googletagmanager.com/gtm.js?id=' + GTM_ID;
    document.head.appendChild(s);
  }

  function clearGaCookies() {
    document.cookie.split(';').forEach(function (c) {
      var name = c.split('=')[0].trim();
      if (name.indexOf('_ga') !== 0) return;
      ['', '; domain=' + location.hostname, '; domain=.' + location.hostname.replace(/^www\./, '')]
        .forEach(function (d) { document.cookie = name + '=; Max-Age=0; path=/' + d; });
    });
  }

  function choose(v) {
    var before = read();
    save(v);
    var box = document.getElementById('consent-box');
    if (box) box.remove();
    if (v === 'granted') return loadGtm();
    gtag('consent', 'update', { analytics_storage: 'denied' });
    clearGaCookies();
    if (before === 'granted') location.reload();
  }

  function banner() {
    if (document.getElementById('consent-box')) return;
    var box = document.createElement('div');
    box.id = 'consent-box';
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-label', 'Persetujuan kuki');
    box.style.cssText = 'position:fixed;left:12px;right:12px;bottom:12px;max-width:520px;margin:0 auto;z-index:1000;background:#fff;color:#1A1A1A;border:1px solid #E2E2E6;border-radius:14px;box-shadow:0 6px 28px rgba(0,0,0,.18);padding:16px;font:13px/1.6 Inter,sans-serif';
    box.innerHTML = '<p style="margin:0 0 12px">Kami ingin menggunakan kuki Google Analytics untuk memahami penggunaan laman web ini. <a href="/privacy-policy" style="color:#A50034">Dasar Privasi</a></p><div style="display:flex;gap:8px"></div>';
    [['Tolak', 'denied'], ['Terima', 'granted']].forEach(function (b) {
      var btn = document.createElement('button');
      btn.type = 'button';
      btn.textContent = b[0];
      btn.style.cssText = 'flex:1;padding:10px;border-radius:10px;border:1.5px solid #1A1A1A;background:#fff;color:#1A1A1A;font:600 13px Inter,sans-serif;cursor:pointer';
      btn.onclick = function () { choose(b[1]); };
      box.lastChild.appendChild(btn);
    });
    document.body.appendChild(box);
  }

  function start() {
    // Footer link so the choice can be changed or withdrawn.
    var links = document.querySelector('.footer-links') || document.querySelector('footer');
    if (links) {
      var a = document.createElement('a');
      a.href = '#';
      a.textContent = 'Tetapan Kuki';
      a.onclick = function (e) { e.preventDefault(); banner(); };
      links.appendChild(a);
    }
    if (!read()) banner();
  }

  if (read() === 'granted') loadGtm();
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start);
  else start();
})();
