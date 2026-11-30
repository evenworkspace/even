// Shields page-world runtime: Even's own implementations of the most common
// uBlock Origin scriptlets (`##+js(name, args...)`), written to the same
// argument conventions so the public filter lists drive them unchanged.
//
// shields.rs splits this file on the `//@ name alias...` markers and injects
// only the sections a host's rules call (plus `_core`, and `_procedural` when
// the host has procedural cosmetic rules). Each scriptlet registers itself on
// `S` under its canonical name; aliases are resolved in Rust.
//
// Rules: plain ES5-ish code (no build step), never throw out of a scriptlet,
// and capture native functions at document start before page scripts run.

//@ _core
var S = {};
var noop = function () {};
var MAGIC = 'even-shields-' + Math.random().toString(36).slice(2);
var fnToString = Function.prototype.toString;
// Swallow the errors abort-on-* scriptlets throw, so they never reach the
// page's own error reporting or the console as noise.
window.addEventListener('error', function (e) {
  if (String(e && e.message).indexOf(MAGIC) !== -1) e.preventDefault();
}, true);
// uBO pattern: '' matches all, /re/flags is a regex, anything else a literal
// substring. A leading '!' negates.
function pat(s) {
  s = s == null ? '' : String(s);
  var neg = false;
  if (s.charAt(0) === '!') { neg = true; s = s.slice(1); }
  var re = null;
  var m = /^\/(.+)\/([gimsuy]*)$/.exec(s);
  if (m) {
    try { re = new RegExp(m[1], m[2].replace('g', '')); } catch (e) { re = /(?!)/; }
  } else if (s !== '') {
    re = new RegExp(s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  }
  return { test: function (v) { var r = re ? re.test(String(v)) : true; return neg ? !r : r; }, re: re };
}
function fnText(f) {
  try {
    if (typeof f === 'function') return fnToString.call(f);
    if (f && typeof f.handleEvent === 'function') return fnToString.call(f.handleEvent);
  } catch (e) {}
  return String(f);
}
function isObj(v) { return (typeof v === 'object' && v !== null) || typeof v === 'function'; }
// Call leaf(owner, prop) once the object holding the last segment of a dotted
// property chain exists, trapping intermediate properties that are not set yet.
function onChain(owner, chain, leaf) {
  var i = chain.indexOf('.');
  if (i === -1) { leaf(owner, chain); return; }
  var prop = chain.slice(0, i), rest = chain.slice(i + 1);
  var v;
  try { v = owner[prop]; } catch (e) { return; }
  if (isObj(v)) { onChain(v, rest, leaf); return; }
  var d = Object.getOwnPropertyDescriptor(owner, prop);
  if (d && (d.configurable === false || d.get)) return;
  var val = v;
  try {
    Object.defineProperty(owner, prop, {
      configurable: true, enumerable: true,
      get: function () { return val; },
      set: function (nv) { val = nv; if (isObj(nv)) onChain(nv, rest, leaf); }
    });
  } catch (e) {}
}
// Values accepted by set-constant / storage scriptlets.
var NOVAL = {};
function constVal(v) {
  v = v == null ? '' : String(v);
  switch (v) {
    case 'undefined': return undefined;
    case 'false': return false;
    case 'true': return true;
    case 'null': return null;
    case "''": case '': case 'emptyStr': return '';
    case 'noopFunc': return function () {};
    case 'trueFunc': return function () { return true; };
    case 'falseFunc': return function () { return false; };
    case 'throwFunc': return function () { throw new Error(MAGIC); };
    case 'noopCallbackFunc': return function () { return function () {}; };
    case 'emptyObj': case '{}': return {};
    case 'emptyArr': case '[]': return [];
    case 'NaN': return NaN;
    case 'Infinity': return Infinity;
    case '-Infinity': return -Infinity;
  }
  if (/^-?\d+(\.\d+)?$/.test(v)) return Number(v);
  if (/^'.*'$/.test(v) || /^".*"$/.test(v)) return v.slice(1, -1);
  if (v.indexOf('json:') === 0) { try { return JSON.parse(v.slice(5)); } catch (e) { return NOVAL; } }
  if (/^[\w-]+$/.test(v)) return v;
  return NOVAL;
}
function onReady(fn) {
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', fn, { once: true });
  else fn();
}
// Run fn now, on DOM ready, and (when keep) on every DOM change, throttled.
function watchDom(fn, keep) {
  try { fn(); } catch (e) {}
  onReady(function () { try { fn(); } catch (e) {} });
  if (!keep) return;
  var t = null;
  new MutationObserver(function () {
    if (t) return;
    t = setTimeout(function () { t = null; try { fn(); } catch (e) {} }, 50);
  }).observe(document, { childList: true, subtree: true, attributes: true });
}
// "url:/re/ method:POST" style matcher against a request description.
var PROPS = { url: 1, method: 1, headers: 1, body: 1, mode: 1, credentials: 1, cache: 1, redirect: 1, referrer: 1, referrerPolicy: 1, integrity: 1, keepalive: 1, priority: 1, responseType: 1 };
function propsMatcher(spec) {
  spec = spec == null ? '' : String(spec).trim();
  if (spec === '' || spec === '*') return function () { return true; };
  var tests = [];
  spec.split(/\s+/).forEach(function (tok) {
    var i = tok.indexOf(':'), k = 'url', v = tok;
    if (i > 0 && PROPS[tok.slice(0, i)]) { k = tok.slice(0, i); v = tok.slice(i + 1); }
    tests.push([k, pat(v)]);
  });
  return function (o) {
    for (var i = 0; i < tests.length; i++) {
      var v = o[tests[i][0]];
      if (!tests[i][1].test(v == null ? '' : v)) return false;
    }
    return true;
  };
}
function bodyText(b) {
  b = b == null ? '' : String(b);
  if (b === 'emptyObj' || b === '{}') return '{}';
  if (b === 'emptyArr' || b === '[]') return '[]';
  if (b === 'true' || b === 'false') return b;
  var m = /^length:(\d+)(?:-(\d+))?$/.exec(b);
  if (m) {
    var lo = +m[1], hi = m[2] ? +m[2] : lo, n = lo + Math.floor(Math.random() * (hi - lo + 1));
    return new Array(Math.min(n, 500000) + 1).join(' ');
  }
  return '';
}
function fakeWindow() {
  var w = { closed: false, opener: window, close: noop, focus: noop, blur: noop, postMessage: noop, addEventListener: noop, removeEventListener: noop, location: { href: '' } };
  w.document = { write: noop, writeln: noop, open: noop, close: noop, body: null };
  w.window = w;
  return w;
}
// Object path walk: "a.b.c", with "[]" and "*" meaning every item/key.
function pathEach(obj, segs, i, fn) {
  if (!isObj(obj)) return;
  var k = segs[i], last = i === segs.length - 1;
  if (k === '[]' || k === '*') {
    var ks = Object.keys(obj);
    for (var j = 0; j < ks.length; j++) { if (last) fn(obj, ks[j]); else pathEach(obj[ks[j]], segs, i + 1, fn); }
    return;
  }
  if (!(k in obj)) return;
  if (last) fn(obj, k); else pathEach(obj[k], segs, i + 1, fn);
}
function pathsFrom(s) { return String(s || '').split(/\s+/).filter(Boolean).map(function (p) { return p.split('.'); }); }
function hasPath(obj, segs) { var f = false; pathEach(obj, segs, 0, function () { f = true; }); return f; }
// Prune `remove` paths from obj when every `need` path is present. True if pruned.
function pruneObj(obj, remove, need) {
  if (!isObj(obj) || !remove.length) return false;
  for (var i = 0; i < need.length; i++) if (!hasPath(obj, need[i])) return false;
  var hit = false;
  remove.forEach(function (segs) { pathEach(obj, segs, 0, function (o, k) { try { delete o[k]; hit = true; } catch (e) {} }); });
  return hit;
}
function proxyApply(owner, name, fn) {
  var orig = owner && owner[name];
  if (typeof orig !== 'function') return;
  try { owner[name] = new Proxy(orig, { apply: fn }); } catch (e) {}
}

//@ set-constant set trusted-set-constant trusted-set
S['set-constant'] = function (chain, raw) {
  if (!chain) return;
  var val = constVal(raw);
  if (val === NOVAL) return;
  onChain(window, chain, function (owner, prop) {
    var d = Object.getOwnPropertyDescriptor(owner, prop);
    if (d && d.configurable === false) { try { owner[prop] = val; } catch (e) {} return; }
    try {
      Object.defineProperty(owner, prop, {
        configurable: true, enumerable: d ? d.enumerable : true,
        get: function () { return val; }, set: noop
      });
    } catch (e) {}
  });
};

//@ abort-on-property-read aopr
S['abort-on-property-read'] = function (chain) {
  if (!chain) return;
  onChain(window, chain, function (owner, prop) {
    try {
      Object.defineProperty(owner, prop, {
        configurable: true,
        get: function () { throw new ReferenceError(MAGIC); }, set: noop
      });
    } catch (e) {}
  });
};

//@ abort-on-property-write aopw
S['abort-on-property-write'] = function (chain) {
  if (!chain) return;
  onChain(window, chain, function (owner, prop) {
    try { delete owner[prop]; } catch (e) {}
    try {
      Object.defineProperty(owner, prop, {
        configurable: true,
        set: function () { throw new ReferenceError(MAGIC); }
      });
    } catch (e) {}
  });
};

//@ abort-current-script acs abort-current-inline-script acis
S['abort-current-script'] = function (chain, needle, context) {
  if (!chain) return;
  var reN = pat(needle), reC = pat(context), me = document.currentScript;
  function check() {
    var s = document.currentScript;
    if (!s || s === me || !(s instanceof HTMLScriptElement)) return;
    if (context && !reC.test(s.src)) return;
    var text = s.textContent;
    if (!text.trim() && /^data:/.test(s.src)) {
      try { var c = s.src.slice(s.src.indexOf(',') + 1); text = /;base64,/.test(s.src.slice(0, s.src.indexOf(',') + 1)) ? atob(c) : decodeURIComponent(c); } catch (e) {}
    }
    if (reN.test(text)) throw new ReferenceError(MAGIC);
  }
  onChain(window, chain, function (owner, prop) {
    var d = Object.getOwnPropertyDescriptor(owner, prop);
    if (d && d.configurable === false) return;
    var val = d && !d.get ? d.value : undefined, g = d && d.get, st = d && d.set;
    try {
      Object.defineProperty(owner, prop, {
        configurable: true,
        get: function () { check(); return g ? g.call(this) : val; },
        set: function (v) { check(); if (st) st.call(this, v); else val = v; }
      });
    } catch (e) {}
  });
};

//@ abort-on-stack-trace aost
S['abort-on-stack-trace'] = function (chain, needle) {
  if (!chain) return;
  var re = pat(needle), here = location.href.split('#')[0];
  function check() {
    var lines = String(new Error().stack || '').split('\n');
    var out = [];
    for (var i = 0; i < lines.length; i++) {
      var l = lines[i];
      out.push(l.indexOf(here) !== -1 ? 'inlineScript' : l);
    }
    if (re.test(out.join('\n'))) throw new ReferenceError(MAGIC);
  }
  onChain(window, chain, function (owner, prop) {
    var d = Object.getOwnPropertyDescriptor(owner, prop);
    if (d && d.configurable === false) return;
    var val = d && !d.get ? d.value : undefined, g = d && d.get, st = d && d.set;
    try {
      Object.defineProperty(owner, prop, {
        configurable: true,
        get: function () { check(); return g ? g.call(this) : val; },
        set: function (v) { check(); if (st) st.call(this, v); else val = v; }
      });
    } catch (e) {}
  });
};

//@ prevent-window-open nowoif no-window-open-if window.open-defuser
S['prevent-window-open'] = function (needle) {
  var re = pat(needle);
  proxyApply(window, 'open', function (t, self, a) {
    if (!re.test(a.length ? String(a[0]) : '')) return Reflect.apply(t, self, a);
    return fakeWindow();
  });
};

//@ prevent-setTimeout no-setTimeout-if nostif setTimeout-defuser
function delayTest(spec) {
  spec = spec == null ? '' : String(spec);
  if (!spec) return function () { return true; };
  var neg = spec.charAt(0) === '!';
  if (neg) spec = spec.slice(1);
  var m, f;
  if ((m = /^(\d+)-(\d+)$/.exec(spec))) { var a = +m[1], b = +m[2]; f = function (d) { return d >= a && d <= b; }; }
  else if (spec.charAt(0) === '>') { var x = +spec.slice(1); f = function (d) { return d > x; }; }
  else if (spec.charAt(0) === '<') { var y = +spec.slice(1); f = function (d) { return d < y; }; }
  else { var n = +spec; f = function (d) { return d === n; }; }
  return function (d) { var r = f(Number(d) || 0); return neg ? !r : r; };
}
function defuseTimer(name, needle, delay) {
  var re = pat(needle), dt = delayTest(delay);
  proxyApply(window, name, function (t, self, a) {
    if (re.test(fnText(a[0])) && dt(a[1])) a[0] = noop;
    return Reflect.apply(t, self, a);
  });
}
S['prevent-setTimeout'] = function (needle, delay) { defuseTimer('setTimeout', needle, delay); };

//@ prevent-setInterval no-setInterval-if nosiif setInterval-defuser
S['prevent-setInterval'] = function (needle, delay) {
  var re = pat(needle);
  var dt = function () { return true; };
  if (delay) {
    var n = Number(String(delay).replace(/^!/, '')), neg = String(delay).charAt(0) === '!';
    dt = function (d) { var r = (Number(d) || 0) === n; return neg ? !r : r; };
  }
  proxyApply(window, 'setInterval', function (t, self, a) {
    if (re.test(fnText(a[0])) && dt(a[1])) a[0] = noop;
    return Reflect.apply(t, self, a);
  });
};

//@ prevent-requestAnimationFrame no-requestAnimationFrame-if norafif
S['prevent-requestAnimationFrame'] = function (needle) {
  var re = pat(needle);
  proxyApply(window, 'requestAnimationFrame', function (t, self, a) {
    if (re.test(fnText(a[0]))) a[0] = noop;
    return Reflect.apply(t, self, a);
  });
};

//@ adjust-setTimeout nano-setTimeout-booster nano-stb
function boostTimer(name, needle, delay, boost) {
  var re = pat(needle);
  var d = delay === '*' ? null : (parseInt(delay, 10) || 1000);
  var b = parseFloat(boost);
  if (!isFinite(b)) b = 0.05;
  b = Math.min(50, Math.max(0.001, b));
  proxyApply(window, name, function (t, self, a) {
    if ((d === null || Number(a[1]) === d) && re.test(fnText(a[0]))) a[1] = (Number(a[1]) || 0) * b;
    return Reflect.apply(t, self, a);
  });
}
S['adjust-setTimeout'] = function (needle, delay, boost) { boostTimer('setTimeout', needle, delay, boost); };

//@ adjust-setInterval nano-setInterval-booster nano-sib
S['adjust-setInterval'] = function (needle, delay, boost) {
  var re = pat(needle);
  var d = delay === '*' ? null : (parseInt(delay, 10) || 1000);
  var b = parseFloat(boost);
  if (!isFinite(b)) b = 0.05;
  b = Math.min(50, Math.max(0.001, b));
  proxyApply(window, 'setInterval', function (t, self, a) {
    if ((d === null || Number(a[1]) === d) && re.test(fnText(a[0]))) a[1] = (Number(a[1]) || 0) * b;
    return Reflect.apply(t, self, a);
  });
};

//@ prevent-addEventListener addEventListener-defuser aeld
S['prevent-addEventListener'] = function (type, needle) {
  if (!type && !needle) return;
  var rt = pat(type), rn = pat(needle);
  proxyApply(EventTarget.prototype, 'addEventListener', function (t, self, a) {
    if (rt.test(String(a[0])) && rn.test(fnText(a[1]))) return;
    return Reflect.apply(t, self, a);
  });
};

//@ remove-node-text rmnt trusted-replace-node-text trusted-rpnt replace-node-text rpnt
function editNodeText(nodeName, needle, repl, replace) {
  if (!nodeName) return;
  var nn = String(nodeName).toUpperCase(), re = pat(needle);
  var rx = re.re ? new RegExp(re.re.source, re.re.flags.indexOf('g') === -1 ? re.re.flags + 'g' : re.re.flags) : null;
  function handle(n) {
    if (n.nodeName !== nn) return;
    var t = n.textContent;
    if (!re.test(t)) return;
    if (!replace) { n.textContent = ''; return; }
    n.textContent = rx ? t.replace(rx, repl) : t.split(String(needle)).join(repl);
  }
  var walk = function (root) {
    if (nn === '#TEXT') {
      var w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      var x; while ((x = w.nextNode())) handle(x);
    } else if (root.querySelectorAll) {
      var l = root.querySelectorAll(nn.toLowerCase());
      for (var i = 0; i < l.length; i++) handle(l[i]);
    }
  };
  try { walk(document); } catch (e) {}
  new MutationObserver(function (recs) {
    for (var i = 0; i < recs.length; i++) {
      var a = recs[i].addedNodes;
      for (var j = 0; j < a.length; j++) {
        handle(a[j]);
        if (a[j].nodeType === 1 && a[j].firstChild) try { walk(a[j]); } catch (e) {}
      }
    }
  }).observe(document, { childList: true, subtree: true });
}
S['remove-node-text'] = function (nodeName, needle) { editNodeText(nodeName, needle, '', false); };
S['trusted-replace-node-text'] = function (nodeName, needle, repl) { editNodeText(nodeName, needle, repl == null ? '' : String(repl), true); };

//@ prevent-fetch no-fetch-if
S['prevent-fetch'] = function (props, body, rtype) {
  var m = propsMatcher(props);
  proxyApply(window, 'fetch', function (t, self, a) {
    var o = {};
    try {
      var r = a[0];
      if (r instanceof Request) { o.url = r.url; o.method = r.method; } else o.url = String(r);
      var init = a[1];
      if (init && typeof init === 'object') for (var k in init) o[k] = init[k];
    } catch (e) {}
    if (!m(o)) return Reflect.apply(t, self, a);
    var resp = new Response(bodyText(body), { status: 200, statusText: 'OK' });
    try {
      Object.defineProperty(resp, 'url', { value: o.url || '' });
      if (rtype) Object.defineProperty(resp, 'type', { value: rtype });
    } catch (e) {}
    return Promise.resolve(resp);
  });
};

//@ prevent-xhr no-xhr-if
S['prevent-xhr'] = function (props, body) {
  var m = propsMatcher(props), X = XMLHttpRequest.prototype, hit = new WeakMap();
  var open = X.open, send = X.send;
  X.open = function (method, url) {
    var o = { method: String(method), url: String(url) };
    if (m(o)) hit.set(this, o); else hit.delete(this);
    return open.apply(this, arguments);
  };
  X.send = function () {
    var o = hit.get(this);
    if (!o) return send.apply(this, arguments);
    var xhr = this, txt = bodyText(body), rt = xhr.responseType, resp = txt;
    if (rt === 'json') { try { resp = txt ? JSON.parse(txt) : null; } catch (e) { resp = null; } }
    else if (rt === 'arraybuffer') resp = new ArrayBuffer(0);
    else if (rt === 'blob') resp = new Blob([]);
    else if (rt === 'document') resp = null;
    var def = function (k, v) { try { Object.defineProperty(xhr, k, { value: v, configurable: true }); } catch (e) {} };
    def('readyState', 4); def('status', 200); def('statusText', 'OK');
    def('response', resp); def('responseText', typeof resp === 'string' ? resp : ''); def('responseURL', o.url);
    setTimeout(function () {
      ['readystatechange', 'load', 'loadend'].forEach(function (ev) { try { xhr.dispatchEvent(new Event(ev)); } catch (e) {} });
    }, 1);
  };
};

//@ noeval-if prevent-eval-if
S['noeval-if'] = function (needle) {
  var re = pat(needle);
  proxyApply(window, 'eval', function (t, self, a) {
    if (re.test(String(a[0]))) return;
    return Reflect.apply(t, self, a);
  });
};

//@ noeval noeval-silent silent-noeval
S['noeval'] = function () { proxyApply(window, 'eval', function () {}); };

//@ json-prune
S['json-prune'] = function (remove, need) {
  var rm = pathsFrom(remove), nd = pathsFrom(need);
  if (!rm.length) return;
  proxyApply(JSON, 'parse', function (t, self, a) {
    var r = Reflect.apply(t, self, a);
    pruneObj(r, rm, nd);
    return r;
  });
  proxyApply(Response.prototype, 'json', function (t, self, a) {
    return Reflect.apply(t, self, a).then(function (r) { pruneObj(r, rm, nd); return r; });
  });
};

//@ json-prune-fetch-response
S['json-prune-fetch-response'] = function (remove, need, props) {
  var rm = pathsFrom(remove), nd = pathsFrom(need), m = propsMatcher(props);
  if (!rm.length) return;
  proxyApply(window, 'fetch', function (t, self, a) {
    var p = Reflect.apply(t, self, a);
    var o = {};
    try { o.url = a[0] instanceof Request ? a[0].url : String(a[0]); if (a[1] && a[1].method) o.method = a[1].method; } catch (e) {}
    if (!m(o)) return p;
    return p.then(function (resp) {
      return resp.clone().json().then(function (j) {
        if (!pruneObj(j, rm, nd)) return resp;
        var out = new Response(JSON.stringify(j), { status: resp.status, statusText: resp.statusText, headers: resp.headers });
        try { Object.defineProperty(out, 'url', { value: resp.url }); } catch (e) {}
        return out;
      }).catch(function () { return resp; });
    });
  });
};

//@ json-prune-xhr-response
S['json-prune-xhr-response'] = function (remove, need, props) {
  var rm = pathsFrom(remove), nd = pathsFrom(need), m = propsMatcher(props);
  if (!rm.length) return;
  var X = XMLHttpRequest.prototype, open = X.open, hit = new WeakMap(), cache = new WeakMap();
  X.open = function (method, url) {
    if (m({ method: String(method), url: String(url) })) hit.set(this, 1); else hit.delete(this);
    return open.apply(this, arguments);
  };
  ['response', 'responseText'].forEach(function (k) {
    var d = Object.getOwnPropertyDescriptor(X, k);
    if (!d || !d.get) return;
    Object.defineProperty(X, k, {
      configurable: true, enumerable: d.enumerable,
      get: function () {
        var v = d.get.call(this);
        if (!hit.has(this) || this.readyState !== 4) return v;
        if (cache.has(this)) { var c = cache.get(this); return k === 'responseText' || typeof v === 'string' ? JSON.stringify(c) : c; }
        var o = v;
        try { if (typeof v === 'string') o = JSON.parse(v); } catch (e) { return v; }
        if (!pruneObj(o, rm, nd)) return v;
        cache.set(this, o);
        return typeof v === 'string' ? JSON.stringify(o) : o;
      }
    });
  });
};

//@ remove-attr ra
S['remove-attr'] = function (attrs, sel, behavior) {
  var list = String(attrs || '').split(/\s*\|\s*/).filter(Boolean);
  if (!list.length) return;
  var q = sel || list.map(function (a) { return '[' + a + ']'; }).join(',');
  watchDom(function () {
    var els = document.querySelectorAll(q);
    for (var i = 0; i < els.length; i++) for (var j = 0; j < list.length; j++) els[i].removeAttribute(list[j]);
  }, /stay/.test(behavior || ''));
};

//@ remove-class rc
S['remove-class'] = function (classes, sel, behavior) {
  var list = String(classes || '').split(/\s*\|\s*/).filter(Boolean);
  if (!list.length) return;
  var q = sel || list.map(function (c) { return '.' + c; }).join(',');
  watchDom(function () {
    var els = document.querySelectorAll(q);
    for (var i = 0; i < els.length; i++) for (var j = 0; j < list.length; j++) els[i].classList.remove(list[j]);
  }, /stay/.test(behavior || ''));
};

//@ set-attr
S['set-attr'] = function (sel, attr, value) {
  if (!sel || !attr || /^on/i.test(attr)) return;
  value = value == null ? '' : String(value);
  var copy = /^\[.+\]$/.test(value) ? value.slice(1, -1) : null;
  if (!copy && !/^(\d+|true|false|)$/.test(value)) return;
  watchDom(function () {
    var els = document.querySelectorAll(sel);
    for (var i = 0; i < els.length; i++) {
      var v = copy ? els[i].getAttribute(copy) : value;
      if (v != null && els[i].getAttribute(attr) !== v) els[i].setAttribute(attr, v);
    }
  }, true);
};

//@ nowebrtc
S['nowebrtc'] = function () {
  ['RTCPeerConnection', 'webkitRTCPeerConnection'].forEach(function (k) {
    if (typeof window[k] !== 'function') return;
    var Fake = function () {
      var p = function () { return Promise.resolve(); };
      return { close: noop, createDataChannel: noop, createOffer: p, createAnswer: p, setLocalDescription: p, setRemoteDescription: p, addIceCandidate: p, addEventListener: noop, removeEventListener: noop, addTrack: noop, getSenders: function () { return []; } };
    };
    Fake.prototype = window[k].prototype;
    try { window[k] = Fake; } catch (e) {}
  });
};

//@ set-cookie trusted-set-cookie set-cookie-reload trusted-set-cookie-reload
var SAFE_COOKIE = /^(accept|accepted|reject|rejected|allow|allowed|disallow|deny|denied|ok|yes|no|true|false|on|off|n|y|checked|unchecked|dismiss|dismissed|hide|hidden|essential|nonessential|necessary|required|\d{1,5}|)$/i;
function cookieValue(v, trusted) {
  v = v == null ? '' : String(v);
  if (v === 'emptyStr') return '';
  if (trusted) {
    if (v === '$now$') return String(Date.now());
    if (v === '$currentDate$') return new Date().toUTCString();
    if (v === '$currentISODate$') return new Date().toISOString();
    return v;
  }
  return SAFE_COOKIE.test(v) ? v : null;
}
function hasCookie(name) {
  return document.cookie.split(/;\s*/).some(function (c) { return c.split('=')[0] === name; });
}
S['set-cookie'] = function (name, value, path) {
  if (!name || hasCookie(name)) return;
  var v = cookieValue(value, false);
  if (v === null) return;
  path = path === 'none' ? '' : '; path=' + (path || '/');
  try { document.cookie = encodeURIComponent(name) + '=' + encodeURIComponent(v) + path; } catch (e) {}
};
S['trusted-set-cookie'] = function (name, value, offset, path) {
  if (!name) return;
  var v = cookieValue(value, true), exp = '';
  var secs = parseInt(offset, 10);
  if (secs > 0) exp = '; expires=' + new Date(Date.now() + secs * 1000).toUTCString();
  else if (offset === '1day') exp = '; expires=' + new Date(Date.now() + 864e5).toUTCString();
  else if (offset === '1year') exp = '; expires=' + new Date(Date.now() + 31536e6).toUTCString();
  path = path === 'none' ? '' : '; path=' + (path || '/');
  try { document.cookie = name + '=' + v + exp + path; } catch (e) {}
};

//@ remove-cookie cookie-remover
S['remove-cookie'] = function (needle) {
  var re = pat(needle);
  function run() {
    var host = location.hostname.split('.'), doms = [''];
    for (var i = 0; i < host.length - 1; i++) doms.push('; domain=.' + host.slice(i).join('.'));
    document.cookie.split(/;\s*/).forEach(function (c) {
      var n = c.split('=')[0];
      if (!n || !re.test(n)) return;
      doms.forEach(function (d) {
        ['; path=/', ''].forEach(function (p) {
          try { document.cookie = n + '=; expires=Thu, 01 Jan 1970 00:00:00 GMT' + p + d; } catch (e) {}
        });
      });
    });
  }
  run();
  window.addEventListener('beforeunload', run);
  document.addEventListener('visibilitychange', run);
};

//@ set-local-storage-item set-session-storage-item trusted-set-local-storage-item trusted-set-session-storage-item
var SAFE_STORAGE = /^(undefined|false|true|null|emptyObj|emptyArr|emptyStr|''|\{\}|\[\]|yes|no|on|off|accept|accepted|reject|rejected|ok|\$remove\$|-?\d{1,6})$/;
function setStorage(kind, key, value, trusted) {
  if (!key) return;
  var st;
  try { st = window[kind]; } catch (e) { return; }
  if (!st) return;
  value = value == null ? '' : String(value);
  try {
    if (value === '$remove$' || value === 'undefined') {
      var re = pat(key);
      if (re.re) { for (var i = st.length - 1; i >= 0; i--) { var k = st.key(i); if (re.test(k)) st.removeItem(k); } }
      else st.removeItem(key);
      return;
    }
    if (!trusted && !SAFE_STORAGE.test(value)) return;
    var v = value === 'emptyObj' ? '{}' : value === 'emptyArr' ? '[]' : (value === 'emptyStr' || value === "''") ? '' : value;
    if (trusted) {
      if (v === '$now$') v = String(Date.now());
      else if (v === '$currentDate$') v = new Date().toUTCString();
      else if (v === '$currentISODate$') v = new Date().toISOString();
    }
    st.setItem(key, v);
  } catch (e) {}
}
S['set-local-storage-item'] = function (k, v) { setStorage('localStorage', k, v, false); };
S['set-session-storage-item'] = function (k, v) { setStorage('sessionStorage', k, v, false); };
S['trusted-set-local-storage-item'] = function (k, v) { setStorage('localStorage', k, v, true); };
S['trusted-set-session-storage-item'] = function (k, v) { setStorage('sessionStorage', k, v, true); };

//@ trusted-click-element
S['trusted-click-element'] = function (sels, extra, delay) {
  if (!sels) return;
  var list = String(sels).split(/\s*,\s*/).filter(Boolean);
  if (extra) {
    var ok = String(extra).split(/\s*,\s*/).every(function (tok) {
      var neg = tok.charAt(0) === '!'; if (neg) tok = tok.slice(1);
      var m = /^(cookie|localStorage):(.+)$/.exec(tok), r = true;
      if (m) {
        var re = pat(m[2]);
        if (m[1] === 'cookie') r = document.cookie.split(/;\s*/).some(function (c) { return re.test(c.split('=')[0]); });
        else { r = false; try { for (var i = 0; i < localStorage.length; i++) if (re.test(localStorage.key(i))) r = true; } catch (e) {} }
      }
      return neg ? !r : r;
    });
    if (!ok) return;
  }
  var d = parseInt(delay, 10);
  if (!(d >= 0)) d = 0;
  var t0 = Date.now(), timer = null, mo;
  function find(sel) {
    var parts = sel.split(/\s*>>>\s*/), root = document, el = null;
    for (var i = 0; i < parts.length; i++) {
      el = root.querySelector(parts[i]);
      if (!el) return null;
      if (i < parts.length - 1) { root = el.shadowRoot; if (!root) return null; }
    }
    return el;
  }
  function step() {
    timer = null;
    while (list.length) {
      var el;
      try { el = find(list[0]); } catch (e) { list = []; break; }
      if (!el) break;
      list.shift();
      try { el.click(); } catch (e) {}
      if (d && list.length) { timer = setTimeout(step, d); return; }
    }
    if (!list.length || Date.now() - t0 > 10000) { if (mo) mo.disconnect(); }
  }
  onReady(function () {
    mo = new MutationObserver(function () { if (!timer) timer = setTimeout(step, 20); });
    mo.observe(document, { childList: true, subtree: true, attributes: true });
    timer = setTimeout(step, d || 1);
    setTimeout(function () { mo.disconnect(); }, 10000);
  });
};

//@ href-sanitizer urlskip
S['href-sanitizer'] = function (sel, source) {
  if (!sel) return;
  source = source || 'text';
  function valid(u) { try { var x = new URL(u, location.href); return /^https?:$/.test(x.protocol) ? x.href : null; } catch (e) { return null; } }
  watchDom(function () {
    var els = document.querySelectorAll(sel);
    for (var i = 0; i < els.length; i++) {
      var a = els[i], v = null;
      if (source === 'text') v = a.textContent.trim();
      else if (/^\[.+\]$/.test(source)) v = a.getAttribute(source.slice(1, -1));
      else if (source.charAt(0) === '?') { try { v = new URL(a.href).searchParams.get(source.slice(1)); } catch (e) {} }
      v = v && valid(v);
      if (v && a.getAttribute('href') !== v) a.setAttribute('href', v);
    }
  }, true);
};

//@ window.name-defuser
S['window.name-defuser'] = function () { if (window === window.top) window.name = ''; };

//@ alert-buster
S['alert-buster'] = function () { window.alert = noop; };

//@ _procedural
// Procedural cosmetic tasks from shields.rs: [base, ops, action]. ops are
// ["has-text", pattern] | ["upward", n|selector] | ["spath", css]; action is
// "hide" | "remove" | ["style", css] | ["remove-attr", p] | ["remove-class", p].
function procedural(tasks) {
  var css = [], dyn = [];
  tasks.forEach(function (t) {
    if (!t[1].length && Array.isArray(t[2]) && t[2][0] === 'style') css.push(t[0] + '{' + t[2][1] + '}');
    else dyn.push(t);
  });
  if (css.length) {
    var st = document.createElement('style');
    st.textContent = css.join('\n');
    (document.head || document.documentElement).appendChild(st);
  }
  if (!dyn.length) return;
  function uniq(a) { var o = []; a.forEach(function (n) { if (n && o.indexOf(n) === -1) o.push(n); }); return o; }
  function select(t) {
    var nodes = Array.prototype.slice.call(document.querySelectorAll(t[0]));
    t[1].forEach(function (op) {
      if (op[0] === 'has-text') {
        var re = pat(op[1]);
        nodes = nodes.filter(function (n) { return re.test(n.textContent); });
      } else if (op[0] === 'upward') {
        var k = parseInt(op[1], 10);
        nodes = uniq(nodes.map(function (n) {
          if (k > 0) { for (var i = 0; i < k && n; i++) n = n.parentElement; return n; }
          return n.parentElement && n.parentElement.closest(op[1]);
        }));
      } else if (op[0] === 'spath') {
        var out = [];
        var q = /^\s*[>+~]/.test(op[1]) ? ':scope ' + op[1].trim() : ':scope ' + op[1];
        nodes.forEach(function (n) { out = out.concat(Array.prototype.slice.call(n.querySelectorAll(q))); });
        nodes = uniq(out);
      }
    });
    return nodes;
  }
  function act(n, a) {
    if (a === 'hide') n.style.setProperty('display', 'none', 'important');
    else if (a === 'remove') n.remove();
    else if (a[0] === 'style') n.style.cssText += ';' + a[1];
    else if (a[0] === 'remove-attr' || a[0] === 'remove-class') {
      var re = pat(a[1]);
      if (a[0] === 'remove-attr') Array.prototype.slice.call(n.attributes).forEach(function (x) { if (re.test(x.name)) n.removeAttribute(x.name); });
      else Array.prototype.slice.call(n.classList).forEach(function (c) { if (re.test(c)) n.classList.remove(c); });
    }
  }
  function run() {
    dyn.forEach(function (t) {
      try { select(t).forEach(function (n) { act(n, t[2]); }); } catch (e) {}
    });
  }
  var timer = null, last = 0;
  function schedule() {
    if (timer) return;
    var wait = Math.max(0, 200 - (Date.now() - last));
    timer = setTimeout(function () { timer = null; last = Date.now(); run(); }, wait);
  }
  onReady(run);
  new MutationObserver(schedule).observe(document, { childList: true, subtree: true });
}
