// Assistant Vault: the in-page half (see src/vault/fill.rs).
//
// Runs in EVERY frame of a browser tab, inside Even's own isolated script
// world ("EvenVault"). Page scripts cannot see this world's globals, cannot
// redefine its built-ins, and cannot call into it. Even calls in frame by
// frame, and only through `__evenVaultApi.run(op, args)`.
//
// What it does:
// - doc: this document's random id and origin, and whether the browser went
//   back or forward to it (it then puts old field values back). Every call from Even names the
//   document it was meant for; another document does nothing.
// - scan: which fillable fields this frame has (kinds only, never values), the
//   ancestor origins (location.ancestorOrigins), and, in the top frame, short
//   "total" texts for the approval prompt. For a card also whether the number
//   field has an expiry or security code of its own (`whole`), and whether
//   two fields could be the one (`unclear`: then none is reported).
// - fill: put values into visible, enabled fields of the right kind, check
//   that each one kept its value, and say what is filled and what is still
//   empty. Sensitive fields are masked (-webkit-text-security) before the
//   value goes in, so no screenshot shows them.
// - remask: reapply masks (before an agent screenshot).
// - type: what browser_type does. It says whether it typed, never what a field
//   holds.
// - pick*: guided filling. The user clicks a box; Even fills that box only.
//
// How Even reaches it: on macOS the engine calls into each frame and the
// script only reports that its frame exists ("hi"/"bye"; the origin of each
// report comes from WebKit, never from here). On Windows the engine calls in
// through the DevTools protocol. On Linux a frame cannot be called from
// outside, so the script asks for work and answers it (PULL, at the end).
(function () {
  "use strict";
  // Windows puts the script in again when it is not sure it is there. Own
  // properties only: a page element with this id must not count.
  if (Object.prototype.hasOwnProperty.call(window, "__evenVaultApi")) return;
  var PULL = false; // fill.rs turns this on for Linux
  var rnd = new Uint8Array(12);
  crypto.getRandomValues(rnd);
  var DOC = Array.prototype.map.call(rnd, function (b) { return ("0" + b.toString(16)).slice(-2); }).join("");
  // The document's real origin ("null" in a sandbox), not its address.
  var ORIGIN = String(self.origin);
  var isTop = window === window.top;
  var filled = []; // { ref: WeakRef<Element>, kind }
  var secretDigits = []; // digit strings of filled secrets, for remask()

  function post(op) {
    if (PULL) return;
    try {
      window.webkit.messageHandlers.evenVault.postMessage(JSON.stringify({ op: op, doc: DOC, main: isTop }));
    } catch (e) {}
  }
  // A hidden tab's timers run once a second, so short waits go by messages.
  var chan = new MessageChannel(), waiters = [];
  chan.port1.onmessage = function () { var w = waiters.shift(); if (w) w(); };
  function tick() { return new Promise(function (r) { waiters.push(r); chan.port2.postMessage(0); }); }
  async function sleep(ms) {
    if (ms > 60) return new Promise(function (r) { setTimeout(r, ms); });
    var end = performance.now() + ms;
    do { await tick(); } while (performance.now() < end);
  }
  function digits(s) { return String(s).replace(/\D/g, ""); }

  // ------------------------------------------------------------ signals

  var AC = {
    "cc-number": "number", "cc-csc": "csc", "cc-exp": "exp", "cc-exp-month": "expMonth", "cc-exp-year": "expYear",
    "cc-name": "name", "postal-code": "postal", "address-line1": "address1", "street-address": "address1",
    "address-line2": "address2", "address-level2": "city", "address-level1": "region", "country": "country",
    "country-name": "country", "email": "email", "tel": "phone", "tel-national": "phone", "given-name": "givenName",
    "family-name": "familyName", "name": "fullName", "one-time-code": "otp"
  };
  var SKIP_TYPES = ["hidden", "submit", "button", "checkbox", "radio", "file", "image", "reset", "range", "color",
    "date", "datetime-local", "time", "week", "month", "search"];
  var CARD = ["number", "csc", "exp", "expMonth", "expYear", "name"];

  // One spelling for every accent, width and letter case.
  function fold(s) {
    return String(s || "").normalize("NFKD").replace(/[̀-ًͯ-ْ]/g, "").normalize("NFC").toLowerCase();
  }
  // "cardNumber", "card_number", "card-number1" and "CardNumber" all become
  // "card number".
  function words(s) {
    s = String(s || "").replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/([A-Z])([A-Z][a-z])/g, "$1 $2");
    return fold(s).replace(/[^\p{L}\p{N}]+/gu, " ").replace(/([a-z])(\d)/g, "$1 $2").replace(/(\d)([a-z])/g, "$1 $2").trim();
  }
  function clip(s, n) { return String(s || "").replace(/\s+/g, " ").trim().slice(0, n); }

  var FILLABLE = "input,select,textarea,[role=combobox],[aria-haspopup=listbox]";

  function byIds(el, attr) {
    var ids = (el.getAttribute(attr) || "").split(/\s+/).filter(Boolean).slice(0, 4), root = el.getRootNode(), out = [];
    ids.forEach(function (id) {
      var t = root.getElementById ? root.getElementById(id) : null;
      if (t) out.push(clip(t.textContent, 80));
    });
    return out.join(" ");
  }
  // Text just before a field that has no label of its own: the nearest wrapper
  // that holds this field only.
  function nearbyText(el) {
    var n = el;
    for (var up = 0; n && up < 4; up++) {
      var p = n.previousSibling, t = "";
      while (p && !t) {
        if (p.nodeType === 3) t = clip(p.nodeValue, 80);
        else if (p.nodeType === 1) {
          if (p.matches(FILLABLE) || p.querySelector(FILLABLE)) return "";
          if (!/^(SCRIPT|STYLE|TEMPLATE)$/.test(p.tagName)) t = clip(p.textContent, 81);
        }
        p = p.previousSibling;
      }
      if (t) return t.length <= 80 ? t : "";
      n = n.parentElement;
      if (n && /^(FORM|BODY|FIELDSET|TABLE)$/.test(n.tagName)) return "";
    }
    return "";
  }
  function groupText(el) {
    var f = el.closest("fieldset,[role=group]");
    if (!f) return "";
    var lg = f.querySelector("legend");
    return clip(f.getAttribute("aria-label") || byIds(f, "aria-labelledby") || (lg && lg.textContent), 80);
  }

  // A browser that goes back to a page puts old field values back, unless the
  // field says autocomplete="off". A drop-down goes by its form instead. What
  // the page had written there is kept, because it says what the field is.
  // (A page can undo all this; Rust locks such a page as well, see mod.rs.)
  var acWas = new WeakMap();
  function ac(el) { return String((acWas.has(el) ? acWas.get(el).was : el.getAttribute("autocomplete")) || "").toLowerCase(); }
  function forget(el) {
    [el, el.tagName === "SELECT" ? el.form : null].forEach(function (n) {
      if (!n) return;
      var m = acWas.get(n);
      if (!m) acWas.set(n, m = { was: n.getAttribute("autocomplete"), left: 50 });
      if (n.getAttribute("autocomplete") === "off") return;
      // A page that insists gets its way in the end, rather than a fight.
      if (m.left-- <= 0) return;
      n.setAttribute("autocomplete", "off");
      try { acWatch.observe(n, { attributes: true, attributeFilter: ["autocomplete"] }); } catch (e) {}
    });
  }
  var acWatch = new MutationObserver(function (records) {
    records.forEach(function (r) {
      var n = r.target, m = acWas.get(n);
      if (m && n.getAttribute("autocomplete") !== "off" && m.left-- > 0) n.setAttribute("autocomplete", "off");
    });
  });

  // What a field says about itself. `own` is what the site's developers wrote
  // (name, id, data attributes), `label` what the user reads.
  function signals(el) {
    var own = [el.getAttribute("name"), el.id, el.getAttribute("formcontrolname"), el.getAttribute("ng-model"), el.getAttribute("v-model")];
    for (var i = 0; i < el.attributes.length && i < 60; i++) {
      var at = el.attributes[i];
      if (/^data-/.test(at.name) && at.name !== "data-even-vault" && at.value.length <= 60 && !/[/{]/.test(at.value)) own.push(at.value);
    }
    var lab = [];
    try { for (var j = 0; el.labels && j < el.labels.length && j < 3; j++) lab.push(clip(el.labels[j].textContent, 80)); } catch (e) {}
    lab.push(el.getAttribute("aria-label"), byIds(el, "aria-labelledby"), el.getAttribute("title"));
    var ph = clip(el.getAttribute("placeholder"), 80);
    var named = lab.filter(Boolean).join(" | ");
    if (!named) named = nearbyText(el);
    var hints = ac(el).split(/\s+/).filter(Boolean), acKind = null;
    for (var k = hints.length - 1; k >= 0; k--) if (Object.prototype.hasOwnProperty.call(AC, hints[k])) { acKind = AC[hints[k]]; break; }
    own = own.filter(Boolean).map(function (x) { return x.slice(0, 80); });
    var raw = fold(named + " | " + ph);
    return {
      ac: acKind,
      own: own.map(words).join(" | "),
      label: words(named) + " | " + words(ph),
      // Help text and the group's title support a match, they never rule one out.
      extra: words(byIds(el, "aria-describedby")) + " | " + words(groupText(el)),
      raw: raw,
      ph: fold(ph),
      // As older versions read it, for the plain details (name, address, ...).
      all: fold(own.concat([ph, named]).join(" ")),
      max: el.maxLength > 0 ? el.maxLength : 0,
      numeric: /numeric|decimal/.test(el.getAttribute("inputmode") || "") || /^(tel|number)$/.test((el.type || "").toLowerCase())
        || /\\d|\[0-9\]/.test(el.getAttribute("pattern") || "")
    };
  }

  // Not a payment card, whatever else the field says.
  var NOT_CARD = new RegExp([
    "\\b(gift|egift|giftcard|geschenk\\w*|gutschein\\w*|regalo|cadeau\\w*|presente|zawadi|voucher|promo\\w*|coupon|discount|referral|store credit)\\b",
    "\\b(loyalty|reward\\w*|membership|member|frequent|miles|fidelite|fidelidad|fidelidade|fedelta|treue\\w*|kundenkarte\\w*|klantenkaart\\w*|spaarkaart\\w*|club (card|number)|points card)\\b",
    "\\b(iban|bic|swift|sort code|routing|bank account|bank|checking|savings|bankkonto|kontonummer|rekeningnummer)\\b",
    "\\b(phone|telephone|mobile|telefon\\w*|telefono|telefone|telefoon\\w*|simu|handy\\w*)\\b",
    "\\b(search|suche|buscar|busqueda|recherche\\w*|pesquisa\\w*|cerca|zoek\\w*|tafuta)\\b",
    "\\b(otp|one time|totp|2 ?fa|mfa|two factor|sms|captcha|password|passwort|passcode|username|login)\\b",
    "\\b(tracking|invoice|vat|tax|ssn|social security|passport|licen[cs]e|national id|id card|identity card|sim card|library|student|insurance|health card|medical|serial|booking|reservation|ticket)\\b",
    "هدية|هاتف|جوال|بحث|ولاء|ギフト|ポイント|電話|検索|会員|礼品|禮品|电话|手机|搜索|会员|會員|积分"
  ].join("|"));
  var ORDER_NO = /\b(order|bestell|pedido|commande|ordine) ?(number|no|nr|nummer|id)\b|注文番号|订单/;

  var NUMBER = new RegExp([
    "card ?(num(ber)?|no|nr|pan)\\b", "\\bcc ?(num(ber)?|no|nr)\\b", "kart(en|e) ?(nummer|nr|num)\\b", "kaart ?(nummer|nr)\\b",
    "\\b(num(ero)?|no? de) ?(de ?)?(la ?|tu ?|su ?)?tarjeta", "\\b(num(ero)?|no? de) ?(de ?)?(la ?|votre ?)?carte\\b",
    "\\b(num(ero)?|no? d[eo]) ?(do ?|de ?)?(seu ?)?cartao", "\\b(num(ero)?|no? (della|di)) ?(della ?|di ?)?(tua ?)?carta\\b",
    "\\b(nambari|namba) ya kadi", "رقم (ال)?بطاق[ةه]", "رقم الكارت", "カード番号", "卡号", "卡號", "卡片号码", "信用卡號碼"
  ].join("|"));
  var CARD_WORD = /\b(card|creditcard|debitcard|karte|kreditkarte|tarjeta|carte|cartao|carta|kaart|kadi)\b|بطاق|カード|卡/;
  var WEAK_OWN = /\b(account|acct|pan|card|cc|payment)\b/;

  var CSC = /\b(cvc|cvv|csc|cvn|cvd|cryptogramme)\b|\b\w*(cvc|cvv)\w*\b|\bcard (security|verification|validation)|\bcard ?code\b|karten ?pruf|\bpruf(nummer|ziffer|zahl)/;
  // Also what a one-time code can be called.
  var CSC_SOFT = /security ?(code|number)|card ?verification|codigo de seguridad|codigo de seguranca|code de securite|sicherheits ?code|codice di sicurezza|(beveiligings|veiligheids) ?code|msimbo wa usalama|(nambari|namba) ya usalama|رمز الامان|رمز الأمان|كود الأمان|セキュリティ ?コード|安全码|安全碼/;

  var EXP_TOKEN = /(^|[ |])(cc|card)?exp(iry|iration|ires|ire|ir)?(date|dt|month|mon|mm|m|year|yr|yyyy|yy|y)?(?=$|[ |])/;
  var EXP = new RegExp([
    "\\bvalid ?(thru|through|until|to)\\b", "\\bgood thru\\b", "\\bcaduc\\w*", "\\bvencimiento\\b", "\\bvence\\b", "\\bvalidite\\b", "\\bexpira\\w*",
    "\\bablauf\\w*", "\\bgultig\\w*", "\\bvalidade\\b", "\\bvencimento\\b", "\\bscadenza\\b", "\\bvalida fino\\b", "\\bverval\\w*", "\\bgeldig\\w*",
    "tarehe ya (kumalizika|mwisho|kuisha)", "muda wa kuisha", "انتهاء", "الصلاحية", "有効期限", "有效期", "到期"
  ].join("|"));
  var EXP_RAW = /\bmm?\s*[/\-.\s]\s*(yy|yyyy|aa|aaaa|jj|jjjj)\b|月\s*\/\s*年/;
  var NOT_EXP = /birth|\bdob\b|\bbday\b|nacimiento|naissance|geburt|nascimento|nascita|geboorte|kuzaliwa|ميلاد|生年|誕生|出生|experience|passport|licen[cs]e|\bvisa expir/;
  var MONTH = /\b(month|mon|mm|mo|mes|mois|monat|mese|maand|mwezi)\b|(exp\w*|cc|card)(month|mon|mm)\b|شهر|月/;
  var YEAR = /\b(year|yr|yy|yyyy|ano|aa|aaaa|annee|jahr|jj|jjjj|anno|jaar|mwaka)\b|(exp\w*|cc|card)(year|yr|yyyy|yy)\b|سنة|عام|年/;

  var HOLDER = new RegExp([
    "card ?holder", "name ?(as (shown|it appears|written) )?(on|of) ?(the |your )?card", "\\bcc ?name", "\\bholder ?name", "\\bcard ?name",
    "\\btitular\\b", "\\btitulaire\\b", "karten ?inhaber", "\\bnome (no|do|impresso no) cartao", "nombre (en|de|que aparece en) (la |tu )?tarjeta",
    "nom (sur|figurant sur) la carte", "name auf (der )?karte", "titolare", "intestatario", "nome sulla carta", "kaart ?houder", "naam op (de )?kaart",
    "mwenye kadi", "jina (lililo )?(kwenye|la) kadi", "حامل البطاقة", "الاسم على البطاقة", "カード名義", "名義人", "持卡人"
  ].join("|"));

  function monthOrYear(s) {
    var m = MONTH.test(s), y = YEAR.test(s);
    return m && !y ? "expMonth" : y && !m ? "expYear" : null;
  }

  // ------------------------------------------------------------ months, years

  var monthNames = null;
  function monthOf(text) {
    var t = fold(text).trim();
    var n = /^\(?(\d{1,2})\b/.exec(t) || /^(\d{1,2})\s*月/.exec(t);
    if (n) { n = parseInt(n[1], 10); return n >= 1 && n <= 12 && !/^\d{1,2}\s*[/.-]\s*\d/.test(t) ? n : 0; }
    if (!monthNames) {
      monthNames = {};
      ["en", "es", "fr", "de", "pt", "it", "nl", "sw", "ar", "ja", "zh"].forEach(function (loc) {
        ["long", "short"].forEach(function (style) {
          try {
            var f = new Intl.DateTimeFormat(loc, { month: style, timeZone: "UTC" });
            for (var i = 0; i < 12; i++) monthNames[fold(f.format(new Date(Date.UTC(2024, i, 15)))).replace(/\./g, "")] = i + 1;
          } catch (e) {}
        });
      });
    }
    var word = t.replace(/\./g, "").split(/[\s(/-]+/)[0];
    return Object.prototype.hasOwnProperty.call(monthNames, word) ? monthNames[word] : 0;
  }
  function yearOf(text) {
    var m = /(?:^|\D)(20\d\d)(?:\D|$)/.exec(text) || /^\D*(\d\d)\D*$/.exec(text);
    return m ? (m[1].length === 2 ? 2000 + parseInt(m[1], 10) : parseInt(m[1], 10)) : 0;
  }
  // Does this list hold the twelve months, or card years (never birth years)?
  function listKind(el) {
    if (el.tagName !== "SELECT") return null;
    var o = el.options, months = {}, years = 0, old = 0, now = new Date().getFullYear(), nm = 0;
    if (o.length < 5 || o.length > 60) return null;
    for (var i = 0; i < o.length; i++) {
      var mo = monthOf(o[i].text);
      if (mo && !months[mo]) { months[mo] = 1; nm++; }
      var y = yearOf(o[i].text);
      if (y >= now) years++; else if (y && y < now - 1) old++;
    }
    if (nm === 12 && o.length <= 14) return "expMonth";
    if (years >= 5 && old === 0) return "expYear";
    return null;
  }

  // ------------------------------------------------------------ which field is what

  // Secret kinds go only into plain text-like inputs (never a textarea, a
  // select, or anything that would echo them visibly elsewhere).
  function typeOk(el, kind) {
    var type = (el.type || "text").toLowerCase();
    if (kind === "number") return el.tagName === "INPUT" && ["text", "tel", "number", ""].indexOf(type) >= 0;
    if (kind === "csc" || kind === "otp") return el.tagName === "INPUT" && ["text", "tel", "number", "password", ""].indexOf(type) >= 0;
    return true;
  }

  // First look at one field: what its own text says, and how strongly.
  function score(el) {
    var s = signals(el), r = { el: el, s: s, n: 0, c: 0, e: 0, ek: null, holder: false, not: false };
    var type = (el.type || "text").toLowerCase(), input = el.tagName === "INPUT", custom = isCustom(el);
    var both = s.own + " | " + s.label;
    r.not = NOT_CARD.test(both) || ORDER_NO.test(s.label);
    if (r.not) return r;
    if (input && !custom) {
      if (s.ac === "number") r.n += 100;
      if (NUMBER.test(s.own)) r.n += 80;
      if (NUMBER.test(s.label)) r.n += 80;
      r.strong = r.n > 0;
      if (/(\d{4}|[0x#•*·_-]{4})[ -]+(\d{4}|[0x#•*·_-]{4})[ -]+(\d{4}|[0x#•*·_-]{4})/.test(s.ph)) r.n += 45;
      if (WEAK_OWN.test(s.own)) r.n += 25;
      if (CARD_WORD.test(s.label)) r.n += 15;
      if (NUMBER.test(s.extra)) r.n += 15;
      if (s.max >= 16 && s.max <= 23) r.n += 20;
      if (s.numeric) r.n += 10;
      // A short box cannot hold a whole card number (see splitNumber).
      if (s.max && s.max < 13) r.n = 0;

      if (s.ac === "csc") r.c += 100;
      if (CSC.test(both)) r.c += 80;
      else if (CSC_SOFT.test(s.own)) r.c += 55;
      else if (CSC_SOFT.test(s.label)) r.c += 45;
      if (r.c && s.max >= 3 && s.max <= 4) r.c += 20;
      if (s.max && (s.max < 3 || (s.max > 4 && r.c < 80))) r.c = 0;
    }
    if (!NOT_EXP.test(both + " | " + s.extra) && (el.tagName === "SELECT" || custom || (input && (type === "month" || SKIP_TYPES.indexOf(type) < 0)))) {
      if (s.ac === "exp" || s.ac === "expMonth" || s.ac === "expYear") { r.e = 100; r.ek = s.ac; }
      else {
        var mine = EXP_TOKEN.test(s.own) || EXP.test(s.own), said = EXP_TOKEN.test(s.label) || EXP.test(s.label) || EXP_RAW.test(s.raw);
        if (mine || said) r.e = 80;
        else if (EXP_TOKEN.test(s.extra) || EXP.test(s.extra)) r.e = 40;
        var part = monthOrYear(s.own) || monthOrYear(s.label), list = listKind(el);
        if (EXP_RAW.test(s.raw) && !monthOrYear(s.own) && el.tagName === "INPUT" && (!s.max || s.max > 4)) part = null;
        r.ek = list || part || "exp";
        if (!r.e && (list || part)) r.e = 30;
        else if (r.e === 40 && (list || part)) r.e = 60;
      }
      if (type === "month" && r.e) r.ek = "exp";
      if (s.max === 1 || (s.max === 3 && !part)) r.e = 0;
    }
    r.holder = input && (s.ac === "name" || (!r.n || !r.strong) && HOLDER.test(both));
    return r;
  }

  // A drop-down the site built itself.
  function isCustom(el) {
    if (el.tagName === "SELECT" || el.tagName === "TEXTAREA") return false;
    var role = el.getAttribute("role"), pop = el.getAttribute("aria-haspopup");
    if (el.tagName !== "INPUT") return role === "combobox" || pop === "listbox";
    return el.readOnly && (role === "combobox" || pop === "listbox");
  }

  // Every field of the page in reading order, through open shadow roots.
  function candidates() {
    var out = [], seen = 0;
    (function walk(root, depth) {
      var w = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT), n;
      while ((n = w.nextNode()) && seen < 30000 && out.length < 500) {
        seen++;
        if (n.matches(FILLABLE)) out.push(n);
        if (n.shadowRoot && depth < 12) walk(n.shadowRoot, depth + 1);
      }
    })(document, 0);
    return out;
  }

  // Four boxes of four digits, and the like. Only with text that says card
  // number, on one of the boxes or on the group.
  function splitNumber(list) {
    var shapes = ["4,4,4,4,3", "4,4,4,4", "4,6,5"];
    for (var i = 0; i < list.length; i++) {
      for (var q = 0; q < shapes.length; q++) {
        var want = shapes[q].split(","), run = list.slice(i, i + want.length);
        if (run.length < want.length) continue;
        var ok = run.every(function (r, j) {
          return r.el.tagName === "INPUT" && !r.not && r.c < 50 && r.e < 50 && r.s.max === +want[j] && typeOk(r.el, "number")
            && r.el.getRootNode() === run[0].el.getRootNode() && r.el.form === run[0].el.form;
        });
        if (!ok) continue;
        var p = run[0].el.parentElement;
        while (p && !p.contains(run[run.length - 1].el)) p = p.parentElement;
        var about = run.map(function (r) { return r.s.own + " | " + r.s.label + " | " + r.s.extra; }).join(" | ");
        if (p) about += " | " + words(p.getAttribute("aria-label")) + " | " + words(nearbyText(p)) + " | " + words(byIds(p, "aria-labelledby"));
        if (run.some(function (r) { return r.s.ac === "number"; }) || NUMBER.test(about)) {
          if (!NOT_CARD.test(about)) return run;
        }
      }
    }
    return null;
  }

  function near(list, i, test) {
    for (var d = 1; d <= 12; d++) {
      for (var sgn = -1; sgn <= 1; sgn += 2) {
        var o = list[i + sgn * d];
        if (o && test(o) && (!o.el.form || !list[i].el.form || o.el.form === list[i].el.form)) return true;
      }
    }
    return false;
  }

  // The card fields among `els`: [{ el, k, part }]. Scores first, then each
  // field once more with its neighbours in view.
  function cardFields(els) {
    var list = els.map(score), out = [];
    var split = splitNumber(list);
    var isNum = function (r) { return (split && split.indexOf(r) >= 0) || (r.strong && r.n >= 50); };
    list.forEach(function (r, i) {
      if (r.not) return;
      if (split && split.indexOf(r) >= 0) { out.push({ el: r.el, k: "number", part: split.indexOf(r), rank: 200, i: i }); return; }
      var nearCsc = near(list, i, function (o) { return o.c >= 80; });
      var n = r.n, c = r.c, e = r.e;
      if (n && nearCsc) n += 30;
      if (c && c < 80 && near(list, i, isNum)) c += 30;
      if (e && e < 80 && (nearCsc || near(list, i, isNum))) e += 30;
      var pattern = n - 45 >= 0 && /\d{4}|[0x#•*]{4}/.test(r.s.ph);
      // Weak signs alone are not enough: a security code must sit next to it.
      if (!r.strong && !pattern && !nearCsc) n = 0;
      if (!r.strong && pattern && !CARD_WORD.test(r.s.own + " " + r.s.label) && !nearCsc) n = 0;
      if (r.s.ac === "name" || (r.holder && n < 100 && c < 80)) { out.push({ el: r.el, k: "name", rank: 80, i: i }); return; }
      var top = Math.max(n, c, e);
      if (top < 50) return;
      var k = top === c ? "csc" : top === n ? "number" : r.ek;
      out.push({ el: r.el, k: k, rank: top, strong: !!r.strong, i: i });
    });
    // "Expiry date" over two small boxes: the first is the month.
    var pair = out.filter(function (x) { return x.k === "exp" && (x.el.tagName === "SELECT" || x.el.maxLength === 2); });
    if (pair.length === 2 && pair[1].i - pair[0].i === 1) { pair[0].k = "expMonth"; pair[1].k = "expYear"; }
    return out;
  }

  function plainKind(el, mode) {
    var tag = el.tagName, type = (el.type || "text").toLowerCase();
    if ((tag !== "INPUT" && tag !== "SELECT") || isCustom(el)) return null;
    if (mode === "login") {
      if (tag !== "INPUT") return null;
      var ac0 = ac(el);
      // Never a "choose a new password" field.
      if (type === "password") return /new-password|one-time-code/.test(ac0) ? null : "password";
      return type === "text" || type === "email" || type === "tel" ? "username" : null;
    }
    if (tag === "INPUT" && SKIP_TYPES.indexOf(type) >= 0) return null;
    var s = signals(el), a = s.all, w = s.own + " | " + s.label;
    if (mode === "totp") {
      if (s.ac === "otp") return "otp";
      if ((/one.?time|\botp\b|totp|2fa|mfa|two.?factor|verification.?code|auth(entication)?.?code|security.?code|\bpin\b|\bcode\b/.test(a)
            || /codigo de verificacion|code de verification|bestatigungscode|codigo de verificacao|codice di verifica|verificatiecode|msimbo wa uthibitisho|رمز التحقق|認証コード|確認コード|验证码|驗證碼/.test(w))
          && !/cvc|cvv|card|promo|coupon|zip|postal|gift|discount|referral|captcha|country/.test(a)) return "otp";
      return null;
    }
    if (type === "password") return null;
    if (s.ac && CARD.indexOf(s.ac) >= 0) return null;
    if (s.ac) return s.ac;
    if (HOLDER.test(w) || NUMBER.test(w) || /\b(search|username|login|captcha|coupon|promo|voucher)\b/.test(w)) return null;
    if (/\bzip\b|zip.?code|postal|postcode|\bplz\b|postleitzahl|\bcap\b|\bcep\b|郵便番号|邮编|الرمز البريدي/.test(a)) return "postal";
    if (/e.?mail|correo/.test(a) || type === "email") return "email";
    if (/address.?(line)?.?2|\bapt\b|suite|apartment/.test(a)) return "address2";
    if (/address|street|direccion|adresse|strasse|straße|endereco|indirizzo|\badres\b|anwani|العنوان|住所|地址/.test(a)) return "address1";
    if (/\bcity\b|\btown\b|locality|ciudad|\bville\b|\bstadt\b|\bcidade\b|\bcitta\b|\bstad\b|\bjiji\b|المدينة|市区町村|城市/.test(a)) return "city";
    if (/\bstate\b|province|region|county|provincia|bundesland|\bestado\b|都道府県|省份/.test(a)) return "region";
    if (/country|\bpais\b|\bpays\b|\bland\b|\bpaese\b|\bnchi\b|الدولة|国家/.test(a)) return "country";
    if (type === "tel" || /phone|mobile|\btel\b|telefon|\bsimu\b|هاتف|電話|电话/.test(a)) return "phone";
    if (/first.?name|given.?name|\bfname\b|\bnombre\b|prenom|vorname|\bnome\b|voornaam/.test(a) && !/apellido|cognome|sobrenome/.test(a)) return "givenName";
    if (/last.?name|family.?name|surname|\blname\b|apellido|nom de famille|nachname|sobrenome|cognome|achternaam/.test(a)) return "familyName";
    if (/full.?name|your.?name|^\s*name\s*$/.test(a)) return "fullName";
    return null;
  }

  // ------------------------------------------------------------ visible to the user

  function up(n) { return n.assignedSlot || n.parentElement || (n.parentNode && n.parentNode.host) || null; }

  // Visible, enabled, on the page: hidden, see-through or off-screen fields are
  // the classic way to harvest autofill, so they never receive anything.
  function visible(el) {
    if (el.disabled || el.getAttribute("aria-disabled") === "true" || (el.readOnly && !isCustom(el))) return false;
    var r = el.getBoundingClientRect();
    if (r.width < 4 || r.height < 4) return false;
    if (r.right + window.scrollX <= 0 || r.bottom + window.scrollY <= 0) return false;
    var n = el, seen = 1;
    for (var depth = 0; n && n.nodeType === 1 && depth < 80; depth++) {
      var cs = getComputedStyle(n);
      if (cs.display === "none" || cs.visibility === "hidden" || cs.visibility === "collapse") return false;
      seen *= parseFloat(cs.opacity);
      if (seen < 0.1) return false;
      n = up(n);
    }
    return !covered(el);
  }
  function hitAt(x, y) {
    var h = document.elementFromPoint(x, y);
    for (var i = 0; h && h.shadowRoot && i < 12; i++) {
      var inner = h.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === h) break;
      h = inner;
    }
    return h;
  }
  // Is something else on top of it? Only where it is on screen: parts of the
  // page below the fold are looked at again after scrolling there.
  function covered(el) {
    var r = el.getBoundingClientRect(), looked = 0;
    var spots = [[0.5, 0.5], [0.15, 0.5], [0.85, 0.5], [0.3, 0.3], [0.7, 0.7]];
    for (var i = 0; i < spots.length; i++) {
      var x = r.left + r.width * spots[i][0], y = r.top + r.height * spots[i][1];
      if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) continue;
      looked++;
      var h = hitAt(x, y);
      if (!h) continue;
      if (h === el || el.contains(h)) return false;
      // Its own floating label.
      var l = h.closest("label");
      if (l && (l.control === el || l.contains(el))) return false;
    }
    return looked > 0;
  }
  // For a fill: bring it on screen, then it must really be there.
  function reachable(el) {
    try { el.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" }); } catch (e) {}
    var r = el.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;
    return visible(el) && x >= 0 && y >= 0 && x < window.innerWidth && y < window.innerHeight;
  }

  // ------------------------------------------------------------ fields

  // Which number field the card goes into: the one the expiry and security
  // code fields belong to. Each of those belongs to a number field of its own
  // form, or else to the one it shares the closest wrapper with. A number
  // field with neither (a look-alike beside the real form) is only taken when
  // there is no other, and then it is not `whole`.
  function oneForm(every) {
    var nums = every.filter(function (x) { return x.k === "number" && !(x.part > 0); });
    var chains = nums.map(function (x) { var c = []; for (var n = x.el; n; n = up(n)) c.push(n); return c; });
    var unclear = false;
    every.forEach(function (x) {
      if (x.k !== "csc" && x.k.slice(0, 3) !== "exp") return;
      var near = x.el.form ? nums.filter(function (n) { return n.el.form === x.el.form; }) : [];
      for (var at = x.el; at && !near.length; at = up(at)) near = nums.filter(function (n, i) { return chains[i].indexOf(at) >= 0; });
      // A hidden helper beside the real field does not count.
      if (near.some(function (n) { return n.seen; })) near = near.filter(function (n) { return n.seen; });
      if (!near.length) return;
      var far = function (n) { return Math.abs(n.i - x.i); };
      var sure = near.reduce(function (a, n) { return n.rank > a.rank ? n : a; });
      var close = near.reduce(function (a, n) { return far(n) < far(a) ? n : a; });
      if (x.seen && near.some(function (n) { return n !== sure && n.rank >= sure.rank; }) || (x.seen && sure !== close)) unclear = true;
      x.of = sure;
      sure.own = true;
    });
    var seen = nums.filter(function (n) { return n.seen; }), whole = seen.filter(function (n) { return n.own; });
    if (whole.length > 1) unclear = true;
    var num = whole[0] || null;
    if (!num) seen.forEach(function (n) { if (!num || n.rank > num.rank) num = n; });
    return { num: num, whole: !!whole.length && !unclear, unclear: unclear };
  }

  // `later` gets the card kinds that are in the page but not usable yet.
  function fields(mode, later) {
    var els = candidates(), out = [], taken = [];
    if (mode === "card") {
      var every = cardFields(els).filter(function (x) { return typeOk(x.el, x.k) && (!isCustom(x.el) || x.k === "expMonth" || x.k === "expYear"); });
      every.forEach(function (x) {
        x.seen = visible(x.el);
        if (!x.seen && later && later.indexOf(x.k) < 0) later.push(x.k);
      });
      var all = every.filter(function (x) { return x.seen; }), form = oneForm(every), num = form.num, best = {};
      out.whole = form.whole;
      out.unclear = form.unclear;
      all.forEach(function (x) {
        taken.push(x.el);
        // Two fields could be the one: nothing goes in, the user decides.
        if (form.unclear && x.k !== "name") return;
        if (x.part !== undefined) { if (num && num.part !== undefined) out.push(x); return; }
        if (x.k === "number") { if (x === num) out.push(x); return; }
        // It belongs to another number field.
        if (num && x.of && x.of !== num) return;
        var far = num ? Math.abs(x.i - num.i) : x.i;
        if (!best[x.k] || far < best[x.k].far) best[x.k] = { far: far, x: x };
      });
      Object.keys(best).forEach(function (k) { out.push(best[k].x); });
      // A whole number only counts when all of its boxes can be used.
      var parts = out.filter(function (x) { return x.part !== undefined; });
      if (parts.length && parts.length < 3) out = out.filter(function (x) { return x.part === undefined; });
    }
    els.forEach(function (el) {
      if (taken.indexOf(el) >= 0) return;
      var k = plainKind(el, mode);
      if (k && typeOk(el, k) && visible(el)) out.push({ el: el, k: k });
    });
    return out;
  }

  function totals() {
    var out = [];
    var walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
    var n, seen = 0;
    while ((n = walker.nextNode()) && seen < 4000 && out.length < 5) {
      seen++;
      var t = n.nodeValue || "";
      if (!/total|amount due|to pay|gesamt|montant|importe|totaal|jumla|الإجمالي|المجموع|合計|总计|總計|应付/i.test(t)) continue;
      var host = n.parentElement;
      if (host && /^(SCRIPT|STYLE|TEMPLATE|NOSCRIPT)$/.test(host.tagName)) continue;
      for (var lv = 0; host && lv < 3; lv++) {
        var txt = (host.innerText || host.textContent || "").replace(/\s+/g, " ").trim();
        if (/\d/.test(txt) && txt.length <= 140) { if (out.indexOf(txt) < 0) out.push(txt); break; }
        host = host.parentElement;
      }
    }
    return out;
  }

  function scan(mode) {
    var later = [], f = fields(mode, later);
    var kinds = [];
    f.forEach(function (x) { if (kinds.indexOf(x.k) < 0) kinds.push(x.k); });
    var anc = [];
    try { var ao = location.ancestorOrigins; for (var i = 0; ao && i < ao.length; i++) anc.push(String(ao[i])); } catch (e) {}
    return JSON.stringify({ doc: DOC, kinds: kinds, later: later, whole: !!f.whole, unclear: !!f.unclear, ancestors: anc, totals: isTop && mode === "card" ? totals() : [] });
  }

  // ------------------------------------------------------------ putting a value in

  var valueSetter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
  function event(el, name) { el.dispatchEvent(new Event(name, { bubbles: true, composed: true })); }
  function focus(el) { try { el.focus({ preventScroll: true }); } catch (e) {} }

  function bulk(el, v) {
    focus(el);
    valueSetter.call(el, v);
    el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText", data: v }));
    event(el, "change");
  }
  function key(el, type, ch) {
    el.dispatchEvent(new KeyboardEvent(type, { key: ch, bubbles: true, composed: true, cancelable: true, keyCode: ch.charCodeAt(0), which: ch.charCodeAt(0) }));
  }
  // As a person would: one character after the other. First the browser's own
  // text insertion, then by hand for pages that refuse that.
  async function keys(el, v, byHand) {
    focus(el);
    try { el.select(); } catch (e) {}
    if (el.value) {
      if (byHand || !document.execCommand("delete", false, null)) { valueSetter.call(el, ""); el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "deleteContentBackward" })); }
      await sleep(5);
    }
    for (var i = 0; i < v.length && el.isConnected; i++) {
      var ch = v[i];
      key(el, "keydown", ch);
      try { el.setSelectionRange(el.value.length, el.value.length); } catch (e) {}
      if (byHand || !document.execCommand("insertText", false, ch)) {
        valueSetter.call(el, el.value + ch);
        el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: ch }));
      }
      key(el, "keyup", ch);
      await sleep(0);
    }
    event(el, "change");
  }

  // Did the field keep it? Sites add spaces and slashes, so digits are
  // compared as digits; a field that covers all but the last four counts.
  function holds(el, kind, want) {
    var have = String(el.value || "");
    if (kind === "number") return digits(have) === digits(want) || (/[•*x]{4}/i.test(have) && have.slice(-4) === String(want).slice(-4));
    if (kind === "csc") return have === want || /^[•*]{3,4}$/.test(have);
    if (kind === "part" || kind === "otp") return digits(have) === digits(want);
    if (kind === "exp" || kind === "expMonth" || kind === "expYear") return digits(have) === digits(want) || (digits(want).length === 2 && parseInt(have, 10) === parseInt(want, 10));
    return fold(have).replace(/[^\p{L}\p{N}]/gu, "") === fold(want).replace(/[^\p{L}\p{N}]/gu, "");
  }

  // Put `tries` (the same value, in the ways a site may want it written) into a
  // field until one stays. `find` looks the field up again when the page
  // replaced it meanwhile. Returns the element that kept the value, or null.
  async function setText(el, kind, tries, find, onEl) {
    for (var way = 0; way < 3; way++) {
      for (var t = 0; t < tries.length; t++) {
        if (!el || !el.isConnected) { el = find ? find() : null; if (!el) return null; }
        onEl(el);
        var v = tries[t];
        if (el.maxLength > 0 && v.length > el.maxLength) v = v.replace(/[\s/-]/g, "");
        if (el.maxLength > 0 && v.length > el.maxLength) continue;
        if (way === 0) bulk(el, v); else await keys(el, v, way === 2);
        await sleep(way === 0 ? 20 : 30);
        if (!el.isConnected && find) { var again = find(); if (again) { el = again; onEl(el); } }
        if (el.isConnected && holds(el, kind, v)) {
          try { el.blur(); } catch (e) {}
          await sleep(10);
          if (!el.isConnected && find) { el = find() || el; onEl(el); }
          if (holds(el, kind, v)) return el;
        }
      }
    }
    return null;
  }

  function optionHit(kind, text, value, want) {
    if (kind === "expMonth") { var m = monthOf(text); return (m || (/^\d{1,2}$/.test(value) ? parseInt(value, 10) : 0)) === parseInt(want, 10); }
    if (kind === "expYear") return (yearOf(text) || yearOf(value)) === parseInt(want, 10);
    var w = fold(want).trim();
    if (fold(value) === w || fold(text).trim() === w) return true;
    if (kind === "country") {
      try {
        var names = new Intl.DisplayNames(["en"], { type: "region" });
        if (/^[a-z]{2}$/i.test(value) && fold(names.of(value.toUpperCase())) === w) return true;
        if (/^[a-z]{2}$/i.test(want) && fold(names.of(want.toUpperCase())) === fold(text).trim()) return true;
      } catch (e) {}
    }
    return false;
  }
  function setSelect(el, kind, v) {
    var opts = el.options;
    for (var i = 0; i < opts.length; i++) {
      if (opts[i].disabled || !optionHit(kind, String(opts[i].text), String(opts[i].value), String(v))) continue;
      focus(el);
      el.selectedIndex = i;
      event(el, "input");
      event(el, "change");
      return true;
    }
    return false;
  }

  function press(el) {
    ["pointerdown", "mousedown", "pointerup", "mouseup", "click"].forEach(function (t) {
      var C = /^pointer/.test(t) ? PointerEvent : MouseEvent;
      el.dispatchEvent(new C(t, { bubbles: true, composed: true, cancelable: true, button: 0, buttons: /down$/.test(t) ? 1 : 0, view: window }));
    });
  }
  // A drop-down the site built: open it, press the right entry, look again.
  // Nothing may send the form meanwhile.
  async function setCustom(el, kind, v) {
    var stop = function (e) { e.preventDefault(); e.stopImmediatePropagation(); };
    window.addEventListener("submit", stop, true);
    try {
      focus(el);
      press(el);
      for (var i = 0; i < 12; i++) {
        await sleep(50);
        var root = el.getRootNode(), box = null;
        var id = el.getAttribute("aria-controls") || el.getAttribute("aria-owns");
        if (id && root.getElementById) box = root.getElementById(id) || document.getElementById(id);
        var opts = Array.prototype.slice.call((box || root).querySelectorAll("[role=option]"), 0, 80);
        if (!box && root !== document) opts = opts.concat(Array.prototype.slice.call(document.querySelectorAll("[role=option]"), 0, 80));
        for (var j = 0; j < opts.length; j++) {
          var o = opts[j];
          if (!visible(o) && o.getBoundingClientRect().height < 4) continue;
          if (!optionHit(kind, clip(o.textContent, 40), o.getAttribute("data-value") || "", v)) continue;
          try { o.scrollIntoView({ block: "nearest" }); } catch (e) {}
          press(o);
          await sleep(80);
          var shows = el.tagName === "INPUT" ? el.value : el.textContent;
          if (optionHit(kind, clip(shows, 40), "", v) || o.getAttribute("aria-selected") === "true") return true;
          return false;
        }
      }
      return false;
    } finally {
      window.removeEventListener("submit", stop, true);
    }
  }

  // The same date as this field may want it: what its hint says first.
  function expWays(el, mm, yyyy) {
    var yy = yyyy.slice(2);
    if ((el.type || "").toLowerCase() === "month") return [yyyy + "-" + mm];
    var hint = fold([el.getAttribute("placeholder"), el.getAttribute("aria-label"), el.getAttribute("pattern")].join(" "));
    try { if (el.labels && el.labels[0]) hint += " " + fold(clip(el.labels[0].textContent, 80)); } catch (e) {}
    var long = /yyyy|aaaa|jjjj/.test(hint) || el.maxLength === 7 && !/ \/ /.test(hint) || el.maxLength === 6;
    var short = [mm + "/" + yy, mm + yy, mm + " / " + yy, mm + "-" + yy], full = [mm + "/" + yyyy, mm + yyyy, mm + " / " + yyyy];
    if (/ \/ /.test(hint)) { short.unshift(short.splice(2, 1)[0]); full.unshift(full.splice(2, 1)[0]); }
    return long ? full.concat(short) : short.concat(full);
  }
  function yearWays(el, yyyy) {
    var yy = yyyy.slice(2), hint = fold([el.getAttribute("placeholder"), el.getAttribute("aria-label")].join(" "));
    if (el.maxLength === 2 || (/\b(yy|aa|jj)\b/.test(hint) && el.maxLength !== 4)) return [yy, yyyy];
    return [yyyy, yy];
  }

  // ------------------------------------------------------------ masks

  function mask(el) {
    try {
      el.style.setProperty("-webkit-text-security", "disc", "important");
      el.setAttribute("data-even-vault", "filled");
    } catch (e) {}
  }
  var styleWatch = new MutationObserver(function (records) {
    records.forEach(function (r) {
      var el = r.target;
      if (el.style && el.style.getPropertyValue("-webkit-text-security") !== "disc") mask(el);
    });
  });
  function remember(el, kind, v) {
    mask(el);
    var d = digits(v);
    if (d.length >= 3 && secretDigits.indexOf(d) < 0) secretDigits.push(d);
    if (filled.some(function (f) { return f.ref.deref() === el; })) return;
    filled.push({ ref: new WeakRef(el), kind: kind });
    try { styleWatch.observe(el, { attributes: true, attributeFilter: ["style"] }); } catch (e) {}
  }
  function remask() {
    var n = 0;
    filled.forEach(function (f) { var el = f.ref.deref(); if (el && el.isConnected) { mask(el); n++; } });
    if (secretDigits.length) {
      candidates().forEach(function (el) {
        if (el.tagName !== "INPUT") return;
        var d = digits(el.value || "");
        if (d.length >= 3 && secretDigits.indexOf(d) >= 0) { mask(el); n++; }
      });
    }
    return JSON.stringify({ masked: n });
  }

  // ------------------------------------------------------------ fill

  // One field. "yes", "no" (nothing reached the page), or "tried" (the page
  // saw the value but did not keep it).
  async function put(x, value, mode, secret) {
    var el = x.el, k = x.k;
    if (!reachable(el)) return "no";
    forget(el);
    if (el.tagName === "SELECT") {
      if (!setSelect(el, k, value)) return "no";
      await sleep(20);
      return true === optionHit(k, String((el.options[el.selectedIndex] || {}).text), String(el.value), String(value)) ? "yes" : "tried";
    }
    if (isCustom(el)) return (await setCustom(el, k, value)) ? "yes" : "tried";
    if (el.tagName !== "INPUT") return "no";
    var ways = k === "expYear" ? yearWays(el, value) : Array.isArray(value) ? value : [String(value)];
    var kind = x.part !== undefined || x.box ? "part" : k;
    var find = function () {
      var f = fields(mode).filter(function (y) { return y.k === k && y.part === x.part; })[0];
      return f && typeOk(f.el, k) ? f.el : null;
    };
    var last = null;
    var kept = await setText(el, kind, ways, x.only ? null : find, function (e) { last = e; forget(e); if (secret) remember(e, k, ways[0]); });
    if (kept) { x.el = kept; x.kept = [kind, ways]; return "yes"; }
    // Do not leave half a number behind.
    if (last && last.isConnected && last.value) bulk(last, "");
    return "tried";
  }

  // A saved login: the first visible password field and the nearest name field
  // before it. A page that asks for the name first gets only the name.
  async function fillLogin(v) {
    var list = fields("login"), done = [], tried = false, pi = -1, user = null;
    for (var i = 0; i < list.length; i++) if (list[i].k === "password") { pi = i; break; }
    if (pi >= 0) {
      for (var j = pi - 1; j >= 0; j--) if (list[j].k === "username") { user = list[j].el; break; }
    } else {
      var named = list.filter(function (x) { return /username|email/.test(ac(x.el)); });
      var mail = list.filter(function (x) { return (x.el.type || "").toLowerCase() === "email"; });
      var best = named[0] || mail[0] || list[0];
      if (best) user = best.el;
    }
    if (user && v.username && (await put({ el: user, k: "username", only: true }, String(v.username), "login", false)) === "yes") done.push("username");
    if (pi >= 0 && v.password) {
      var r = await putPassword(list[pi].el, String(v.password));
      if (r === "yes") done.push("password"); else tried = r === "tried";
    }
    return JSON.stringify({ filled: done, empty: [], tried: tried });
  }
  async function putPassword(el, v) {
    if (!reachable(el)) return "no";
    var same = function () { return el.isConnected && el.value === v; };
    forget(el);
    remember(el, "password", "");
    bulk(el, v);
    await sleep(20);
    if (!same()) await keys(el, v, false);
    if (!same()) await keys(el, v, true);
    var ok = same();
    try { el.blur(); } catch (e) {}
    return ok ? "yes" : "tried";
  }

  // Over plain http anyone on the network reads the form: no fill, except on
  // this computer (a local test page).
  function insecure() {
    return location.protocol !== "https:" && !/^(localhost|127\.0\.0\.1|\[::1\])$/.test(location.hostname) && ORIGIN.slice(0, 6) !== "https:";
  }

  // plan: { mode, values: {kind: value}, secret: [kinds], skip: [kinds that
  // are in already], never: [kinds that do not belong in this frame] }
  async function fill(plan) {
    if (insecure()) return JSON.stringify({ filled: [], empty: [], why: "not a secure page" });
    var v = plan.values || {}, mode = plan.mode;
    if (mode === "login") return fillLogin(v);
    var secret = plan.secret || [], never = plan.never || [], done = (plan.skip || []).slice(), skipped = done.length, tried = false, did = [];
    if (mode === "totp") {
      var code = String(v.otp || ""), boxes = fields("totp").filter(function (x) { return x.k === "otp"; });
      if (boxes.length >= code.length && code.length > 0 && boxes.every(function (x) { return x.el.maxLength === 1; })) {
        var all = true;
        for (var i = 0; i < code.length; i++) {
          var one = await put({ el: boxes[i].el, k: "otp", only: true, box: true }, code[i], mode, true);
          remember(boxes[i].el, "otp", code);
          tried = tried || one !== "no";
          all = all && one === "yes";
        }
        if (all) done.push("otp");
      } else if (boxes.length >= 1) {
        var got = await put(boxes[0], code, mode, true);
        tried = got !== "no";
        if (got === "yes") done.push("otp");
      }
      return JSON.stringify({ filled: done, empty: [], tried: tried && !done.length });
    }

    function valueFor(x) {
      var k = x.k;
      if (never.indexOf(k) >= 0) return null;
      if (k === "exp") return v.expMonth && v.expYear && x.el.tagName !== "SELECT" ? expWays(x.el, v.expMonth, v.expYear) : null;
      if (k === "fullName" && v.fullName === undefined && v.givenName) return (v.givenName + " " + (v.familyName || "")).trim();
      return Object.prototype.hasOwnProperty.call(v, k) && v[k] !== null && v[k] !== "" ? String(v[k]) : null;
    }
    async function pass() {
      var list = fields(mode), parts = list.filter(function (x) { return x.part !== undefined; });
      if (parts.length && v.number && done.indexOf("number") < 0 && never.indexOf("number") < 0) {
        var d = digits(v.number), room = parts.reduce(function (a, x) { return a + x.el.maxLength; }, 0), at = 0, all = d.length <= room;
        for (var p = 0; all && p < parts.length; p++) {
          var piece = d.slice(at, at + parts[p].el.maxLength);
          at += piece.length;
          if (!piece) break;
          var r = await put(parts[p], piece, mode, true);
          tried = tried || r !== "no";
          all = r === "yes";
        }
        remember(parts[0].el, "number", d);
        if (all) { done.push("number"); did.push(parts[0]); }
      }
      for (var i = 0; i < list.length; i++) {
        var x = list[i];
        if (x.part !== undefined || done.indexOf(x.k) >= 0) continue;
        var val = valueFor(x);
        if (val === null) continue;
        var got = await put(x, val, mode, secret.indexOf(x.k) >= 0);
        if (got === "yes") { done.push(x.k); did.push(x); } else if (got === "tried") tried = true;
      }
    }
    await pass();
    // Fields that only come up once the number is in: a short look, then no more.
    if (mode === "card" && done.indexOf("number") >= 0) {
      for (var w = 0; w < 10; w++) {
        var later = [], now = fields(mode, later).some(function (x) { return done.indexOf(x.k) < 0 && valueFor(x) !== null; });
        if (now) { await pass(); break; }
        if (!later.length && w >= 4) break;
        await sleep(120);
      }
    }
    // A page may empty a field again when the next one changes.
    for (var c = 0; c < did.length; c++) {
      var f = did[c];
      if (!f.kept || !f.el.isConnected || f.part !== undefined) continue;
      if (f.kept[1].some(function (q) { return holds(f.el, f.kept[0], q); })) continue;
      if ((await put(f, f.kept[1].length > 1 || f.k === "exp" ? f.kept[1] : f.kept[1][0], mode, secret.indexOf(f.k) >= 0)) !== "yes") {
        done.splice(done.indexOf(f.k), 1);
        tried = true;
      }
    }
    done = done.slice(Math.min(skipped, done.length));
    var rest = [], hidden = [];
    if (mode === "card") {
      fields(mode, hidden).forEach(function (x) {
        if (CARD.indexOf(x.k) < 0 || never.indexOf(x.k) >= 0 || rest.indexOf(x.k) >= 0 || done.indexOf(x.k) >= 0) return;
        if (x.el.tagName === "INPUT" && x.el.value) return;
        if (x.el.tagName === "SELECT" && (plan.skip || []).indexOf(x.k) >= 0) return;
        rest.push(x.k);
      });
      // A hidden name box is the provider's autofill helper, not a question to the user.
      hidden.forEach(function (k) { if (k !== "number" && k !== "name" && never.indexOf(k) < 0 && rest.indexOf(k) < 0 && done.indexOf(k) < 0 && (plan.skip || []).indexOf(k) < 0) rest.push(k); });
    }
    return JSON.stringify({ filled: done, empty: rest, tried: tried });
  }

  // ------------------------------------------------------------ browser_type

  function typeInto(sel, text, submit) {
    var el;
    try { el = document.querySelector(sel); } catch (e) { return "bad selector"; }
    if (!el) return "not found";
    var tag = el.tagName;
    try { el.scrollIntoView({ block: "center" }); el.focus(); } catch (e) {}
    if (tag === "INPUT" || tag === "TEXTAREA") {
      if (tag === "INPUT" && (el.type || "").toLowerCase() === "file") return "not a text field";
      var proto = tag === "INPUT" ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value").set.call(el, text);
      el.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: text }));
      el.dispatchEvent(new Event("change", { bubbles: true }));
    } else if (tag === "SELECT") {
      if (!setSelect(el, "text", text)) return "no such option";
    } else if (el.isContentEditable) {
      document.execCommand("selectAll", false, null);
      if (text) document.execCommand("insertText", false, text);
      else document.execCommand("delete", false, null);
    } else {
      return "not a text field";
    }
    if (submit) {
      el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true, cancelable: true }));
      var f = el.form;
      if (f) { try { f.requestSubmit(); } catch (e) {} }
    }
    return "typed";
  }

  // ------------------------------------------------------------ guided filling

  // The user points at a box with a real click (a page cannot fake one). Which
  // box it is stays in here; Even learns what kind of box it looks like.
  var pick = null; // { el, n }
  var picking = false, picks = 0;
  function onPick(e) {
    if (!picking || !e.isTrusted) return;
    var path = e.composedPath ? e.composedPath() : [e.target], el = null;
    for (var i = 0; i < path.length && i < 6 && !el; i++) if (path[i].nodeType === 1 && path[i].matches(FILLABLE)) el = path[i];
    if (!el) {
      var l = path[0] && path[0].closest ? path[0].closest("label") : null;
      if (l && l.control) el = l.control;
    }
    if (el) pick = { el: el, n: ++picks };
  }
  function pickStart() {
    if (!picking) window.addEventListener("pointerdown", onPick, true);
    picking = true;
    pick = null;
    return "{}";
  }
  function pickStop() {
    if (picking) window.removeEventListener("pointerdown", onPick, true);
    picking = false;
    pick = null;
    return "{}";
  }
  function pickGet() {
    if (!pick || !pick.el.isConnected) return JSON.stringify({ doc: DOC, n: 0 });
    var k = null;
    cardFields(candidates()).forEach(function (x) { if (x.el === pick.el) k = x.k; });
    if (!k) k = listKind(pick.el);
    return JSON.stringify({ doc: DOC, n: pick.n, kind: k });
  }
  // plan: { n, step: "number"|"exp"|"csc"|"name", values }. Fills the box the
  // user clicked and nothing else. "exp" says which half it filled.
  async function pickFill(plan) {
    if (insecure()) return JSON.stringify({ filled: [], why: "this box is not on a secure page" });
    if (!pick || pick.n !== plan.n || !pick.el.isConnected) return JSON.stringify({ filled: [], why: "that box is gone; click it again" });
    var el = pick.el, v = plan.values || {}, k = plan.step, parts = null, value;
    if (k === "exp") {
      var s = signals(el), half = listKind(el) || monthOrYear(s.own) || monthOrYear(s.label);
      if (plan.half === "expYear") half = "expYear";
      else if (!half && (el.tagName === "SELECT" || isCustom(el) || el.maxLength === 2)) half = "expMonth";
      if (half && EXP_RAW.test(s.raw) && el.tagName === "INPUT" && el.maxLength !== 2 && plan.half !== "expYear") half = null;
      k = half || "exp";
      value = k === "exp" ? expWays(el, v.expMonth, v.expYear) : v[k];
    } else value = v[k];
    if (!value) return JSON.stringify({ filled: [], why: "this card has nothing for that box" });
    if (!typeOk(el, k) || (k !== "expMonth" && k !== "expYear" && (el.tagName !== "INPUT" || isCustom(el)))) return JSON.stringify({ filled: [], why: "that is not a box Even can type this into" });
    if (k === "number" && el.maxLength > 0 && el.maxLength < 13) {
      // The first of several small boxes.
      var all = candidates(), at = all.indexOf(el), d = digits(value);
      parts = [];
      for (var i = at, left = d.length; i >= 0 && i < all.length && left > 0 && parts.length < 5; i++) {
        if (all[i].tagName !== "INPUT" || all[i].maxLength < 3 || all[i].maxLength > 6 || all[i].form !== el.form) break;
        parts.push(all[i]);
        left -= all[i].maxLength;
      }
      if (left > 0) return JSON.stringify({ filled: [], why: "that box is too short for a card number" });
      var tried = false;
      for (var p = 0, pos = 0; p < parts.length; p++) {
        var piece = d.slice(pos, pos + parts[p].maxLength);
        pos += piece.length;
        var r1 = await put({ el: parts[p], k: "number", only: true, box: true }, piece, "card", true);
        tried = tried || r1 !== "no";
        if (r1 !== "yes") return JSON.stringify({ filled: [], tried: tried, why: "the page did not keep the number" });
      }
      remember(el, "number", d);
      return JSON.stringify({ filled: ["number"] });
    }
    var r = await put({ el: el, k: k, only: true }, value, "card", k === "number" || k === "csc");
    return JSON.stringify(r === "yes" ? { filled: [k] } : { filled: [], tried: r === "tried", why: r === "no" ? "Even cannot see that box; scroll to it and click it again" : "the page did not keep the value" });
  }

  // ------------------------------------------------------------ the way in

  // A document that was replaced can go on running for a while. It has no view.
  function left() { return !document.defaultView; }
  // Did the browser go back or forward to this page? It may then have put old
  // values back into its fields. A page that cannot say counts as yes.
  function returned() {
    try {
      var nav = performance.getEntriesByType("navigation")[0];
      if (nav && nav.type) return nav.type === "back_forward";
      return performance.navigation.type === 2;
    } catch (e) { return true; }
  }
  function about() { return JSON.stringify({ doc: DOC, origin: ORIGIN, returned: returned() }); }
  function is(doc, origin) { return doc === DOC && !left() && (!origin || origin === ORIGIN); }
  // Every call that names a document is for that document only.
  async function run(op, a) {
    a = a || {};
    if (a.doc !== undefined && !is(a.doc, a.origin)) return "moved";
    switch (op) {
      case "doc": return about();
      case "scan": return scan(a.mode);
      case "fill": return a.doc === undefined ? "moved" : fill(a.plan);
      case "remask": return remask();
      case "type": return typeInto(a.sel, a.text, a.submit);
      case "pickStart": return pickStart();
      case "pickStop": return pickStop();
      case "pickGet": return pickGet();
      case "pickFill": return a.doc === undefined ? "moved" : pickFill(a.plan);
    }
    return "unknown";
  }

  Object.defineProperty(window, "__evenVaultApi", {
    value: Object.freeze({
      run: run,
      doc: about,
      is: is, scan: scan, fill: fill, remask: remask, type: typeInto
    }),
    writable: false,
    configurable: false
  });

  // Linux, in frames inside the page: ask for the next job, do it, hand in the
  // answer, ask again. The messages go through a handler that exists in this
  // world only. (The page itself is called directly.)
  var turn = 0;
  function send(m) { m.doc = DOC; return window.webkit.messageHandlers.evenVault.postMessage(JSON.stringify(m)); }
  async function pull() {
    var mine = ++turn;
    while (mine === turn && !left()) {
      var job = null;
      try { job = await send({ op: "wait", origin: ORIGIN }); } catch (e) { await sleep(250); continue; }
      if (mine !== turn) return;
      if (!job) { await sleep(50); continue; }
      var id = 0, value = null;
      try {
        job = JSON.parse(job);
        id = job.id;
        // A job left over from before a pause is not done late.
        value = Date.now() > job.until ? "moved" : await run(job.op, job.args);
      } catch (e) {}
      job = null;
      try { await send({ op: "answer", id: id, value: value }); } catch (e) {}
    }
    // Replaced without a goodbye: no more work for this document.
    if (left()) send({ op: "bye" }).catch(function () {});
  }
  var puller = PULL && !isTop;
  if (puller) pull();
  post("hi");
  // Only the browser's own events: a page can dispatch fakes to make Even lose
  // track of its frames. Capturing, so the page cannot stop them first.
  window.addEventListener("pageshow", function (e) { if (!e.isTrusted) return; if (puller && e.persisted) pull(); post("hi"); }, true);
  window.addEventListener("pagehide", function (e) {
    if (!e.isTrusted) return;
    post("bye");
    if (puller) { turn++; try { send({ op: "bye" }).catch(function () {}); } catch (x) {} }
  }, true);
})();
