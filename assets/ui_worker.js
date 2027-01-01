(function () {
  'use strict';
  if (window.__crWorkerInit) return 'worker-already';
  window.__crWorkerInit = true;
  try {
    var _of = window.fetch;
    if (_of) {
      window.fetch = function () {
        var a = arguments;
        var u = '';
        try { u = String(a[0]); } catch (e) {}
        if (u.indexOf('/api/auth') < 0) return _of.apply(this, a);
        var m = '';
        try { m = (a[1] && a[1].method) || 'GET'; } catch (e) {}
        return _of.apply(this, a).then(function (r) {
          try {
            log('net', m, r.status, u.indexOf('/api/auth/login_methods') >= 0 ? 'login_methods' : (u.indexOf('send_magic_link') >= 0 ? 'send_magic_link' : u.slice(0, 60)));
            if (r.status >= 400) {
              r.clone().text().then(function (t) {
                var body = String(t).replace(/\s+/g, ' ').slice(0, 200);
                log('net body', body);
                if (u.indexOf('send_magic_link') >= 0) {
                  login.blocked = true;
                  crSend({ t: 'net_fail', email: login.target, status: r.status, body: body });
                }
              }).catch(function () {});
            }
          } catch (e) {}
          return r;
        }, function (err) { try { log('net err', String(err).slice(0, 120)); } catch (e) {} throw err; });
      };
    }
  } catch (e) {}

  var NAMES = ['Alex', 'Raka', 'Bima', 'Nadia', 'Sari', 'Kevin', 'Dewi', 'Fajar', 'Intan', 'Rizky',
               'Dimas', 'Ayu', 'Bagas', 'Citra', 'Hendra', 'Maya', 'Putri', 'Yoga', 'Tari', 'Arif'];
  var login = {
    target: '',
    submittedFor: '',
    attempts: 0,
    lastSubmitAt: 0,
    lastHref: '',
    createClickedAt: 0,
    onboardKey: '',
    onboardAt: 0,
    onboardSteps: 0,
    randomName: NAMES[Math.floor(Math.random() * NAMES.length)],
    reportedKey: '',
    lastCheck: 0,
    lastStep: 0,
    lastStateReport: 0,
    stateKey: '',
    cfClickAt: 0,
    blocked: false,
    challengeSince: 0,
    challengeTries: 0,
    mode: 'farm',
    switchEmail: '',
    needLoginAt: 0,
    emailBtnAt: 0,
    code: '',
    codeFor: '',
  };

  function crSend(obj) {
    try {
      if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.crw) {
        window.webkit.messageHandlers.crw.postMessage(JSON.stringify(obj));
        return true;
      }
    } catch (e) {}
    return false;
  }

  function log() {
    try {
      var args = Array.prototype.slice.call(arguments);
      console.log.apply(console, ['[crw]'].concat(args));
      crSend({ t: 'wlog', m: args.map(function (a) { return String(a); }).join(' ').slice(0, 200) });
    } catch (e) {}
  }

  function inputDiag() {
    try {
      var ins = document.querySelectorAll('input, textarea');
      var out = [];
      for (var i = 0; i < ins.length && i < 6; i++) {
        var el = ins[i];
        out.push(el.tagName + '#' + (el.id || '') + '.' + (el.type || '') + '[' + (el.name || '') + ']{' + (el.placeholder || '') + '} vis=' + visible(el));
      }
      return out.join(' ; ');
    } catch (e) { return 'diag-err'; }
  }

  window.__crWorkerSetMode = function (mode, email) {
    var next = mode === 'switch' ? 'switch' : 'farm';
    login.mode = next;
    login.switchEmail = next === 'switch' ? String(email || '') : '';
    login.needLoginAt = 0;
    log('mode set', login.mode, login.switchEmail);
  };

  window.__crWorkerSetCode = function (code) {
    code = String(code || '').trim();
    if (code && code !== login.code) {
      login.code = code;
      login.codeFor = '';
      log('code set', code);
    }
  };

  window.__crWorkerSetEmail = function (email) {
    email = String(email || '');
    if (email && email !== login.target) {
      login.target = email;
      login.submittedFor = '';
      login.attempts = 0;
      login.blocked = false;
      log('email set', email);
    }
  };

  function setNativeValue(el, value) {
    try { el.focus(); } catch (e) {}
    try { el.select && el.select(); } catch (e) {}
    // execCommand('insertText') triggers React's real input pipeline.
    try { document.execCommand('insertText', false, value); } catch (e) {}
    if (el.value !== value) {
      try {
        var proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
        var desc = Object.getOwnPropertyDescriptor(proto, 'value');
        if (desc && desc.set) desc.set.call(el, value);
        else el.value = value;
      } catch (e) {
        try { el.value = value; } catch (e2) {}
      }
      try {
        el.dispatchEvent(new InputEvent('input', { bubbles: true, data: value, inputType: 'insertText' }));
      } catch (e) {
        try { el.dispatchEvent(new Event('input', { bubbles: true })); } catch (e2) {}
      }
    }
    try { el.dispatchEvent(new Event('change', { bubbles: true })); } catch (e) {}
    try { el.dispatchEvent(new KeyboardEvent('keyup', { bubbles: true, key: 'Enter', keyCode: 13, which: 13 })); } catch (e) {}
  }

  function visible(el) {
    if (!el) return false;
    try {
      if (el.disabled || el.hidden) return false;
      var r = el.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0) return false;
      var st = window.getComputedStyle(el);
      return st && st.visibility !== 'hidden' && st.display !== 'none';
    } catch (e) {
      return false;
    }
  }

  function buttonText(b) {
    return ((b && (b.innerText || b.textContent)) || '').replace(/\s+/g, ' ').trim();
  }

  function findButton(labels) {
    var btns = document.querySelectorAll('button, [role="button"], a[role="button"]');
    var lowered = labels.map(function (l) { return l.toLowerCase(); });
    var exact = null, partial = null;
    for (var i = 0; i < btns.length; i++) {
      var b = btns[i];
      if (!visible(b)) continue;
      var t = buttonText(b).toLowerCase();
      if (!t) continue;
      for (var j = 0; j < lowered.length; j++) {
        if (t === lowered[j]) { exact = b; break; }
        if (!partial && t.indexOf(lowered[j]) >= 0) partial = b;
      }
      if (exact) break;
    }
    return exact || partial;
  }

  function rejectCookies() {
    var b = findButton(['Reject all cookies', 'Reject all', 'Decline all']);
    if (b) {
      try { b.click(); } catch (e) {}
      return true;
    }
    return false;
  }

  function getComposer() {
    return document.querySelector('div[contenteditable="true"], textarea');
  }

  function bodyText() {
    try { return (((document.querySelector('main') || document.body || document.documentElement).textContent) || '').replace(/\s+/g, ' '); } catch (e) { return ''; }
  }

  function challengeVisible() {
    try {
      if (document.title.indexOf('Just a moment') >= 0) return true;
      var t = bodyText();
      if (/Performing security verification|Verifying you are human|security service to protect/i.test(t)) return true;
      if (document.querySelector('iframe[src*="challenges.cloudflare.com"], #challenge-running, #challenge-stage, .cf-turnstile')) return true;
    } catch (e) {}
    return false;
  }

  function emailInputEl() {
    var el = document.querySelector('input#email, input[type="email"], input[name="email"], input[autocomplete="email"], input[placeholder*="mail" i]');
    if (el) return el;
    var path = (location && location.pathname) || '';
    if (path.indexOf('/login') >= 0 || path.indexOf('/logout') >= 0) {
      var ins = document.querySelectorAll('input[type="text"], input:not([type])');
      for (var i = 0; i < ins.length; i++) {
        var t = (ins[i].id + ' ' + ins[i].name + ' ' + ins[i].placeholder + ' ' + ins[i].getAttribute('aria-label')).toLowerCase();
        if (t.indexOf('email') >= 0) return ins[i];
      }
    }
    return null;
  }

  function onLoginPage(path) {
    return path.indexOf('/login') >= 0 || path.indexOf('/logout') >= 0 || !!emailInputEl();
  }

  function onboardingPending(path, composer) {
    if (composer) return false;
    if (path.indexOf('/onboarding') >= 0) return true;
    var bt = bodyText().toLowerCase();
    return /your name|what should.*call you|full name|choose how|personal use|skip setup|skip for now|get started|welcome to claude|tell us about yourself|how do you plan to use|create your account/.test(bt);
  }

  function submitLoginForm(input) {
    var email = login.target;
    if (!email) return;
    if (login.blocked) return;
    var now = Date.now();
    if (login.submittedFor === email && now - login.lastSubmitAt < 6000) return;
    if (login.attempts >= 6) return;
    login.submittedFor = email;
    login.attempts += 1;
    login.lastSubmitAt = now;
    setNativeValue(input, email);
    log('filling email', email, 'attempt', login.attempts);
    setTimeout(function () {
      try {
        var btn = findButton(['Continue with email', 'Continue with Email', 'Sign in with email', 'Continue']);
        if (btn) {
          try { btn.click(); } catch (e) {}
        } else {
          input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }));
          var form = input.closest('form');
          if (form) {
            try {
              if (form.requestSubmit) form.requestSubmit();
              else form.submit();
            } catch (e) {}
          }
        }
      } catch (e) {}
      crSend({ t: 'login_submitted', email: email });
    }, 350);
  }

  function handleCreateAccount() {
    var bodyTxt = bodyText().toLowerCase();
    if (bodyTxt.indexOf('create account') < 0 && bodyTxt.indexOf('create your account') < 0 && bodyTxt.indexOf('create an account') < 0) return false;
    var now = Date.now();
    if (now - login.createClickedAt < 5000) return true;
    var cbs = document.querySelectorAll('input[type="checkbox"]');
    for (var i = 0; i < cbs.length; i++) {
      try { if (!cbs[i].checked) cbs[i].click(); } catch (e) {}
    }
    setTimeout(function () {
      var btn = findButton(['Create account', 'Create Account', 'Continue']);
      if (btn) {
        login.createClickedAt = Date.now();
        log('clicking create account');
        try { btn.click(); } catch (e) {}
      }
    }, 500);
    login.createClickedAt = now;
    return true;
  }

  function onboardingStep() {
    var now = Date.now();
    if (now - login.onboardAt < 1600) return;
    if (login.onboardSteps > 50) return;
    var bodyTxt = bodyText().toLowerCase();

    var wantsName = (bodyTxt.indexOf('your name') >= 0 || bodyTxt.indexOf('what should') >= 0 ||
                     bodyTxt.indexOf('call you') >= 0 || bodyTxt.indexOf('full name') >= 0) &&
                    bodyTxt.indexOf('email') < 0;
    if (wantsName) {
      var inputs = document.querySelectorAll('input[type="text"], input:not([type])');
      for (var i = 0; i < inputs.length; i++) {
        if (!visible(inputs[i])) continue;
        if (login.onboardKey !== 'name:' + location.href) {
          login.onboardKey = 'name:' + location.href;
          login.onboardAt = now;
          login.onboardSteps += 1;
          setNativeValue(inputs[i], login.randomName);
          setTimeout(function () {
            var b = findButton(['Continue', 'Next', 'Get started']);
            if (b) { try { b.click(); } catch (e) {} }
          }, 500);
          log('onboarding name', login.randomName);
          return;
        }
        return;
      }
    }

    var labels = ['For personal use', 'Use Claude for free', 'Skip setup', 'Skip for now', 'Maybe later',
                  "I'll do this later", 'Skip', 'Next', 'Continue', 'Get started', 'Done'];
    for (var k = 0; k < labels.length; k++) {
      var b = findButton([labels[k]]);
      if (!b) continue;
      var key = labels[k] + ':' + location.href;
      if (login.onboardKey === key) return;
      login.onboardKey = key;
      login.onboardAt = now;
      login.onboardSteps += 1;
      log('onboarding click:', labels[k]);
      try { b.click(); } catch (e) {}
      return;
    }
  }

  function checkAccount() {
    if (!location.origin || location.origin.indexOf('claude.ai') < 0) return;
    if (challengeVisible()) return;
    var path0 = location.pathname || '';
    if (onLoginPage(path0) || path0.indexOf('magic-link') >= 0) return;
    try {
      fetch('/api/account', { credentials: 'include', headers: { 'Accept': 'application/json' } })
        .then(function (r) {
          if (r.status === 401 || r.status === 403) return null;
          if (!r.ok) return null;
          return r.json();
        })
        .then(function (d) {
          if (!d || !d.email_address) return;
          if (challengeVisible()) return;
          var path = location.pathname || '';
          var composer = getComposer();
          if (onLoginPage(path) || path.indexOf('magic-link') >= 0) return;
          if (onboardingPending(path, composer)) return;
          if (!composer && !(path === '/new' || path.indexOf('/chat') >= 0 || path === '/')) return;
          var org = '';
          for (var i = 0; i < document.cookie.split(';').length; i++) {
            var kv = document.cookie.split(';')[i].trim().split('=');
            if (kv[0] === 'lastActiveOrg') org = decodeURIComponent(kv[1] || '');
          }
          if (!org && d.memberships && d.memberships.length) {
            try { org = d.memberships[0].organization.uuid || ''; } catch (e) {}
          }
          var key = d.email_address + '|' + (d.uuid || '') + '|' + org;
          if (login.reportedKey === key) return;
          login.reportedKey = key;
          log('worker logged_in', d.email_address, 'path', path);
          crSend({
            t: 'logged_in',
            email: d.email_address,
            account_uuid: d.uuid || '',
            org_uuid: org,
            display_name: d.display_name || d.full_name || '',
          });
        })
        .catch(function () {});
    } catch (e) {}
  }

  function autoStep() {
    try { if (location.href === 'about:blank' || !document.body || document.hidden) return; } catch (e) {}
    if (!document.body || Date.now() - login.lastStep < 650) return;
    login.lastStep = Date.now();
    try {
      rejectCookies();
      var href = location.href;
      if (href !== login.lastHref) {
        login.lastHref = href;
        login.attempts = 0;
        login.submittedFor = '';
        login.onboardKey = '';
        login.onboardSteps = 0;
        login.createClickedAt = 0;
      }
      var path = location.pathname || '';
      var emailInput = emailInputEl();
      var onLogin = onLoginPage(path);
      var chNow = challengeVisible();
      if (!chNow) {
        login.challengeSince = 0;
        login.challengeTries = 0;
        try { sessionStorage.removeItem('crCfTries'); sessionStorage.removeItem('crCfStuck'); } catch (e) {}
      }

      // Verification code step (Claude email code)
      var codeInput = document.querySelector('input#code, input[autocomplete="one-time-code"], input[name="code"], input[placeholder*="code" i]');
      if (!chNow && codeInput && visible(codeInput) && login.code && login.codeFor !== login.code) {
        login.codeFor = login.code;
        setNativeValue(codeInput, login.code);
        log('filling verification code');
        setTimeout(function () {
          try {
            var cb = findButton(['Continue', 'Verify', 'Verify code', 'Log in', 'Sign in', 'Confirm', 'Submit']);
            if (cb) { try { cb.click(); } catch (e) {} }
            else {
              codeInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }));
              var cf = codeInput.closest('form');
              if (cf) { try { if (cf.requestSubmit) cf.requestSubmit(); else cf.submit(); } catch (e) {} }
            }
          } catch (e) {}
        }, 250);
        return;
      }

      if (Date.now() - login.lastStateReport > 6000) {
        login.lastStateReport = Date.now();
        var skey = path + '|' + document.title + '|' + chNow + '|' + bodyText().slice(0, 180);
        if (skey !== login.stateKey) {
          login.stateKey = skey;
          crSend({
            t: 'page_state',
            href: location.href,
            title: document.title,
            text: bodyText().slice(0, 180),
            challenge: chNow,
            inputs: inputDiag(),
          });
        }
      }

      if (login.mode === 'switch') {
        if (onLogin) {
          if (Date.now() - login.needLoginAt > 4000) {
            login.needLoginAt = Date.now();
            crSend({ t: 'need_login', href: location.href });
          }
          return;
        }
        if (path.indexOf('magic-link') >= 0) return;
        if (Date.now() - login.lastCheck > 1500) {
          login.lastCheck = Date.now();
          checkAccount();
        }
        return;
      }

      if (chNow) {
        if (!login.challengeSince) login.challengeSince = Date.now();
        if (Date.now() - login.challengeSince > 12000) {
          var ct = 0;
          try { ct = parseInt(sessionStorage.getItem('crCfTries') || '0', 10) || 0; } catch (e) { ct = 0; }
          if (ct < 4) {
            try { sessionStorage.setItem('crCfTries', String(ct + 1)); } catch (e) {}
            login.challengeSince = Date.now();
            log('challenge reload', ct + 1);
            try { location.href = 'https://claude.ai/login'; } catch (e) {}
            return;
          }
          var sent = false;
          try { sent = sessionStorage.getItem('crCfStuck') === '1'; } catch (e) {}
          if (!sent) {
            try { sessionStorage.setItem('crCfStuck', '1'); } catch (e) {}
            log('challenge stuck -> report');
            crSend({ t: 'net_fail', email: login.target, status: 0, body: 'cf_challenge_stuck' });
          }
          return;
        }
        if (Date.now() - login.cfClickAt > 3500) {
          login.cfClickAt = Date.now();
          try {
            var cw = document.querySelectorAll('[id^="cf-chl-widget"], #challenge-stage, .cf-turnstile, iframe[src*="challenges.cloudflare.com"]');
            for (var ci = 0; ci < cw.length; ci++) {
              var elc = cw[ci];
              var rt = elc.shadowRoot || elc;
              var cbx = rt.querySelector && rt.querySelector('input[type="checkbox"], label');
              if (cbx) {
                log('challenge click', ci);
                try { cbx.click(); } catch (e1) {}
                break;
              }
            }
          } catch (e) {}
        }
        return;
      }

      if (onLogin) {
        var emailVisible = emailInput && visible(emailInput);
        if (!emailVisible) {
          var eb = findButton(['Continue with email', 'Continue with Email', 'Sign in with email']);
          if (eb && Date.now() - login.emailBtnAt > 3000) {
            login.emailBtnAt = Date.now();
            log('clicking continue with email');
            try { eb.click(); } catch (e) {}
          }
          return;
        }
        if (emailInput && login.target) submitLoginForm(emailInput);
        return;
      }

      if (handleCreateAccount()) return;

      if (path.indexOf('magic-link') >= 0 && !getComposer()) {
        var b = findButton(['Continue', 'Log in', 'Sign in', 'Accept']);
        if (b && login.onboardKey !== 'magic:' + href) {
          login.onboardKey = 'magic:' + href;
          try { b.click(); } catch (e) {}
        }
        return;
      }

      if (!getComposer()) onboardingStep();

      if (Date.now() - login.lastCheck > 2000) {
        login.lastCheck = Date.now();
        checkAccount();
      }
    } catch (e) {
      log('autoStep error', String(e && e.message || e).slice(0, 120));
    }
  }

  setInterval(autoStep, 1500);
  setTimeout(function () {
    crSend({ t: 'hello', href: location.href });
    autoStep();
  }, 400);
  return 'worker-ready';
})();
