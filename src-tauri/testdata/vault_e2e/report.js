// What landed on this page, as the page itself sees it, sent to the test's own
// server whenever it changes. {{PAGE}} is the page's name.
(function () {
  var last = "", first = {};
  function all(root, out) {
    root.querySelectorAll("*").forEach(function (n) {
      if (n.matches("input,select,[role=combobox],iframe")) out.push(n);
      if (n.shadowRoot) all(n.shadowRoot, out);
    });
    return out;
  }
  window.reportNow = function () {
    var v = {}, masks = [], rects = {};
    all(document, []).forEach(function (n, i) {
      var id = n.id || n.name || "field" + i;
      if (n.tagName !== "IFRAME") v[id] = n.value !== undefined && n.tagName !== "BUTTON" ? n.value : n.textContent.trim();
      if (getComputedStyle(n).webkitTextSecurity === "disc") masks.push(id);
      var r = n.getBoundingClientRect();
      rects[id] = [r.left, r.top, r.width, r.height];
    });
    var s = JSON.stringify({ values: v, masks: masks, rects: rects, extra: window.extra || null, sent: window.sent || 0 });
    if (s === last) return;
    last = s;
    // Reports travel side by side and can overtake each other: the newest counts.
    s = JSON.stringify({ at: performance.timeOrigin + performance.now() }).slice(0, -1) + "," + s.slice(1);
    var x = new XMLHttpRequest();
    x.open("POST", "/report?page={{PAGE}}");
    x.send(s);
  };
  document.addEventListener("submit", function (e) { if (!window.sends) e.preventDefault(); window.sent = (window.sent || 0) + 1; }, true);
  addEventListener("load", window.reportNow);
  // Back from the browser's own cache: say it all again.
  addEventListener("pageshow", function (e) { if (e.persisted) { last = ""; window.reportNow(); } });
  setInterval(window.reportNow, 60);
})();
