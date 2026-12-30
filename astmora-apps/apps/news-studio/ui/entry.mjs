var qi = { exports: {} }, gu = {}, Vi = { exports: {} }, ie = {};
/**
* @license React
* react.production.min.js
*
* Copyright (c) Facebook, Inc. and its affiliates.
*
* This source code is licensed under the MIT license found in the
* LICENSE file in the root directory of this source tree.
*/
var iu = Symbol.for("react.element"), g0 = Symbol.for("react.portal"), b0 = Symbol.for("react.fragment"), y0 = Symbol.for("react.strict_mode"), v0 = Symbol.for("react.profiler"), F0 = Symbol.for("react.provider"), w0 = Symbol.for("react.context"), E0 = Symbol.for("react.forward_ref"), k0 = Symbol.for("react.suspense"), j0 = Symbol.for("react.memo"), C0 = Symbol.for("react.lazy"), bo = Symbol.iterator;
function N0(e) {
  return e === null || typeof e != "object" ? null : (e = bo && e[bo] || e["@@iterator"], typeof e == "function" ? e : null);
}
var Wi = { isMounted: function() {
  return !1;
}, enqueueForceUpdate: function() {
}, enqueueReplaceState: function() {
}, enqueueSetState: function() {
} }, Qi = Object.assign, Ki = {};
function rn(e, t, r) {
  this.props = e, this.context = t, this.refs = Ki, this.updater = r || Wi;
}
rn.prototype.isReactComponent = {}, rn.prototype.setState = function(e, t) {
  if (typeof e != "object" && typeof e != "function" && e != null) throw Error("setState(...): takes an object of state variables to update or a function which returns an object of state variables.");
  this.updater.enqueueSetState(this, e, t, "setState");
}, rn.prototype.forceUpdate = function(e) {
  this.updater.enqueueForceUpdate(this, e, "forceUpdate");
};
function Yi() {
}
Yi.prototype = rn.prototype;
function jl(e, t, r) {
  this.props = e, this.context = t, this.refs = Ki, this.updater = r || Wi;
}
var Ha = jl.prototype = new Yi();
Ha.constructor = jl, Qi(Ha, rn.prototype), Ha.isPureReactComponent = !0;
var yo = Array.isArray, Zi = Object.prototype.hasOwnProperty, Cl = { current: null }, Gi = { key: !0, ref: !0, __self: !0, __source: !0 };
function vo(e, t, r) {
  var u, a = {}, s = null, l = null;
  if (t != null) for (u in t.ref !== void 0 && (l = t.ref), t.key !== void 0 && (s = "" + t.key), t) Zi.call(t, u) && !Gi.hasOwnProperty(u) && (a[u] = t[u]);
  var o = arguments.length - 2;
  if (o === 1) a.children = r;
  else if (1 < o) {
    for (var i = Array(o), m = 0; m < o; m++) i[m] = arguments[m + 2];
    a.children = i;
  }
  if (e && e.defaultProps) for (u in o = e.defaultProps, o) a[u] === void 0 && (a[u] = o[u]);
  return { $$typeof: iu, type: e, key: s, ref: l, props: a, _owner: Cl.current };
}
function B0(e, t) {
  return { $$typeof: iu, type: e.type, key: t, ref: e.ref, props: e.props, _owner: e._owner };
}
function ks(e) {
  return typeof e == "object" && e !== null && e.$$typeof === iu;
}
function A0(e) {
  var t = { "=": "=0", ":": "=2" };
  return "$" + e.replace(/[=:]/g, function(r) {
    return t[r];
  });
}
var Fo = /\/+/g;
function Ua(e, t) {
  return typeof e == "object" && e !== null && e.key != null ? A0("" + e.key) : t.toString(36);
}
function Ru(e, t, r, u, a) {
  var s = typeof e;
  (s === "undefined" || s === "boolean") && (e = null);
  var l = !1;
  if (e === null) l = !0;
  else switch (s) {
    case "string":
    case "number":
      l = !0;
      break;
    case "object":
      switch (e.$$typeof) {
        case iu:
        case g0:
          l = !0;
      }
  }
  if (l) return l = e, a = a(l), e = u === "" ? "." + Ua(l, 0) : u, yo(a) ? (r = "", e != null && (r = e.replace(Fo, "$&/") + "/"), Ru(a, t, r, "", function(m) {
    return m;
  })) : a != null && (ks(a) && (a = B0(a, r + (!a.key || l && l.key === a.key ? "" : ("" + a.key).replace(Fo, "$&/") + "/") + e)), t.push(a)), 1;
  if (l = 0, u = u === "" ? "." : u + ":", yo(e)) for (var o = 0; o < e.length; o++) {
    s = e[o];
    var i = u + Ua(s, o);
    l += Ru(s, t, r, i, a);
  }
  else if (i = N0(e), typeof i == "function") for (e = i.call(e), o = 0; !(s = e.next()).done; ) s = s.value, i = u + Ua(s, o++), l += Ru(s, t, r, i, a);
  else if (s === "object") throw t = String(e), Error("Objects are not valid as a React child (found: " + (t === "[object Object]" ? "object with keys {" + Object.keys(e).join(", ") + "}" : t) + "). If you meant to render a collection of children, use an array instead.");
  return l;
}
function bu(e, t, r) {
  if (e == null) return e;
  var u = [], a = 0;
  return Ru(e, u, "", "", function(s) {
    return t.call(r, s, a++);
  }), u;
}
function D0(e) {
  if (e._status === -1) {
    var t = e._result;
    t = t(), t.then(function(r) {
      (e._status === 0 || e._status === -1) && (e._status = 1, e._result = r);
    }, function(r) {
      (e._status === 0 || e._status === -1) && (e._status = 2, e._result = r);
    }), e._status === -1 && (e._status = 0, e._result = t);
  }
  if (e._status === 1) return e._result.default;
  throw e._result;
}
var Je = { current: null }, Ou = { transition: null }, _0 = { ReactCurrentDispatcher: Je, ReactCurrentBatchConfig: Ou, ReactCurrentOwner: Cl };
function wo() {
  throw Error("act(...) is not supported in production builds of React.");
}
ie.Children = { map: bu, forEach: function(e, t, r) {
  bu(e, function() {
    t.apply(this, arguments);
  }, r);
}, count: function(e) {
  var t = 0;
  return bu(e, function() {
    t++;
  }), t;
}, toArray: function(e) {
  return bu(e, function(t) {
    return t;
  }) || [];
}, only: function(e) {
  if (!ks(e)) throw Error("React.Children.only expected to receive a single React element child.");
  return e;
} }, ie.Component = rn, ie.Fragment = b0, ie.Profiler = v0, ie.PureComponent = jl, ie.StrictMode = y0, ie.Suspense = k0, ie.__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED = _0, ie.act = wo, ie.cloneElement = function(e, t, r) {
  if (e == null) throw Error("React.cloneElement(...): The argument must be a React element, but you passed " + e + ".");
  var u = Qi({}, e.props), a = e.key, s = e.ref, l = e._owner;
  if (t != null) {
    if (t.ref !== void 0 && (s = t.ref, l = Cl.current), t.key !== void 0 && (a = "" + t.key), e.type && e.type.defaultProps) var o = e.type.defaultProps;
    for (i in t) Zi.call(t, i) && !Gi.hasOwnProperty(i) && (u[i] = t[i] === void 0 && o !== void 0 ? o[i] : t[i]);
  }
  var i = arguments.length - 2;
  if (i === 1) u.children = r;
  else if (1 < i) {
    o = Array(i);
    for (var m = 0; m < i; m++) o[m] = arguments[m + 2];
    u.children = o;
  }
  return { $$typeof: iu, type: e.type, key: a, ref: s, props: u, _owner: l };
}, ie.createContext = function(e) {
  return e = { $$typeof: w0, _currentValue: e, _currentValue2: e, _threadCount: 0, Provider: null, Consumer: null, _defaultValue: null, _globalName: null }, e.Provider = { $$typeof: F0, _context: e }, e.Consumer = e;
}, ie.createElement = vo, ie.createFactory = function(e) {
  var t = vo.bind(null, e);
  return t.type = e, t;
}, ie.createRef = function() {
  return { current: null };
}, ie.forwardRef = function(e) {
  return { $$typeof: E0, render: e };
}, ie.isValidElement = ks, ie.lazy = function(e) {
  return { $$typeof: C0, _payload: { _status: -1, _result: e }, _init: D0 };
}, ie.memo = function(e, t) {
  return { $$typeof: j0, type: e, compare: t === void 0 ? null : t };
}, ie.startTransition = function(e) {
  var t = Ou.transition;
  Ou.transition = {};
  try {
    e();
  } finally {
    Ou.transition = t;
  }
}, ie.unstable_act = wo, ie.useCallback = function(e, t) {
  return Je.current.useCallback(e, t);
}, ie.useContext = function(e) {
  return Je.current.useContext(e);
}, ie.useDebugValue = function() {
}, ie.useDeferredValue = function(e) {
  return Je.current.useDeferredValue(e);
}, ie.useEffect = function(e, t) {
  return Je.current.useEffect(e, t);
}, ie.useId = function() {
  return Je.current.useId();
}, ie.useImperativeHandle = function(e, t, r) {
  return Je.current.useImperativeHandle(e, t, r);
}, ie.useInsertionEffect = function(e, t) {
  return Je.current.useInsertionEffect(e, t);
}, ie.useLayoutEffect = function(e, t) {
  return Je.current.useLayoutEffect(e, t);
}, ie.useMemo = function(e, t) {
  return Je.current.useMemo(e, t);
}, ie.useReducer = function(e, t, r) {
  return Je.current.useReducer(e, t, r);
}, ie.useRef = function(e) {
  return Je.current.useRef(e);
}, ie.useState = function(e) {
  return Je.current.useState(e);
}, ie.useSyncExternalStore = function(e, t, r) {
  return Je.current.useSyncExternalStore(e, t, r);
}, ie.useTransition = function() {
  return Je.current.useTransition();
}, ie.version = "18.3.1", Vi.exports = ie;
var b = Vi.exports;
/**
* @license React
* react-jsx-runtime.production.min.js
*
* Copyright (c) Facebook, Inc. and its affiliates.
*
* This source code is licensed under the MIT license found in the
* LICENSE file in the root directory of this source tree.
*/
var S0 = b, M0 = Symbol.for("react.element"), $0 = Symbol.for("react.fragment"), L0 = Object.prototype.hasOwnProperty, z0 = S0.__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED.ReactCurrentOwner, P0 = { key: !0, ref: !0, __self: !0, __source: !0 };
function Eo(e, t, r) {
  var u, a = {}, s = null, l = null;
  r !== void 0 && (s = "" + r), t.key !== void 0 && (s = "" + t.key), t.ref !== void 0 && (l = t.ref);
  for (u in t) L0.call(t, u) && !P0.hasOwnProperty(u) && (a[u] = t[u]);
  if (e && e.defaultProps) for (u in t = e.defaultProps, t) a[u] === void 0 && (a[u] = t[u]);
  return { $$typeof: M0, type: e, key: s, ref: l, props: a, _owner: z0.current };
}
gu.Fragment = $0, gu.jsx = Eo, gu.jsxs = Eo, qi.exports = gu;
var n = qi.exports, Xi = { exports: {} }, ct = {}, Ji = { exports: {} }, ko = {};
/**
* @license React
* scheduler.production.min.js
*
* Copyright (c) Facebook, Inc. and its affiliates.
*
* This source code is licensed under the MIT license found in the
* LICENSE file in the root directory of this source tree.
*/
(function(e) {
  function t(D, R) {
    var O = D.length;
    D.push(R);
    e: for (; 0 < O; ) {
      var I = O - 1 >>> 1, te = D[I];
      if (0 < a(te, R)) D[I] = R, D[O] = te, O = I;
      else break e;
    }
  }
  function r(D) {
    return D.length === 0 ? null : D[0];
  }
  function u(D) {
    if (D.length === 0) return null;
    var R = D[0], O = D.pop();
    if (O !== R) {
      D[0] = O;
      e: for (var I = 0, te = D.length, re = te >>> 1; I < re; ) {
        var fe = 2 * (I + 1) - 1, se = D[fe], ge = fe + 1, Ae = D[ge];
        if (0 > a(se, O)) ge < te && 0 > a(Ae, se) ? (D[I] = Ae, D[ge] = O, I = ge) : (D[I] = se, D[fe] = O, I = fe);
        else if (ge < te && 0 > a(Ae, O)) D[I] = Ae, D[ge] = O, I = ge;
        else break e;
      }
    }
    return R;
  }
  function a(D, R) {
    var O = D.sortIndex - R.sortIndex;
    return O !== 0 ? O : D.id - R.id;
  }
  if (typeof performance == "object" && typeof performance.now == "function") {
    var s = performance;
    e.unstable_now = function() {
      return s.now();
    };
  } else {
    var l = Date, o = l.now();
    e.unstable_now = function() {
      return l.now() - o;
    };
  }
  var i = [], m = [], F = 1, v = null, g = 3, j = !1, B = !1, x = !1, $ = typeof setTimeout == "function" ? setTimeout : null, p = typeof clearTimeout == "function" ? clearTimeout : null, d = typeof setImmediate < "u" ? setImmediate : null;
  typeof navigator < "u" && navigator.scheduling !== void 0 && navigator.scheduling.isInputPending !== void 0 && navigator.scheduling.isInputPending.bind(navigator.scheduling);
  function c(D) {
    for (var R = r(m); R !== null; ) {
      if (R.callback === null) u(m);
      else if (R.startTime <= D) u(m), R.sortIndex = R.expirationTime, t(i, R);
      else break;
      R = r(m);
    }
  }
  function k(D) {
    if (x = !1, c(D), !B) if (r(i) !== null) B = !0, E(S);
    else {
      var R = r(m);
      R !== null && G(k, R.startTime - D);
    }
  }
  function S(D, R) {
    B = !1, x && (x = !1, p(T), T = -1), j = !0;
    var O = g;
    try {
      for (c(R), v = r(i); v !== null && (!(v.expirationTime > R) || D && !C()); ) {
        var I = v.callback;
        if (typeof I == "function") {
          v.callback = null, g = v.priorityLevel;
          var te = I(v.expirationTime <= R);
          R = e.unstable_now(), typeof te == "function" ? v.callback = te : v === r(i) && u(i), c(R);
        } else u(i);
        v = r(i);
      }
      if (v !== null) var re = !0;
      else {
        var fe = r(m);
        fe !== null && G(k, fe.startTime - R), re = !1;
      }
      return re;
    } finally {
      v = null, g = O, j = !1;
    }
  }
  var w = !1, _ = null, T = -1, P = 5, H = -1;
  function C() {
    return !(e.unstable_now() - H < P);
  }
  function Q() {
    if (_ !== null) {
      var D = e.unstable_now();
      H = D;
      var R = !0;
      try {
        R = _(!0, D);
      } finally {
        R ? oe() : (w = !1, _ = null);
      }
    } else w = !1;
  }
  var oe;
  if (typeof d == "function") oe = function() {
    d(Q);
  };
  else if (typeof MessageChannel < "u") {
    var ce = new MessageChannel(), ue = ce.port2;
    ce.port1.onmessage = Q, oe = function() {
      ue.postMessage(null);
    };
  } else oe = function() {
    $(Q, 0);
  };
  function E(D) {
    _ = D, w || (w = !0, oe());
  }
  function G(D, R) {
    T = $(function() {
      D(e.unstable_now());
    }, R);
  }
  e.unstable_IdlePriority = 5, e.unstable_ImmediatePriority = 1, e.unstable_LowPriority = 4, e.unstable_NormalPriority = 3, e.unstable_Profiling = null, e.unstable_UserBlockingPriority = 2, e.unstable_cancelCallback = function(D) {
    D.callback = null;
  }, e.unstable_continueExecution = function() {
    B || j || (B = !0, E(S));
  }, e.unstable_forceFrameRate = function(D) {
    0 > D || 125 < D ? console.error("forceFrameRate takes a positive int between 0 and 125, forcing frame rates higher than 125 fps is not supported") : P = 0 < D ? Math.floor(1e3 / D) : 5;
  }, e.unstable_getCurrentPriorityLevel = function() {
    return g;
  }, e.unstable_getFirstCallbackNode = function() {
    return r(i);
  }, e.unstable_next = function(D) {
    switch (g) {
      case 1:
      case 2:
      case 3:
        var R = 3;
        break;
      default:
        R = g;
    }
    var O = g;
    g = R;
    try {
      return D();
    } finally {
      g = O;
    }
  }, e.unstable_pauseExecution = function() {
  }, e.unstable_requestPaint = function() {
  }, e.unstable_runWithPriority = function(D, R) {
    switch (D) {
      case 1:
      case 2:
      case 3:
      case 4:
      case 5:
        break;
      default:
        D = 3;
    }
    var O = g;
    g = D;
    try {
      return R();
    } finally {
      g = O;
    }
  }, e.unstable_scheduleCallback = function(D, R, O) {
    var I = e.unstable_now();
    switch (typeof O == "object" && O !== null ? (O = O.delay, O = typeof O == "number" && 0 < O ? I + O : I) : O = I, D) {
      case 1:
        var te = -1;
        break;
      case 2:
        te = 250;
        break;
      case 5:
        te = 1073741823;
        break;
      case 4:
        te = 1e4;
        break;
      default:
        te = 5e3;
    }
    return te = O + te, D = { id: F++, callback: R, priorityLevel: D, startTime: O, expirationTime: te, sortIndex: -1 }, O > I ? (D.sortIndex = O, t(m, D), r(i) === null && D === r(m) && (x ? (p(T), T = -1) : x = !0, G(k, O - I))) : (D.sortIndex = te, t(i, D), B || j || (B = !0, E(S))), D;
  }, e.unstable_shouldYield = C, e.unstable_wrapCallback = function(D) {
    var R = g;
    return function() {
      var O = g;
      g = R;
      try {
        return D.apply(this, arguments);
      } finally {
        g = O;
      }
    };
  };
})(ko), Ji.exports = ko;
var T0 = Ji.exports;
/**
* @license React
* react-dom.production.min.js
*
* Copyright (c) Facebook, Inc. and its affiliates.
*
* This source code is licensed under the MIT license found in the
* LICENSE file in the root directory of this source tree.
*/
var I0 = b, ft = T0;
function L(e) {
  for (var t = "https://reactjs.org/docs/error-decoder.html?invariant=" + e, r = 1; r < arguments.length; r++) t += "&args[]=" + encodeURIComponent(arguments[r]);
  return "Minified React error #" + e + "; visit " + t + " for the full message or use the non-minified dev environment for full errors and additional helpful warnings.";
}
var ec = /* @__PURE__ */ new Set(), Un = {};
function Fr(e, t) {
  Hr(e, t), Hr(e + "Capture", t);
}
function Hr(e, t) {
  for (Un[e] = t, e = 0; e < t.length; e++) ec.add(t[e]);
}
var qt = !(typeof window > "u" || typeof window.document > "u" || typeof window.document.createElement > "u"), js = Object.prototype.hasOwnProperty, R0 = /^[:A-Z_a-z\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD][:A-Z_a-z\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD\-.0-9\u00B7\u0300-\u036F\u203F-\u2040]*$/, jo = {}, Co = {};
function O0(e) {
  return js.call(Co, e) ? !0 : js.call(jo, e) ? !1 : R0.test(e) ? Co[e] = !0 : (jo[e] = !0, !1);
}
function H0(e, t, r, u) {
  if (r !== null && r.type === 0) return !1;
  switch (typeof t) {
    case "function":
    case "symbol":
      return !0;
    case "boolean":
      return u ? !1 : r !== null ? !r.acceptsBooleans : (e = e.toLowerCase().slice(0, 5), e !== "data-" && e !== "aria-");
    default:
      return !1;
  }
}
function U0(e, t, r, u) {
  if (t === null || typeof t > "u" || H0(e, t, r, u)) return !0;
  if (u) return !1;
  if (r !== null) switch (r.type) {
    case 3:
      return !t;
    case 4:
      return t === !1;
    case 5:
      return isNaN(t);
    case 6:
      return isNaN(t) || 1 > t;
  }
  return !1;
}
function et(e, t, r, u, a, s, l) {
  this.acceptsBooleans = t === 2 || t === 3 || t === 4, this.attributeName = u, this.attributeNamespace = a, this.mustUseProperty = r, this.propertyName = e, this.type = t, this.sanitizeURL = s, this.removeEmptyString = l;
}
var Ve = {};
"children dangerouslySetInnerHTML defaultValue defaultChecked innerHTML suppressContentEditableWarning suppressHydrationWarning style".split(" ").forEach(function(e) {
  Ve[e] = new et(e, 0, !1, e, null, !1, !1);
}), [["acceptCharset", "accept-charset"], ["className", "class"], ["htmlFor", "for"], ["httpEquiv", "http-equiv"]].forEach(function(e) {
  var t = e[0];
  Ve[t] = new et(t, 1, !1, e[1], null, !1, !1);
}), ["contentEditable", "draggable", "spellCheck", "value"].forEach(function(e) {
  Ve[e] = new et(e, 2, !1, e.toLowerCase(), null, !1, !1);
}), ["autoReverse", "externalResourcesRequired", "focusable", "preserveAlpha"].forEach(function(e) {
  Ve[e] = new et(e, 2, !1, e, null, !1, !1);
}), "allowFullScreen async autoFocus autoPlay controls default defer disabled disablePictureInPicture disableRemotePlayback formNoValidate hidden loop noModule noValidate open playsInline readOnly required reversed scoped seamless itemScope".split(" ").forEach(function(e) {
  Ve[e] = new et(e, 3, !1, e.toLowerCase(), null, !1, !1);
}), ["checked", "multiple", "muted", "selected"].forEach(function(e) {
  Ve[e] = new et(e, 3, !0, e, null, !1, !1);
}), ["capture", "download"].forEach(function(e) {
  Ve[e] = new et(e, 4, !1, e, null, !1, !1);
}), ["cols", "rows", "size", "span"].forEach(function(e) {
  Ve[e] = new et(e, 6, !1, e, null, !1, !1);
}), ["rowSpan", "start"].forEach(function(e) {
  Ve[e] = new et(e, 5, !1, e.toLowerCase(), null, !1, !1);
});
var qa = /[\-:]([a-z])/g;
function Va(e) {
  return e[1].toUpperCase();
}
"accent-height alignment-baseline arabic-form baseline-shift cap-height clip-path clip-rule color-interpolation color-interpolation-filters color-profile color-rendering dominant-baseline enable-background fill-opacity fill-rule flood-color flood-opacity font-family font-size font-size-adjust font-stretch font-style font-variant font-weight glyph-name glyph-orientation-horizontal glyph-orientation-vertical horiz-adv-x horiz-origin-x image-rendering letter-spacing lighting-color marker-end marker-mid marker-start overline-position overline-thickness paint-order panose-1 pointer-events rendering-intent shape-rendering stop-color stop-opacity strikethrough-position strikethrough-thickness stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit stroke-opacity stroke-width text-anchor text-decoration text-rendering underline-position underline-thickness unicode-bidi unicode-range units-per-em v-alphabetic v-hanging v-ideographic v-mathematical vector-effect vert-adv-y vert-origin-x vert-origin-y word-spacing writing-mode xmlns:xlink x-height".split(" ").forEach(function(e) {
  var t = e.replace(qa, Va);
  Ve[t] = new et(t, 1, !1, e, null, !1, !1);
}), "xlink:actuate xlink:arcrole xlink:role xlink:show xlink:title xlink:type".split(" ").forEach(function(e) {
  var t = e.replace(qa, Va);
  Ve[t] = new et(t, 1, !1, e, "http://www.w3.org/1999/xlink", !1, !1);
}), ["xml:base", "xml:lang", "xml:space"].forEach(function(e) {
  var t = e.replace(qa, Va);
  Ve[t] = new et(t, 1, !1, e, "http://www.w3.org/XML/1998/namespace", !1, !1);
}), ["tabIndex", "crossOrigin"].forEach(function(e) {
  Ve[e] = new et(e, 1, !1, e.toLowerCase(), null, !1, !1);
}), Ve.xlinkHref = new et("xlinkHref", 1, !1, "xlink:href", "http://www.w3.org/1999/xlink", !0, !1), ["src", "href", "action", "formAction"].forEach(function(e) {
  Ve[e] = new et(e, 1, !1, e.toLowerCase(), null, !0, !0);
});
function Nl(e, t, r, u) {
  var a = Ve.hasOwnProperty(t) ? Ve[t] : null;
  (a !== null ? a.type !== 0 : u || !(2 < t.length) || t[0] !== "o" && t[0] !== "O" || t[1] !== "n" && t[1] !== "N") && (U0(t, r, a, u) && (r = null), u || a === null ? O0(t) && (r === null ? e.removeAttribute(t) : e.setAttribute(t, "" + r)) : a.mustUseProperty ? e[a.propertyName] = r === null ? a.type === 3 ? !1 : "" : r : (t = a.attributeName, u = a.attributeNamespace, r === null ? e.removeAttribute(t) : (a = a.type, r = a === 3 || a === 4 && r === !0 ? "" : "" + r, u ? e.setAttributeNS(u, t, r) : e.setAttribute(t, r))));
}
var Kt = I0.__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED, yu = Symbol.for("react.element"), Ur = Symbol.for("react.portal"), qr = Symbol.for("react.fragment"), Bl = Symbol.for("react.strict_mode"), Cs = Symbol.for("react.profiler"), tc = Symbol.for("react.provider"), rc = Symbol.for("react.context"), Al = Symbol.for("react.forward_ref"), Ns = Symbol.for("react.suspense"), Bs = Symbol.for("react.suspense_list"), Dl = Symbol.for("react.memo"), Xt = Symbol.for("react.lazy"), nc = Symbol.for("react.offscreen"), No = Symbol.iterator;
function Fn(e) {
  return e === null || typeof e != "object" ? null : (e = No && e[No] || e["@@iterator"], typeof e == "function" ? e : null);
}
var Be = Object.assign, Wa;
function Dn(e) {
  if (Wa === void 0) try {
    throw Error();
  } catch (r) {
    var t = r.stack.trim().match(/\n( *(at )?)/);
    Wa = t && t[1] || "";
  }
  return `
` + Wa + e;
}
var Qa = !1;
function Ka(e, t) {
  if (!e || Qa) return "";
  Qa = !0;
  var r = Error.prepareStackTrace;
  Error.prepareStackTrace = void 0;
  try {
    if (t) if (t = function() {
      throw Error();
    }, Object.defineProperty(t.prototype, "props", { set: function() {
      throw Error();
    } }), typeof Reflect == "object" && Reflect.construct) {
      try {
        Reflect.construct(t, []);
      } catch (m) {
        var u = m;
      }
      Reflect.construct(e, [], t);
    } else {
      try {
        t.call();
      } catch (m) {
        u = m;
      }
      e.call(t.prototype);
    }
    else {
      try {
        throw Error();
      } catch (m) {
        u = m;
      }
      e();
    }
  } catch (m) {
    if (m && u && typeof m.stack == "string") {
      for (var a = m.stack.split(`
`), s = u.stack.split(`
`), l = a.length - 1, o = s.length - 1; 1 <= l && 0 <= o && a[l] !== s[o]; ) o--;
      for (; 1 <= l && 0 <= o; l--, o--) if (a[l] !== s[o]) {
        if (l !== 1 || o !== 1) do
          if (l--, o--, 0 > o || a[l] !== s[o]) {
            var i = `
` + a[l].replace(" at new ", " at ");
            return e.displayName && i.includes("<anonymous>") && (i = i.replace("<anonymous>", e.displayName)), i;
          }
        while (1 <= l && 0 <= o);
        break;
      }
    }
  } finally {
    Qa = !1, Error.prepareStackTrace = r;
  }
  return (e = e ? e.displayName || e.name : "") ? Dn(e) : "";
}
function q0(e) {
  switch (e.tag) {
    case 5:
      return Dn(e.type);
    case 16:
      return Dn("Lazy");
    case 13:
      return Dn("Suspense");
    case 19:
      return Dn("SuspenseList");
    case 0:
    case 2:
    case 15:
      return e = Ka(e.type, !1), e;
    case 11:
      return e = Ka(e.type.render, !1), e;
    case 1:
      return e = Ka(e.type, !0), e;
    default:
      return "";
  }
}
function As(e) {
  if (e == null) return null;
  if (typeof e == "function") return e.displayName || e.name || null;
  if (typeof e == "string") return e;
  switch (e) {
    case qr:
      return "Fragment";
    case Ur:
      return "Portal";
    case Cs:
      return "Profiler";
    case Bl:
      return "StrictMode";
    case Ns:
      return "Suspense";
    case Bs:
      return "SuspenseList";
  }
  if (typeof e == "object") switch (e.$$typeof) {
    case rc:
      return (e.displayName || "Context") + ".Consumer";
    case tc:
      return (e._context.displayName || "Context") + ".Provider";
    case Al:
      var t = e.render;
      return e = e.displayName, e || (e = t.displayName || t.name || "", e = e !== "" ? "ForwardRef(" + e + ")" : "ForwardRef"), e;
    case Dl:
      return t = e.displayName || null, t !== null ? t : As(e.type) || "Memo";
    case Xt:
      t = e._payload, e = e._init;
      try {
        return As(e(t));
      } catch {
      }
  }
  return null;
}
function V0(e) {
  var t = e.type;
  switch (e.tag) {
    case 24:
      return "Cache";
    case 9:
      return (t.displayName || "Context") + ".Consumer";
    case 10:
      return (t._context.displayName || "Context") + ".Provider";
    case 18:
      return "DehydratedFragment";
    case 11:
      return e = t.render, e = e.displayName || e.name || "", t.displayName || (e !== "" ? "ForwardRef(" + e + ")" : "ForwardRef");
    case 7:
      return "Fragment";
    case 5:
      return t;
    case 4:
      return "Portal";
    case 3:
      return "Root";
    case 6:
      return "Text";
    case 16:
      return As(t);
    case 8:
      return t === Bl ? "StrictMode" : "Mode";
    case 22:
      return "Offscreen";
    case 12:
      return "Profiler";
    case 21:
      return "Scope";
    case 13:
      return "Suspense";
    case 19:
      return "SuspenseList";
    case 25:
      return "TracingMarker";
    case 1:
    case 0:
    case 17:
    case 2:
    case 14:
    case 15:
      if (typeof t == "function") return t.displayName || t.name || null;
      if (typeof t == "string") return t;
  }
  return null;
}
function fr(e) {
  switch (typeof e) {
    case "boolean":
    case "number":
    case "string":
    case "undefined":
      return e;
    case "object":
      return e;
    default:
      return "";
  }
}
function uc(e) {
  var t = e.type;
  return (e = e.nodeName) && e.toLowerCase() === "input" && (t === "checkbox" || t === "radio");
}
function W0(e) {
  var t = uc(e) ? "checked" : "value", r = Object.getOwnPropertyDescriptor(e.constructor.prototype, t), u = "" + e[t];
  if (!e.hasOwnProperty(t) && typeof r < "u" && typeof r.get == "function" && typeof r.set == "function") {
    var a = r.get, s = r.set;
    return Object.defineProperty(e, t, { configurable: !0, get: function() {
      return a.call(this);
    }, set: function(l) {
      u = "" + l, s.call(this, l);
    } }), Object.defineProperty(e, t, { enumerable: r.enumerable }), { getValue: function() {
      return u;
    }, setValue: function(l) {
      u = "" + l;
    }, stopTracking: function() {
      e._valueTracker = null, delete e[t];
    } };
  }
}
function vu(e) {
  e._valueTracker || (e._valueTracker = W0(e));
}
function ac(e) {
  if (!e) return !1;
  var t = e._valueTracker;
  if (!t) return !0;
  var r = t.getValue(), u = "";
  return e && (u = uc(e) ? e.checked ? "true" : "false" : e.value), e = u, e !== r ? (t.setValue(e), !0) : !1;
}
function Ju(e) {
  if (e = e || (typeof document < "u" ? document : void 0), typeof e > "u") return null;
  try {
    return e.activeElement || e.body;
  } catch {
    return e.body;
  }
}
function Ds(e, t) {
  var r = t.checked;
  return Be({}, t, { defaultChecked: void 0, defaultValue: void 0, value: void 0, checked: r ?? e._wrapperState.initialChecked });
}
function Bo(e, t) {
  var r = t.defaultValue == null ? "" : t.defaultValue, u = t.checked != null ? t.checked : t.defaultChecked;
  r = fr(t.value != null ? t.value : r), e._wrapperState = { initialChecked: u, initialValue: r, controlled: t.type === "checkbox" || t.type === "radio" ? t.checked != null : t.value != null };
}
function sc(e, t) {
  t = t.checked, t != null && Nl(e, "checked", t, !1);
}
function _s(e, t) {
  sc(e, t);
  var r = fr(t.value), u = t.type;
  if (r != null) u === "number" ? (r === 0 && e.value === "" || e.value != r) && (e.value = "" + r) : e.value !== "" + r && (e.value = "" + r);
  else if (u === "submit" || u === "reset") {
    e.removeAttribute("value");
    return;
  }
  t.hasOwnProperty("value") ? Ss(e, t.type, r) : t.hasOwnProperty("defaultValue") && Ss(e, t.type, fr(t.defaultValue)), t.checked == null && t.defaultChecked != null && (e.defaultChecked = !!t.defaultChecked);
}
function Ao(e, t, r) {
  if (t.hasOwnProperty("value") || t.hasOwnProperty("defaultValue")) {
    var u = t.type;
    if (!(u !== "submit" && u !== "reset" || t.value !== void 0 && t.value !== null)) return;
    t = "" + e._wrapperState.initialValue, r || t === e.value || (e.value = t), e.defaultValue = t;
  }
  r = e.name, r !== "" && (e.name = ""), e.defaultChecked = !!e._wrapperState.initialChecked, r !== "" && (e.name = r);
}
function Ss(e, t, r) {
  (t !== "number" || Ju(e.ownerDocument) !== e) && (r == null ? e.defaultValue = "" + e._wrapperState.initialValue : e.defaultValue !== "" + r && (e.defaultValue = "" + r));
}
var _n = Array.isArray;
function nn(e, t, r, u) {
  if (e = e.options, t) {
    t = {};
    for (var a = 0; a < r.length; a++) t["$" + r[a]] = !0;
    for (r = 0; r < e.length; r++) a = t.hasOwnProperty("$" + e[r].value), e[r].selected !== a && (e[r].selected = a), a && u && (e[r].defaultSelected = !0);
  } else {
    for (r = "" + fr(r), t = null, a = 0; a < e.length; a++) {
      if (e[a].value === r) {
        e[a].selected = !0, u && (e[a].defaultSelected = !0);
        return;
      }
      t !== null || e[a].disabled || (t = e[a]);
    }
    t !== null && (t.selected = !0);
  }
}
function Ms(e, t) {
  if (t.dangerouslySetInnerHTML != null) throw Error(L(91));
  return Be({}, t, { value: void 0, defaultValue: void 0, children: "" + e._wrapperState.initialValue });
}
function Do(e, t) {
  var r = t.value;
  if (r == null) {
    if (r = t.children, t = t.defaultValue, r != null) {
      if (t != null) throw Error(L(92));
      if (_n(r)) {
        if (1 < r.length) throw Error(L(93));
        r = r[0];
      }
      t = r;
    }
    t == null && (t = ""), r = t;
  }
  e._wrapperState = { initialValue: fr(r) };
}
function lc(e, t) {
  var r = fr(t.value), u = fr(t.defaultValue);
  r != null && (r = "" + r, r !== e.value && (e.value = r), t.defaultValue == null && e.defaultValue !== r && (e.defaultValue = r)), u != null && (e.defaultValue = "" + u);
}
function _o(e) {
  var t = e.textContent;
  t === e._wrapperState.initialValue && t !== "" && t !== null && (e.value = t);
}
function oc(e) {
  switch (e) {
    case "svg":
      return "http://www.w3.org/2000/svg";
    case "math":
      return "http://www.w3.org/1998/Math/MathML";
    default:
      return "http://www.w3.org/1999/xhtml";
  }
}
function $s(e, t) {
  return e == null || e === "http://www.w3.org/1999/xhtml" ? oc(t) : e === "http://www.w3.org/2000/svg" && t === "foreignObject" ? "http://www.w3.org/1999/xhtml" : e;
}
var Fu, ic = function(e) {
  return typeof MSApp < "u" && MSApp.execUnsafeLocalFunction ? function(t, r, u, a) {
    MSApp.execUnsafeLocalFunction(function() {
      return e(t, r, u, a);
    });
  } : e;
}(function(e, t) {
  if (e.namespaceURI !== "http://www.w3.org/2000/svg" || "innerHTML" in e) e.innerHTML = t;
  else {
    for (Fu = Fu || document.createElement("div"), Fu.innerHTML = "<svg>" + t.valueOf().toString() + "</svg>", t = Fu.firstChild; e.firstChild; ) e.removeChild(e.firstChild);
    for (; t.firstChild; ) e.appendChild(t.firstChild);
  }
});
function qn(e, t) {
  if (t) {
    var r = e.firstChild;
    if (r && r === e.lastChild && r.nodeType === 3) {
      r.nodeValue = t;
      return;
    }
  }
  e.textContent = t;
}
var $n = { animationIterationCount: !0, aspectRatio: !0, borderImageOutset: !0, borderImageSlice: !0, borderImageWidth: !0, boxFlex: !0, boxFlexGroup: !0, boxOrdinalGroup: !0, columnCount: !0, columns: !0, flex: !0, flexGrow: !0, flexPositive: !0, flexShrink: !0, flexNegative: !0, flexOrder: !0, gridArea: !0, gridRow: !0, gridRowEnd: !0, gridRowSpan: !0, gridRowStart: !0, gridColumn: !0, gridColumnEnd: !0, gridColumnSpan: !0, gridColumnStart: !0, fontWeight: !0, lineClamp: !0, lineHeight: !0, opacity: !0, order: !0, orphans: !0, tabSize: !0, widows: !0, zIndex: !0, zoom: !0, fillOpacity: !0, floodOpacity: !0, stopOpacity: !0, strokeDasharray: !0, strokeDashoffset: !0, strokeMiterlimit: !0, strokeOpacity: !0, strokeWidth: !0 }, Q0 = ["Webkit", "ms", "Moz", "O"];
Object.keys($n).forEach(function(e) {
  Q0.forEach(function(t) {
    t = t + e.charAt(0).toUpperCase() + e.substring(1), $n[t] = $n[e];
  });
});
function cc(e, t, r) {
  return t == null || typeof t == "boolean" || t === "" ? "" : r || typeof t != "number" || t === 0 || $n.hasOwnProperty(e) && $n[e] ? ("" + t).trim() : t + "px";
}
function dc(e, t) {
  e = e.style;
  for (var r in t) if (t.hasOwnProperty(r)) {
    var u = r.indexOf("--") === 0, a = cc(r, t[r], u);
    r === "float" && (r = "cssFloat"), u ? e.setProperty(r, a) : e[r] = a;
  }
}
var K0 = Be({ menuitem: !0 }, { area: !0, base: !0, br: !0, col: !0, embed: !0, hr: !0, img: !0, input: !0, keygen: !0, link: !0, meta: !0, param: !0, source: !0, track: !0, wbr: !0 });
function Ls(e, t) {
  if (t) {
    if (K0[e] && (t.children != null || t.dangerouslySetInnerHTML != null)) throw Error(L(137, e));
    if (t.dangerouslySetInnerHTML != null) {
      if (t.children != null) throw Error(L(60));
      if (typeof t.dangerouslySetInnerHTML != "object" || !("__html" in t.dangerouslySetInnerHTML)) throw Error(L(61));
    }
    if (t.style != null && typeof t.style != "object") throw Error(L(62));
  }
}
function zs(e, t) {
  if (e.indexOf("-") === -1) return typeof t.is == "string";
  switch (e) {
    case "annotation-xml":
    case "color-profile":
    case "font-face":
    case "font-face-src":
    case "font-face-uri":
    case "font-face-format":
    case "font-face-name":
    case "missing-glyph":
      return !1;
    default:
      return !0;
  }
}
var Ps = null;
function _l(e) {
  return e = e.target || e.srcElement || window, e.correspondingUseElement && (e = e.correspondingUseElement), e.nodeType === 3 ? e.parentNode : e;
}
var Ts = null, un = null, an = null;
function So(e) {
  if (e = mu(e)) {
    if (typeof Ts != "function") throw Error(L(280));
    var t = e.stateNode;
    t && (t = Sa(t), Ts(e.stateNode, e.type, t));
  }
}
function mc(e) {
  un ? an ? an.push(e) : an = [e] : un = e;
}
function pc() {
  if (un) {
    var e = un, t = an;
    if (an = un = null, So(e), t) for (e = 0; e < t.length; e++) So(t[e]);
  }
}
function fc(e, t) {
  return e(t);
}
function xc() {
}
var Ya = !1;
function hc(e, t, r) {
  if (Ya) return e(t, r);
  Ya = !0;
  try {
    return fc(e, t, r);
  } finally {
    Ya = !1, (un !== null || an !== null) && (xc(), pc());
  }
}
function Vn(e, t) {
  var r = e.stateNode;
  if (r === null) return null;
  var u = Sa(r);
  if (u === null) return null;
  r = u[t];
  e: switch (t) {
    case "onClick":
    case "onClickCapture":
    case "onDoubleClick":
    case "onDoubleClickCapture":
    case "onMouseDown":
    case "onMouseDownCapture":
    case "onMouseMove":
    case "onMouseMoveCapture":
    case "onMouseUp":
    case "onMouseUpCapture":
    case "onMouseEnter":
      (u = !u.disabled) || (e = e.type, u = !(e === "button" || e === "input" || e === "select" || e === "textarea")), e = !u;
      break e;
    default:
      e = !1;
  }
  if (e) return null;
  if (r && typeof r != "function") throw Error(L(231, t, typeof r));
  return r;
}
var Is = !1;
if (qt) try {
  var wn = {};
  Object.defineProperty(wn, "passive", { get: function() {
    Is = !0;
  } }), window.addEventListener("test", wn, wn), window.removeEventListener("test", wn, wn);
} catch {
  Is = !1;
}
function Y0(e, t, r, u, a, s, l, o, i) {
  var m = Array.prototype.slice.call(arguments, 3);
  try {
    t.apply(r, m);
  } catch (F) {
    this.onError(F);
  }
}
var Ln = !1, ea = null, ta = !1, Rs = null, Z0 = { onError: function(e) {
  Ln = !0, ea = e;
} };
function G0(e, t, r, u, a, s, l, o, i) {
  Ln = !1, ea = null, Y0.apply(Z0, arguments);
}
function X0(e, t, r, u, a, s, l, o, i) {
  if (G0.apply(this, arguments), Ln) {
    if (Ln) {
      var m = ea;
      Ln = !1, ea = null;
    } else throw Error(L(198));
    ta || (ta = !0, Rs = m);
  }
}
function Ir(e) {
  var t = e, r = e;
  if (e.alternate) for (; t.return; ) t = t.return;
  else {
    e = t;
    do
      t = e, t.flags & 4098 && (r = t.return), e = t.return;
    while (e);
  }
  return t.tag === 3 ? r : null;
}
function gc(e) {
  if (e.tag === 13) {
    var t = e.memoizedState;
    if (t === null && (e = e.alternate, e !== null && (t = e.memoizedState)), t !== null) return t.dehydrated;
  }
  return null;
}
function Mo(e) {
  if (Ir(e) !== e) throw Error(L(188));
}
function J0(e) {
  var t = e.alternate;
  if (!t) {
    if (t = Ir(e), t === null) throw Error(L(188));
    return t !== e ? null : e;
  }
  for (var r = e, u = t; ; ) {
    var a = r.return;
    if (a === null) break;
    var s = a.alternate;
    if (s === null) {
      if (u = a.return, u !== null) {
        r = u;
        continue;
      }
      break;
    }
    if (a.child === s.child) {
      for (s = a.child; s; ) {
        if (s === r) return Mo(a), e;
        if (s === u) return Mo(a), t;
        s = s.sibling;
      }
      throw Error(L(188));
    }
    if (r.return !== u.return) r = a, u = s;
    else {
      for (var l = !1, o = a.child; o; ) {
        if (o === r) {
          l = !0, r = a, u = s;
          break;
        }
        if (o === u) {
          l = !0, u = a, r = s;
          break;
        }
        o = o.sibling;
      }
      if (!l) {
        for (o = s.child; o; ) {
          if (o === r) {
            l = !0, r = s, u = a;
            break;
          }
          if (o === u) {
            l = !0, u = s, r = a;
            break;
          }
          o = o.sibling;
        }
        if (!l) throw Error(L(189));
      }
    }
    if (r.alternate !== u) throw Error(L(190));
  }
  if (r.tag !== 3) throw Error(L(188));
  return r.stateNode.current === r ? e : t;
}
function bc(e) {
  return e = J0(e), e !== null ? yc(e) : null;
}
function yc(e) {
  if (e.tag === 5 || e.tag === 6) return e;
  for (e = e.child; e !== null; ) {
    var t = yc(e);
    if (t !== null) return t;
    e = e.sibling;
  }
  return null;
}
var vc = ft.unstable_scheduleCallback, $o = ft.unstable_cancelCallback, em = ft.unstable_shouldYield, tm = ft.unstable_requestPaint, Me = ft.unstable_now, rm = ft.unstable_getCurrentPriorityLevel, Sl = ft.unstable_ImmediatePriority, Fc = ft.unstable_UserBlockingPriority, ra = ft.unstable_NormalPriority, nm = ft.unstable_LowPriority, wc = ft.unstable_IdlePriority, Ba = null, Lt = null;
function um(e) {
  if (Lt && typeof Lt.onCommitFiberRoot == "function") try {
    Lt.onCommitFiberRoot(Ba, e, void 0, (e.current.flags & 128) === 128);
  } catch {
  }
}
var Nt = Math.clz32 ? Math.clz32 : lm, am = Math.log, sm = Math.LN2;
function lm(e) {
  return e >>>= 0, e === 0 ? 32 : 31 - (am(e) / sm | 0) | 0;
}
var wu = 64, Eu = 4194304;
function Sn(e) {
  switch (e & -e) {
    case 1:
      return 1;
    case 2:
      return 2;
    case 4:
      return 4;
    case 8:
      return 8;
    case 16:
      return 16;
    case 32:
      return 32;
    case 64:
    case 128:
    case 256:
    case 512:
    case 1024:
    case 2048:
    case 4096:
    case 8192:
    case 16384:
    case 32768:
    case 65536:
    case 131072:
    case 262144:
    case 524288:
    case 1048576:
    case 2097152:
      return e & 4194240;
    case 4194304:
    case 8388608:
    case 16777216:
    case 33554432:
    case 67108864:
      return e & 130023424;
    case 134217728:
      return 134217728;
    case 268435456:
      return 268435456;
    case 536870912:
      return 536870912;
    case 1073741824:
      return 1073741824;
    default:
      return e;
  }
}
function na(e, t) {
  var r = e.pendingLanes;
  if (r === 0) return 0;
  var u = 0, a = e.suspendedLanes, s = e.pingedLanes, l = r & 268435455;
  if (l !== 0) {
    var o = l & ~a;
    o !== 0 ? u = Sn(o) : (s &= l, s !== 0 && (u = Sn(s)));
  } else l = r & ~a, l !== 0 ? u = Sn(l) : s !== 0 && (u = Sn(s));
  if (u === 0) return 0;
  if (t !== 0 && t !== u && !(t & a) && (a = u & -u, s = t & -t, a >= s || a === 16 && (s & 4194240) !== 0)) return t;
  if (u & 4 && (u |= r & 16), t = e.entangledLanes, t !== 0) for (e = e.entanglements, t &= u; 0 < t; ) r = 31 - Nt(t), a = 1 << r, u |= e[r], t &= ~a;
  return u;
}
function om(e, t) {
  switch (e) {
    case 1:
    case 2:
    case 4:
      return t + 250;
    case 8:
    case 16:
    case 32:
    case 64:
    case 128:
    case 256:
    case 512:
    case 1024:
    case 2048:
    case 4096:
    case 8192:
    case 16384:
    case 32768:
    case 65536:
    case 131072:
    case 262144:
    case 524288:
    case 1048576:
    case 2097152:
      return t + 5e3;
    case 4194304:
    case 8388608:
    case 16777216:
    case 33554432:
    case 67108864:
      return -1;
    case 134217728:
    case 268435456:
    case 536870912:
    case 1073741824:
      return -1;
    default:
      return -1;
  }
}
function im(e, t) {
  for (var r = e.suspendedLanes, u = e.pingedLanes, a = e.expirationTimes, s = e.pendingLanes; 0 < s; ) {
    var l = 31 - Nt(s), o = 1 << l, i = a[l];
    i === -1 ? (!(o & r) || o & u) && (a[l] = om(o, t)) : i <= t && (e.expiredLanes |= o), s &= ~o;
  }
}
function Os(e) {
  return e = e.pendingLanes & -1073741825, e !== 0 ? e : e & 1073741824 ? 1073741824 : 0;
}
function Ec() {
  var e = wu;
  return wu <<= 1, !(wu & 4194240) && (wu = 64), e;
}
function Za(e) {
  for (var t = [], r = 0; 31 > r; r++) t.push(e);
  return t;
}
function cu(e, t, r) {
  e.pendingLanes |= t, t !== 536870912 && (e.suspendedLanes = 0, e.pingedLanes = 0), e = e.eventTimes, t = 31 - Nt(t), e[t] = r;
}
function cm(e, t) {
  var r = e.pendingLanes & ~t;
  e.pendingLanes = t, e.suspendedLanes = 0, e.pingedLanes = 0, e.expiredLanes &= t, e.mutableReadLanes &= t, e.entangledLanes &= t, t = e.entanglements;
  var u = e.eventTimes;
  for (e = e.expirationTimes; 0 < r; ) {
    var a = 31 - Nt(r), s = 1 << a;
    t[a] = 0, u[a] = -1, e[a] = -1, r &= ~s;
  }
}
function Ml(e, t) {
  var r = e.entangledLanes |= t;
  for (e = e.entanglements; r; ) {
    var u = 31 - Nt(r), a = 1 << u;
    a & t | e[u] & t && (e[u] |= t), r &= ~a;
  }
}
var he = 0;
function kc(e) {
  return e &= -e, 1 < e ? 4 < e ? e & 268435455 ? 16 : 536870912 : 4 : 1;
}
var jc, $l, Cc, Nc, Bc, Hs = !1, ku = [], ur = null, ar = null, sr = null, Wn = /* @__PURE__ */ new Map(), Qn = /* @__PURE__ */ new Map(), er = [], dm = "mousedown mouseup touchcancel touchend touchstart auxclick dblclick pointercancel pointerdown pointerup dragend dragstart drop compositionend compositionstart keydown keypress keyup input textInput copy cut paste click change contextmenu reset submit".split(" ");
function Lo(e, t) {
  switch (e) {
    case "focusin":
    case "focusout":
      ur = null;
      break;
    case "dragenter":
    case "dragleave":
      ar = null;
      break;
    case "mouseover":
    case "mouseout":
      sr = null;
      break;
    case "pointerover":
    case "pointerout":
      Wn.delete(t.pointerId);
      break;
    case "gotpointercapture":
    case "lostpointercapture":
      Qn.delete(t.pointerId);
  }
}
function En(e, t, r, u, a, s) {
  return e === null || e.nativeEvent !== s ? (e = { blockedOn: t, domEventName: r, eventSystemFlags: u, nativeEvent: s, targetContainers: [a] }, t !== null && (t = mu(t), t !== null && $l(t)), e) : (e.eventSystemFlags |= u, t = e.targetContainers, a !== null && t.indexOf(a) === -1 && t.push(a), e);
}
function mm(e, t, r, u, a) {
  switch (t) {
    case "focusin":
      return ur = En(ur, e, t, r, u, a), !0;
    case "dragenter":
      return ar = En(ar, e, t, r, u, a), !0;
    case "mouseover":
      return sr = En(sr, e, t, r, u, a), !0;
    case "pointerover":
      var s = a.pointerId;
      return Wn.set(s, En(Wn.get(s) || null, e, t, r, u, a)), !0;
    case "gotpointercapture":
      return s = a.pointerId, Qn.set(s, En(Qn.get(s) || null, e, t, r, u, a)), !0;
  }
  return !1;
}
function Ac(e) {
  var t = kr(e.target);
  if (t !== null) {
    var r = Ir(t);
    if (r !== null) {
      if (t = r.tag, t === 13) {
        if (t = gc(r), t !== null) {
          e.blockedOn = t, Bc(e.priority, function() {
            Cc(r);
          });
          return;
        }
      } else if (t === 3 && r.stateNode.current.memoizedState.isDehydrated) {
        e.blockedOn = r.tag === 3 ? r.stateNode.containerInfo : null;
        return;
      }
    }
  }
  e.blockedOn = null;
}
function Hu(e) {
  if (e.blockedOn !== null) return !1;
  for (var t = e.targetContainers; 0 < t.length; ) {
    var r = Us(e.domEventName, e.eventSystemFlags, t[0], e.nativeEvent);
    if (r === null) {
      r = e.nativeEvent;
      var u = new r.constructor(r.type, r);
      Ps = u, r.target.dispatchEvent(u), Ps = null;
    } else return t = mu(r), t !== null && $l(t), e.blockedOn = r, !1;
    t.shift();
  }
  return !0;
}
function zo(e, t, r) {
  Hu(e) && r.delete(t);
}
function pm() {
  Hs = !1, ur !== null && Hu(ur) && (ur = null), ar !== null && Hu(ar) && (ar = null), sr !== null && Hu(sr) && (sr = null), Wn.forEach(zo), Qn.forEach(zo);
}
function kn(e, t) {
  e.blockedOn === t && (e.blockedOn = null, Hs || (Hs = !0, ft.unstable_scheduleCallback(ft.unstable_NormalPriority, pm)));
}
function Kn(e) {
  function t(a) {
    return kn(a, e);
  }
  if (0 < ku.length) {
    kn(ku[0], e);
    for (var r = 1; r < ku.length; r++) {
      var u = ku[r];
      u.blockedOn === e && (u.blockedOn = null);
    }
  }
  for (ur !== null && kn(ur, e), ar !== null && kn(ar, e), sr !== null && kn(sr, e), Wn.forEach(t), Qn.forEach(t), r = 0; r < er.length; r++) u = er[r], u.blockedOn === e && (u.blockedOn = null);
  for (; 0 < er.length && (r = er[0], r.blockedOn === null); ) Ac(r), r.blockedOn === null && er.shift();
}
var sn = Kt.ReactCurrentBatchConfig, ua = !0;
function fm(e, t, r, u) {
  var a = he, s = sn.transition;
  sn.transition = null;
  try {
    he = 1, Ll(e, t, r, u);
  } finally {
    he = a, sn.transition = s;
  }
}
function xm(e, t, r, u) {
  var a = he, s = sn.transition;
  sn.transition = null;
  try {
    he = 4, Ll(e, t, r, u);
  } finally {
    he = a, sn.transition = s;
  }
}
function Ll(e, t, r, u) {
  if (ua) {
    var a = Us(e, t, r, u);
    if (a === null) ss(e, t, u, aa, r), Lo(e, u);
    else if (mm(a, e, t, r, u)) u.stopPropagation();
    else if (Lo(e, u), t & 4 && -1 < dm.indexOf(e)) {
      for (; a !== null; ) {
        var s = mu(a);
        if (s !== null && jc(s), s = Us(e, t, r, u), s === null && ss(e, t, u, aa, r), s === a) break;
        a = s;
      }
      a !== null && u.stopPropagation();
    } else ss(e, t, u, null, r);
  }
}
var aa = null;
function Us(e, t, r, u) {
  if (aa = null, e = _l(u), e = kr(e), e !== null) if (t = Ir(e), t === null) e = null;
  else if (r = t.tag, r === 13) {
    if (e = gc(t), e !== null) return e;
    e = null;
  } else if (r === 3) {
    if (t.stateNode.current.memoizedState.isDehydrated) return t.tag === 3 ? t.stateNode.containerInfo : null;
    e = null;
  } else t !== e && (e = null);
  return aa = e, null;
}
function Dc(e) {
  switch (e) {
    case "cancel":
    case "click":
    case "close":
    case "contextmenu":
    case "copy":
    case "cut":
    case "auxclick":
    case "dblclick":
    case "dragend":
    case "dragstart":
    case "drop":
    case "focusin":
    case "focusout":
    case "input":
    case "invalid":
    case "keydown":
    case "keypress":
    case "keyup":
    case "mousedown":
    case "mouseup":
    case "paste":
    case "pause":
    case "play":
    case "pointercancel":
    case "pointerdown":
    case "pointerup":
    case "ratechange":
    case "reset":
    case "resize":
    case "seeked":
    case "submit":
    case "touchcancel":
    case "touchend":
    case "touchstart":
    case "volumechange":
    case "change":
    case "selectionchange":
    case "textInput":
    case "compositionstart":
    case "compositionend":
    case "compositionupdate":
    case "beforeblur":
    case "afterblur":
    case "beforeinput":
    case "blur":
    case "fullscreenchange":
    case "focus":
    case "hashchange":
    case "popstate":
    case "select":
    case "selectstart":
      return 1;
    case "drag":
    case "dragenter":
    case "dragexit":
    case "dragleave":
    case "dragover":
    case "mousemove":
    case "mouseout":
    case "mouseover":
    case "pointermove":
    case "pointerout":
    case "pointerover":
    case "scroll":
    case "toggle":
    case "touchmove":
    case "wheel":
    case "mouseenter":
    case "mouseleave":
    case "pointerenter":
    case "pointerleave":
      return 4;
    case "message":
      switch (rm()) {
        case Sl:
          return 1;
        case Fc:
          return 4;
        case ra:
        case nm:
          return 16;
        case wc:
          return 536870912;
        default:
          return 16;
      }
    default:
      return 16;
  }
}
var rr = null, zl = null, Uu = null;
function _c() {
  if (Uu) return Uu;
  var e, t = zl, r = t.length, u, a = "value" in rr ? rr.value : rr.textContent, s = a.length;
  for (e = 0; e < r && t[e] === a[e]; e++) ;
  var l = r - e;
  for (u = 1; u <= l && t[r - u] === a[s - u]; u++) ;
  return Uu = a.slice(e, 1 < u ? 1 - u : void 0);
}
function qu(e) {
  var t = e.keyCode;
  return "charCode" in e ? (e = e.charCode, e === 0 && t === 13 && (e = 13)) : e = t, e === 10 && (e = 13), 32 <= e || e === 13 ? e : 0;
}
function ju() {
  return !0;
}
function Po() {
  return !1;
}
function xt(e) {
  function t(r, u, a, s, l) {
    this._reactName = r, this._targetInst = a, this.type = u, this.nativeEvent = s, this.target = l, this.currentTarget = null;
    for (var o in e) e.hasOwnProperty(o) && (r = e[o], this[o] = r ? r(s) : s[o]);
    return this.isDefaultPrevented = (s.defaultPrevented != null ? s.defaultPrevented : s.returnValue === !1) ? ju : Po, this.isPropagationStopped = Po, this;
  }
  return Be(t.prototype, { preventDefault: function() {
    this.defaultPrevented = !0;
    var r = this.nativeEvent;
    r && (r.preventDefault ? r.preventDefault() : typeof r.returnValue != "unknown" && (r.returnValue = !1), this.isDefaultPrevented = ju);
  }, stopPropagation: function() {
    var r = this.nativeEvent;
    r && (r.stopPropagation ? r.stopPropagation() : typeof r.cancelBubble != "unknown" && (r.cancelBubble = !0), this.isPropagationStopped = ju);
  }, persist: function() {
  }, isPersistent: ju }), t;
}
var bn = { eventPhase: 0, bubbles: 0, cancelable: 0, timeStamp: function(e) {
  return e.timeStamp || Date.now();
}, defaultPrevented: 0, isTrusted: 0 }, Pl = xt(bn), du = Be({}, bn, { view: 0, detail: 0 }), hm = xt(du), Ga, Xa, jn, Aa = Be({}, du, { screenX: 0, screenY: 0, clientX: 0, clientY: 0, pageX: 0, pageY: 0, ctrlKey: 0, shiftKey: 0, altKey: 0, metaKey: 0, getModifierState: Tl, button: 0, buttons: 0, relatedTarget: function(e) {
  return e.relatedTarget === void 0 ? e.fromElement === e.srcElement ? e.toElement : e.fromElement : e.relatedTarget;
}, movementX: function(e) {
  return "movementX" in e ? e.movementX : (e !== jn && (jn && e.type === "mousemove" ? (Ga = e.screenX - jn.screenX, Xa = e.screenY - jn.screenY) : Xa = Ga = 0, jn = e), Ga);
}, movementY: function(e) {
  return "movementY" in e ? e.movementY : Xa;
} }), To = xt(Aa), gm = Be({}, Aa, { dataTransfer: 0 }), bm = xt(gm), ym = Be({}, du, { relatedTarget: 0 }), Ja = xt(ym), vm = Be({}, bn, { animationName: 0, elapsedTime: 0, pseudoElement: 0 }), Fm = xt(vm), wm = Be({}, bn, { clipboardData: function(e) {
  return "clipboardData" in e ? e.clipboardData : window.clipboardData;
} }), Em = xt(wm), km = Be({}, bn, { data: 0 }), Io = xt(km), jm = { Esc: "Escape", Spacebar: " ", Left: "ArrowLeft", Up: "ArrowUp", Right: "ArrowRight", Down: "ArrowDown", Del: "Delete", Win: "OS", Menu: "ContextMenu", Apps: "ContextMenu", Scroll: "ScrollLock", MozPrintableKey: "Unidentified" }, Cm = { 8: "Backspace", 9: "Tab", 12: "Clear", 13: "Enter", 16: "Shift", 17: "Control", 18: "Alt", 19: "Pause", 20: "CapsLock", 27: "Escape", 32: " ", 33: "PageUp", 34: "PageDown", 35: "End", 36: "Home", 37: "ArrowLeft", 38: "ArrowUp", 39: "ArrowRight", 40: "ArrowDown", 45: "Insert", 46: "Delete", 112: "F1", 113: "F2", 114: "F3", 115: "F4", 116: "F5", 117: "F6", 118: "F7", 119: "F8", 120: "F9", 121: "F10", 122: "F11", 123: "F12", 144: "NumLock", 145: "ScrollLock", 224: "Meta" }, Nm = { Alt: "altKey", Control: "ctrlKey", Meta: "metaKey", Shift: "shiftKey" };
function Bm(e) {
  var t = this.nativeEvent;
  return t.getModifierState ? t.getModifierState(e) : (e = Nm[e]) ? !!t[e] : !1;
}
function Tl() {
  return Bm;
}
var Am = Be({}, du, { key: function(e) {
  if (e.key) {
    var t = jm[e.key] || e.key;
    if (t !== "Unidentified") return t;
  }
  return e.type === "keypress" ? (e = qu(e), e === 13 ? "Enter" : String.fromCharCode(e)) : e.type === "keydown" || e.type === "keyup" ? Cm[e.keyCode] || "Unidentified" : "";
}, code: 0, location: 0, ctrlKey: 0, shiftKey: 0, altKey: 0, metaKey: 0, repeat: 0, locale: 0, getModifierState: Tl, charCode: function(e) {
  return e.type === "keypress" ? qu(e) : 0;
}, keyCode: function(e) {
  return e.type === "keydown" || e.type === "keyup" ? e.keyCode : 0;
}, which: function(e) {
  return e.type === "keypress" ? qu(e) : e.type === "keydown" || e.type === "keyup" ? e.keyCode : 0;
} }), Dm = xt(Am), _m = Be({}, Aa, { pointerId: 0, width: 0, height: 0, pressure: 0, tangentialPressure: 0, tiltX: 0, tiltY: 0, twist: 0, pointerType: 0, isPrimary: 0 }), Ro = xt(_m), Sm = Be({}, du, { touches: 0, targetTouches: 0, changedTouches: 0, altKey: 0, metaKey: 0, ctrlKey: 0, shiftKey: 0, getModifierState: Tl }), Mm = xt(Sm), $m = Be({}, bn, { propertyName: 0, elapsedTime: 0, pseudoElement: 0 }), Lm = xt($m), zm = Be({}, Aa, { deltaX: function(e) {
  return "deltaX" in e ? e.deltaX : "wheelDeltaX" in e ? -e.wheelDeltaX : 0;
}, deltaY: function(e) {
  return "deltaY" in e ? e.deltaY : "wheelDeltaY" in e ? -e.wheelDeltaY : "wheelDelta" in e ? -e.wheelDelta : 0;
}, deltaZ: 0, deltaMode: 0 }), Pm = xt(zm), Tm = [9, 13, 27, 32], Il = qt && "CompositionEvent" in window, zn = null;
qt && "documentMode" in document && (zn = document.documentMode);
var Im = qt && "TextEvent" in window && !zn, Sc = qt && (!Il || zn && 8 < zn && 11 >= zn), Oo = " ", Ho = !1;
function Mc(e, t) {
  switch (e) {
    case "keyup":
      return Tm.indexOf(t.keyCode) !== -1;
    case "keydown":
      return t.keyCode !== 229;
    case "keypress":
    case "mousedown":
    case "focusout":
      return !0;
    default:
      return !1;
  }
}
function $c(e) {
  return e = e.detail, typeof e == "object" && "data" in e ? e.data : null;
}
var Vr = !1;
function Rm(e, t) {
  switch (e) {
    case "compositionend":
      return $c(t);
    case "keypress":
      return t.which !== 32 ? null : (Ho = !0, Oo);
    case "textInput":
      return e = t.data, e === Oo && Ho ? null : e;
    default:
      return null;
  }
}
function Om(e, t) {
  if (Vr) return e === "compositionend" || !Il && Mc(e, t) ? (e = _c(), Uu = zl = rr = null, Vr = !1, e) : null;
  switch (e) {
    case "paste":
      return null;
    case "keypress":
      if (!(t.ctrlKey || t.altKey || t.metaKey) || t.ctrlKey && t.altKey) {
        if (t.char && 1 < t.char.length) return t.char;
        if (t.which) return String.fromCharCode(t.which);
      }
      return null;
    case "compositionend":
      return Sc && t.locale !== "ko" ? null : t.data;
    default:
      return null;
  }
}
var Hm = { color: !0, date: !0, datetime: !0, "datetime-local": !0, email: !0, month: !0, number: !0, password: !0, range: !0, search: !0, tel: !0, text: !0, time: !0, url: !0, week: !0 };
function Uo(e) {
  var t = e && e.nodeName && e.nodeName.toLowerCase();
  return t === "input" ? !!Hm[e.type] : t === "textarea";
}
function Lc(e, t, r, u) {
  mc(u), t = sa(t, "onChange"), 0 < t.length && (r = new Pl("onChange", "change", null, r, u), e.push({ event: r, listeners: t }));
}
var Pn = null, Yn = null;
function Um(e) {
  Wc(e, 0);
}
function Da(e) {
  var t = Kr(e);
  if (ac(t)) return e;
}
function qm(e, t) {
  if (e === "change") return t;
}
var zc = !1;
if (qt) {
  var es;
  if (qt) {
    var ts = "oninput" in document;
    if (!ts) {
      var qo = document.createElement("div");
      qo.setAttribute("oninput", "return;"), ts = typeof qo.oninput == "function";
    }
    es = ts;
  } else es = !1;
  zc = es && (!document.documentMode || 9 < document.documentMode);
}
function Vo() {
  Pn && (Pn.detachEvent("onpropertychange", Pc), Yn = Pn = null);
}
function Pc(e) {
  if (e.propertyName === "value" && Da(Yn)) {
    var t = [];
    Lc(t, Yn, e, _l(e)), hc(Um, t);
  }
}
function Vm(e, t, r) {
  e === "focusin" ? (Vo(), Pn = t, Yn = r, Pn.attachEvent("onpropertychange", Pc)) : e === "focusout" && Vo();
}
function Wm(e) {
  if (e === "selectionchange" || e === "keyup" || e === "keydown") return Da(Yn);
}
function Qm(e, t) {
  if (e === "click") return Da(t);
}
function Km(e, t) {
  if (e === "input" || e === "change") return Da(t);
}
function Ym(e, t) {
  return e === t && (e !== 0 || 1 / e === 1 / t) || e !== e && t !== t;
}
var At = typeof Object.is == "function" ? Object.is : Ym;
function Zn(e, t) {
  if (At(e, t)) return !0;
  if (typeof e != "object" || e === null || typeof t != "object" || t === null) return !1;
  var r = Object.keys(e), u = Object.keys(t);
  if (r.length !== u.length) return !1;
  for (u = 0; u < r.length; u++) {
    var a = r[u];
    if (!js.call(t, a) || !At(e[a], t[a])) return !1;
  }
  return !0;
}
function Wo(e) {
  for (; e && e.firstChild; ) e = e.firstChild;
  return e;
}
function Qo(e, t) {
  var r = Wo(e);
  e = 0;
  for (var u; r; ) {
    if (r.nodeType === 3) {
      if (u = e + r.textContent.length, e <= t && u >= t) return { node: r, offset: t - e };
      e = u;
    }
    e: {
      for (; r; ) {
        if (r.nextSibling) {
          r = r.nextSibling;
          break e;
        }
        r = r.parentNode;
      }
      r = void 0;
    }
    r = Wo(r);
  }
}
function Tc(e, t) {
  return e && t ? e === t ? !0 : e && e.nodeType === 3 ? !1 : t && t.nodeType === 3 ? Tc(e, t.parentNode) : "contains" in e ? e.contains(t) : e.compareDocumentPosition ? !!(e.compareDocumentPosition(t) & 16) : !1 : !1;
}
function Ic() {
  for (var e = window, t = Ju(); t instanceof e.HTMLIFrameElement; ) {
    try {
      var r = typeof t.contentWindow.location.href == "string";
    } catch {
      r = !1;
    }
    if (r) e = t.contentWindow;
    else break;
    t = Ju(e.document);
  }
  return t;
}
function Rl(e) {
  var t = e && e.nodeName && e.nodeName.toLowerCase();
  return t && (t === "input" && (e.type === "text" || e.type === "search" || e.type === "tel" || e.type === "url" || e.type === "password") || t === "textarea" || e.contentEditable === "true");
}
function Zm(e) {
  var t = Ic(), r = e.focusedElem, u = e.selectionRange;
  if (t !== r && r && r.ownerDocument && Tc(r.ownerDocument.documentElement, r)) {
    if (u !== null && Rl(r)) {
      if (t = u.start, e = u.end, e === void 0 && (e = t), "selectionStart" in r) r.selectionStart = t, r.selectionEnd = Math.min(e, r.value.length);
      else if (e = (t = r.ownerDocument || document) && t.defaultView || window, e.getSelection) {
        e = e.getSelection();
        var a = r.textContent.length, s = Math.min(u.start, a);
        u = u.end === void 0 ? s : Math.min(u.end, a), !e.extend && s > u && (a = u, u = s, s = a), a = Qo(r, s);
        var l = Qo(r, u);
        a && l && (e.rangeCount !== 1 || e.anchorNode !== a.node || e.anchorOffset !== a.offset || e.focusNode !== l.node || e.focusOffset !== l.offset) && (t = t.createRange(), t.setStart(a.node, a.offset), e.removeAllRanges(), s > u ? (e.addRange(t), e.extend(l.node, l.offset)) : (t.setEnd(l.node, l.offset), e.addRange(t)));
      }
    }
    for (t = [], e = r; e = e.parentNode; ) e.nodeType === 1 && t.push({ element: e, left: e.scrollLeft, top: e.scrollTop });
    for (typeof r.focus == "function" && r.focus(), r = 0; r < t.length; r++) e = t[r], e.element.scrollLeft = e.left, e.element.scrollTop = e.top;
  }
}
var Gm = qt && "documentMode" in document && 11 >= document.documentMode, Wr = null, qs = null, Tn = null, Vs = !1;
function Ko(e, t, r) {
  var u = r.window === r ? r.document : r.nodeType === 9 ? r : r.ownerDocument;
  Vs || Wr == null || Wr !== Ju(u) || (u = Wr, "selectionStart" in u && Rl(u) ? u = { start: u.selectionStart, end: u.selectionEnd } : (u = (u.ownerDocument && u.ownerDocument.defaultView || window).getSelection(), u = { anchorNode: u.anchorNode, anchorOffset: u.anchorOffset, focusNode: u.focusNode, focusOffset: u.focusOffset }), Tn && Zn(Tn, u) || (Tn = u, u = sa(qs, "onSelect"), 0 < u.length && (t = new Pl("onSelect", "select", null, t, r), e.push({ event: t, listeners: u }), t.target = Wr)));
}
function Cu(e, t) {
  var r = {};
  return r[e.toLowerCase()] = t.toLowerCase(), r["Webkit" + e] = "webkit" + t, r["Moz" + e] = "moz" + t, r;
}
var Qr = { animationend: Cu("Animation", "AnimationEnd"), animationiteration: Cu("Animation", "AnimationIteration"), animationstart: Cu("Animation", "AnimationStart"), transitionend: Cu("Transition", "TransitionEnd") }, rs = {}, Rc = {};
qt && (Rc = document.createElement("div").style, "AnimationEvent" in window || (delete Qr.animationend.animation, delete Qr.animationiteration.animation, delete Qr.animationstart.animation), "TransitionEvent" in window || delete Qr.transitionend.transition);
function _a(e) {
  if (rs[e]) return rs[e];
  if (!Qr[e]) return e;
  var t = Qr[e], r;
  for (r in t) if (t.hasOwnProperty(r) && r in Rc) return rs[e] = t[r];
  return e;
}
var Oc = _a("animationend"), Hc = _a("animationiteration"), Uc = _a("animationstart"), qc = _a("transitionend"), Vc = /* @__PURE__ */ new Map(), Yo = "abort auxClick cancel canPlay canPlayThrough click close contextMenu copy cut drag dragEnd dragEnter dragExit dragLeave dragOver dragStart drop durationChange emptied encrypted ended error gotPointerCapture input invalid keyDown keyPress keyUp load loadedData loadedMetadata loadStart lostPointerCapture mouseDown mouseMove mouseOut mouseOver mouseUp paste pause play playing pointerCancel pointerDown pointerMove pointerOut pointerOver pointerUp progress rateChange reset resize seeked seeking stalled submit suspend timeUpdate touchCancel touchEnd touchStart volumeChange scroll toggle touchMove waiting wheel".split(" ");
function Gt(e, t) {
  Vc.set(e, t), Fr(t, [e]);
}
for (var ns = 0; ns < Yo.length; ns++) {
  var us = Yo[ns], Xm = us.toLowerCase(), Jm = us[0].toUpperCase() + us.slice(1);
  Gt(Xm, "on" + Jm);
}
Gt(Oc, "onAnimationEnd"), Gt(Hc, "onAnimationIteration"), Gt(Uc, "onAnimationStart"), Gt("dblclick", "onDoubleClick"), Gt("focusin", "onFocus"), Gt("focusout", "onBlur"), Gt(qc, "onTransitionEnd"), Hr("onMouseEnter", ["mouseout", "mouseover"]), Hr("onMouseLeave", ["mouseout", "mouseover"]), Hr("onPointerEnter", ["pointerout", "pointerover"]), Hr("onPointerLeave", ["pointerout", "pointerover"]), Fr("onChange", "change click focusin focusout input keydown keyup selectionchange".split(" ")), Fr("onSelect", "focusout contextmenu dragend focusin keydown keyup mousedown mouseup selectionchange".split(" ")), Fr("onBeforeInput", ["compositionend", "keypress", "textInput", "paste"]), Fr("onCompositionEnd", "compositionend focusout keydown keypress keyup mousedown".split(" ")), Fr("onCompositionStart", "compositionstart focusout keydown keypress keyup mousedown".split(" ")), Fr("onCompositionUpdate", "compositionupdate focusout keydown keypress keyup mousedown".split(" "));
var Mn = "abort canplay canplaythrough durationchange emptied encrypted ended error loadeddata loadedmetadata loadstart pause play playing progress ratechange resize seeked seeking stalled suspend timeupdate volumechange waiting".split(" "), ep = new Set("cancel close invalid load scroll toggle".split(" ").concat(Mn));
function Zo(e, t, r) {
  var u = e.type || "unknown-event";
  e.currentTarget = r, X0(u, t, void 0, e), e.currentTarget = null;
}
function Wc(e, t) {
  t = (t & 4) !== 0;
  for (var r = 0; r < e.length; r++) {
    var u = e[r], a = u.event;
    u = u.listeners;
    e: {
      var s = void 0;
      if (t) for (var l = u.length - 1; 0 <= l; l--) {
        var o = u[l], i = o.instance, m = o.currentTarget;
        if (o = o.listener, i !== s && a.isPropagationStopped()) break e;
        Zo(a, o, m), s = i;
      }
      else for (l = 0; l < u.length; l++) {
        if (o = u[l], i = o.instance, m = o.currentTarget, o = o.listener, i !== s && a.isPropagationStopped()) break e;
        Zo(a, o, m), s = i;
      }
    }
  }
  if (ta) throw e = Rs, ta = !1, Rs = null, e;
}
function Fe(e, t) {
  var r = t[Zs];
  r === void 0 && (r = t[Zs] = /* @__PURE__ */ new Set());
  var u = e + "__bubble";
  r.has(u) || (Qc(t, e, 2, !1), r.add(u));
}
function as(e, t, r) {
  var u = 0;
  t && (u |= 4), Qc(r, e, u, t);
}
var Nu = "_reactListening" + Math.random().toString(36).slice(2);
function Gn(e) {
  if (!e[Nu]) {
    e[Nu] = !0, ec.forEach(function(r) {
      r !== "selectionchange" && (ep.has(r) || as(r, !1, e), as(r, !0, e));
    });
    var t = e.nodeType === 9 ? e : e.ownerDocument;
    t === null || t[Nu] || (t[Nu] = !0, as("selectionchange", !1, t));
  }
}
function Qc(e, t, r, u) {
  switch (Dc(t)) {
    case 1:
      var a = fm;
      break;
    case 4:
      a = xm;
      break;
    default:
      a = Ll;
  }
  r = a.bind(null, t, r, e), a = void 0, !Is || t !== "touchstart" && t !== "touchmove" && t !== "wheel" || (a = !0), u ? a !== void 0 ? e.addEventListener(t, r, { capture: !0, passive: a }) : e.addEventListener(t, r, !0) : a !== void 0 ? e.addEventListener(t, r, { passive: a }) : e.addEventListener(t, r, !1);
}
function ss(e, t, r, u, a) {
  var s = u;
  if (!(t & 1) && !(t & 2) && u !== null) e: for (; ; ) {
    if (u === null) return;
    var l = u.tag;
    if (l === 3 || l === 4) {
      var o = u.stateNode.containerInfo;
      if (o === a || o.nodeType === 8 && o.parentNode === a) break;
      if (l === 4) for (l = u.return; l !== null; ) {
        var i = l.tag;
        if ((i === 3 || i === 4) && (i = l.stateNode.containerInfo, i === a || i.nodeType === 8 && i.parentNode === a)) return;
        l = l.return;
      }
      for (; o !== null; ) {
        if (l = kr(o), l === null) return;
        if (i = l.tag, i === 5 || i === 6) {
          u = s = l;
          continue e;
        }
        o = o.parentNode;
      }
    }
    u = u.return;
  }
  hc(function() {
    var m = s, F = _l(r), v = [];
    e: {
      var g = Vc.get(e);
      if (g !== void 0) {
        var j = Pl, B = e;
        switch (e) {
          case "keypress":
            if (qu(r) === 0) break e;
          case "keydown":
          case "keyup":
            j = Dm;
            break;
          case "focusin":
            B = "focus", j = Ja;
            break;
          case "focusout":
            B = "blur", j = Ja;
            break;
          case "beforeblur":
          case "afterblur":
            j = Ja;
            break;
          case "click":
            if (r.button === 2) break e;
          case "auxclick":
          case "dblclick":
          case "mousedown":
          case "mousemove":
          case "mouseup":
          case "mouseout":
          case "mouseover":
          case "contextmenu":
            j = To;
            break;
          case "drag":
          case "dragend":
          case "dragenter":
          case "dragexit":
          case "dragleave":
          case "dragover":
          case "dragstart":
          case "drop":
            j = bm;
            break;
          case "touchcancel":
          case "touchend":
          case "touchmove":
          case "touchstart":
            j = Mm;
            break;
          case Oc:
          case Hc:
          case Uc:
            j = Fm;
            break;
          case qc:
            j = Lm;
            break;
          case "scroll":
            j = hm;
            break;
          case "wheel":
            j = Pm;
            break;
          case "copy":
          case "cut":
          case "paste":
            j = Em;
            break;
          case "gotpointercapture":
          case "lostpointercapture":
          case "pointercancel":
          case "pointerdown":
          case "pointermove":
          case "pointerout":
          case "pointerover":
          case "pointerup":
            j = Ro;
        }
        var x = (t & 4) !== 0, $ = !x && e === "scroll", p = x ? g !== null ? g + "Capture" : null : g;
        x = [];
        for (var d = m, c; d !== null; ) {
          c = d;
          var k = c.stateNode;
          if (c.tag === 5 && k !== null && (c = k, p !== null && (k = Vn(d, p), k != null && x.push(Xn(d, k, c)))), $) break;
          d = d.return;
        }
        0 < x.length && (g = new j(g, B, null, r, F), v.push({ event: g, listeners: x }));
      }
    }
    if (!(t & 7)) {
      e: {
        if (g = e === "mouseover" || e === "pointerover", j = e === "mouseout" || e === "pointerout", g && r !== Ps && (B = r.relatedTarget || r.fromElement) && (kr(B) || B[Ot])) break e;
        if ((j || g) && (g = F.window === F ? F : (g = F.ownerDocument) ? g.defaultView || g.parentWindow : window, j ? (B = r.relatedTarget || r.toElement, j = m, B = B ? kr(B) : null, B !== null && ($ = Ir(B), B !== $ || B.tag !== 5 && B.tag !== 6) && (B = null)) : (j = null, B = m), j !== B)) {
          if (x = To, k = "onMouseLeave", p = "onMouseEnter", d = "mouse", (e === "pointerout" || e === "pointerover") && (x = Ro, k = "onPointerLeave", p = "onPointerEnter", d = "pointer"), $ = j == null ? g : Kr(j), c = B == null ? g : Kr(B), g = new x(k, d + "leave", j, r, F), g.target = $, g.relatedTarget = c, k = null, kr(F) === m && (x = new x(p, d + "enter", B, r, F), x.target = c, x.relatedTarget = $, k = x), $ = k, j && B) t: {
            for (x = j, p = B, d = 0, c = x; c; c = Or(c)) d++;
            for (c = 0, k = p; k; k = Or(k)) c++;
            for (; 0 < d - c; ) x = Or(x), d--;
            for (; 0 < c - d; ) p = Or(p), c--;
            for (; d--; ) {
              if (x === p || p !== null && x === p.alternate) break t;
              x = Or(x), p = Or(p);
            }
            x = null;
          }
          else x = null;
          j !== null && Go(v, g, j, x, !1), B !== null && $ !== null && Go(v, $, B, x, !0);
        }
      }
      e: {
        if (g = m ? Kr(m) : window, j = g.nodeName && g.nodeName.toLowerCase(), j === "select" || j === "input" && g.type === "file") var S = qm;
        else if (Uo(g)) if (zc) S = Km;
        else {
          S = Wm;
          var w = Vm;
        }
        else (j = g.nodeName) && j.toLowerCase() === "input" && (g.type === "checkbox" || g.type === "radio") && (S = Qm);
        if (S && (S = S(e, m))) {
          Lc(v, S, r, F);
          break e;
        }
        w && w(e, g, m), e === "focusout" && (w = g._wrapperState) && w.controlled && g.type === "number" && Ss(g, "number", g.value);
      }
      switch (w = m ? Kr(m) : window, e) {
        case "focusin":
          (Uo(w) || w.contentEditable === "true") && (Wr = w, qs = m, Tn = null);
          break;
        case "focusout":
          Tn = qs = Wr = null;
          break;
        case "mousedown":
          Vs = !0;
          break;
        case "contextmenu":
        case "mouseup":
        case "dragend":
          Vs = !1, Ko(v, r, F);
          break;
        case "selectionchange":
          if (Gm) break;
        case "keydown":
        case "keyup":
          Ko(v, r, F);
      }
      var _;
      if (Il) e: {
        switch (e) {
          case "compositionstart":
            var T = "onCompositionStart";
            break e;
          case "compositionend":
            T = "onCompositionEnd";
            break e;
          case "compositionupdate":
            T = "onCompositionUpdate";
            break e;
        }
        T = void 0;
      }
      else Vr ? Mc(e, r) && (T = "onCompositionEnd") : e === "keydown" && r.keyCode === 229 && (T = "onCompositionStart");
      T && (Sc && r.locale !== "ko" && (Vr || T !== "onCompositionStart" ? T === "onCompositionEnd" && Vr && (_ = _c()) : (rr = F, zl = "value" in rr ? rr.value : rr.textContent, Vr = !0)), w = sa(m, T), 0 < w.length && (T = new Io(T, e, null, r, F), v.push({ event: T, listeners: w }), _ ? T.data = _ : (_ = $c(r), _ !== null && (T.data = _)))), (_ = Im ? Rm(e, r) : Om(e, r)) && (m = sa(m, "onBeforeInput"), 0 < m.length && (F = new Io("onBeforeInput", "beforeinput", null, r, F), v.push({ event: F, listeners: m }), F.data = _));
    }
    Wc(v, t);
  });
}
function Xn(e, t, r) {
  return { instance: e, listener: t, currentTarget: r };
}
function sa(e, t) {
  for (var r = t + "Capture", u = []; e !== null; ) {
    var a = e, s = a.stateNode;
    a.tag === 5 && s !== null && (a = s, s = Vn(e, r), s != null && u.unshift(Xn(e, s, a)), s = Vn(e, t), s != null && u.push(Xn(e, s, a))), e = e.return;
  }
  return u;
}
function Or(e) {
  if (e === null) return null;
  do
    e = e.return;
  while (e && e.tag !== 5);
  return e || null;
}
function Go(e, t, r, u, a) {
  for (var s = t._reactName, l = []; r !== null && r !== u; ) {
    var o = r, i = o.alternate, m = o.stateNode;
    if (i !== null && i === u) break;
    o.tag === 5 && m !== null && (o = m, a ? (i = Vn(r, s), i != null && l.unshift(Xn(r, i, o))) : a || (i = Vn(r, s), i != null && l.push(Xn(r, i, o)))), r = r.return;
  }
  l.length !== 0 && e.push({ event: t, listeners: l });
}
var tp = /\r\n?/g, rp = /\u0000|\uFFFD/g;
function Xo(e) {
  return (typeof e == "string" ? e : "" + e).replace(tp, `
`).replace(rp, "");
}
function Bu(e, t, r) {
  if (t = Xo(t), Xo(e) !== t && r) throw Error(L(425));
}
function la() {
}
var Ws = null, Qs = null;
function Ks(e, t) {
  return e === "textarea" || e === "noscript" || typeof t.children == "string" || typeof t.children == "number" || typeof t.dangerouslySetInnerHTML == "object" && t.dangerouslySetInnerHTML !== null && t.dangerouslySetInnerHTML.__html != null;
}
var Ys = typeof setTimeout == "function" ? setTimeout : void 0, np = typeof clearTimeout == "function" ? clearTimeout : void 0, Jo = typeof Promise == "function" ? Promise : void 0, up = typeof queueMicrotask == "function" ? queueMicrotask : typeof Jo < "u" ? function(e) {
  return Jo.resolve(null).then(e).catch(ap);
} : Ys;
function ap(e) {
  setTimeout(function() {
    throw e;
  });
}
function ls(e, t) {
  var r = t, u = 0;
  do {
    var a = r.nextSibling;
    if (e.removeChild(r), a && a.nodeType === 8) if (r = a.data, r === "/$") {
      if (u === 0) {
        e.removeChild(a), Kn(t);
        return;
      }
      u--;
    } else r !== "$" && r !== "$?" && r !== "$!" || u++;
    r = a;
  } while (r);
  Kn(t);
}
function lr(e) {
  for (; e != null; e = e.nextSibling) {
    var t = e.nodeType;
    if (t === 1 || t === 3) break;
    if (t === 8) {
      if (t = e.data, t === "$" || t === "$!" || t === "$?") break;
      if (t === "/$") return null;
    }
  }
  return e;
}
function ei(e) {
  e = e.previousSibling;
  for (var t = 0; e; ) {
    if (e.nodeType === 8) {
      var r = e.data;
      if (r === "$" || r === "$!" || r === "$?") {
        if (t === 0) return e;
        t--;
      } else r === "/$" && t++;
    }
    e = e.previousSibling;
  }
  return null;
}
var yn = Math.random().toString(36).slice(2), $t = "__reactFiber$" + yn, Jn = "__reactProps$" + yn, Ot = "__reactContainer$" + yn, Zs = "__reactEvents$" + yn, sp = "__reactListeners$" + yn, lp = "__reactHandles$" + yn;
function kr(e) {
  var t = e[$t];
  if (t) return t;
  for (var r = e.parentNode; r; ) {
    if (t = r[Ot] || r[$t]) {
      if (r = t.alternate, t.child !== null || r !== null && r.child !== null) for (e = ei(e); e !== null; ) {
        if (r = e[$t]) return r;
        e = ei(e);
      }
      return t;
    }
    e = r, r = e.parentNode;
  }
  return null;
}
function mu(e) {
  return e = e[$t] || e[Ot], !e || e.tag !== 5 && e.tag !== 6 && e.tag !== 13 && e.tag !== 3 ? null : e;
}
function Kr(e) {
  if (e.tag === 5 || e.tag === 6) return e.stateNode;
  throw Error(L(33));
}
function Sa(e) {
  return e[Jn] || null;
}
var Gs = [], Yr = -1;
function hr(e) {
  return { current: e };
}
function we(e) {
  0 > Yr || (e.current = Gs[Yr], Gs[Yr] = null, Yr--);
}
function ve(e, t) {
  Yr++, Gs[Yr] = e.current, e.current = t;
}
var xr = {}, Xe = hr(xr), lt = hr(!1), Mr = xr;
function dn(e, t) {
  var r = e.type.contextTypes;
  if (!r) return xr;
  var u = e.stateNode;
  if (u && u.__reactInternalMemoizedUnmaskedChildContext === t) return u.__reactInternalMemoizedMaskedChildContext;
  var a = {}, s;
  for (s in r) a[s] = t[s];
  return u && (e = e.stateNode, e.__reactInternalMemoizedUnmaskedChildContext = t, e.__reactInternalMemoizedMaskedChildContext = a), a;
}
function ot(e) {
  return e = e.childContextTypes, e != null;
}
function oa() {
  we(lt), we(Xe);
}
function ti(e, t, r) {
  if (Xe.current !== xr) throw Error(L(168));
  ve(Xe, t), ve(lt, r);
}
function Kc(e, t, r) {
  var u = e.stateNode;
  if (t = t.childContextTypes, typeof u.getChildContext != "function") return r;
  u = u.getChildContext();
  for (var a in u) if (!(a in t)) throw Error(L(108, V0(e) || "Unknown", a));
  return Be({}, r, u);
}
function ia(e) {
  return e = (e = e.stateNode) && e.__reactInternalMemoizedMergedChildContext || xr, Mr = Xe.current, ve(Xe, e), ve(lt, lt.current), !0;
}
function ri(e, t, r) {
  var u = e.stateNode;
  if (!u) throw Error(L(169));
  r ? (e = Kc(e, t, Mr), u.__reactInternalMemoizedMergedChildContext = e, we(lt), we(Xe), ve(Xe, e)) : we(lt), ve(lt, r);
}
var Tt = null, Ma = !1, os = !1;
function Yc(e) {
  Tt === null ? Tt = [e] : Tt.push(e);
}
function op(e) {
  Ma = !0, Yc(e);
}
function gr() {
  if (!os && Tt !== null) {
    os = !0;
    var e = 0, t = he;
    try {
      var r = Tt;
      for (he = 1; e < r.length; e++) {
        var u = r[e];
        do
          u = u(!0);
        while (u !== null);
      }
      Tt = null, Ma = !1;
    } catch (a) {
      throw Tt !== null && (Tt = Tt.slice(e + 1)), vc(Sl, gr), a;
    } finally {
      he = t, os = !1;
    }
  }
  return null;
}
var Zr = [], Gr = 0, ca = null, da = 0, gt = [], bt = 0, $r = null, It = 1, Rt = "";
function wr(e, t) {
  Zr[Gr++] = da, Zr[Gr++] = ca, ca = e, da = t;
}
function Zc(e, t, r) {
  gt[bt++] = It, gt[bt++] = Rt, gt[bt++] = $r, $r = e;
  var u = It;
  e = Rt;
  var a = 32 - Nt(u) - 1;
  u &= ~(1 << a), r += 1;
  var s = 32 - Nt(t) + a;
  if (30 < s) {
    var l = a - a % 5;
    s = (u & (1 << l) - 1).toString(32), u >>= l, a -= l, It = 1 << 32 - Nt(t) + a | r << a | u, Rt = s + e;
  } else It = 1 << s | r << a | u, Rt = e;
}
function Ol(e) {
  e.return !== null && (wr(e, 1), Zc(e, 1, 0));
}
function Hl(e) {
  for (; e === ca; ) ca = Zr[--Gr], Zr[Gr] = null, da = Zr[--Gr], Zr[Gr] = null;
  for (; e === $r; ) $r = gt[--bt], gt[bt] = null, Rt = gt[--bt], gt[bt] = null, It = gt[--bt], gt[bt] = null;
}
var pt = null, mt = null, je = !1, Ct = null;
function Gc(e, t) {
  var r = yt(5, null, null, 0);
  r.elementType = "DELETED", r.stateNode = t, r.return = e, t = e.deletions, t === null ? (e.deletions = [r], e.flags |= 16) : t.push(r);
}
function ni(e, t) {
  switch (e.tag) {
    case 5:
      var r = e.type;
      return t = t.nodeType !== 1 || r.toLowerCase() !== t.nodeName.toLowerCase() ? null : t, t !== null ? (e.stateNode = t, pt = e, mt = lr(t.firstChild), !0) : !1;
    case 6:
      return t = e.pendingProps === "" || t.nodeType !== 3 ? null : t, t !== null ? (e.stateNode = t, pt = e, mt = null, !0) : !1;
    case 13:
      return t = t.nodeType !== 8 ? null : t, t !== null ? (r = $r !== null ? { id: It, overflow: Rt } : null, e.memoizedState = { dehydrated: t, treeContext: r, retryLane: 1073741824 }, r = yt(18, null, null, 0), r.stateNode = t, r.return = e, e.child = r, pt = e, mt = null, !0) : !1;
    default:
      return !1;
  }
}
function Xs(e) {
  return (e.mode & 1) !== 0 && (e.flags & 128) === 0;
}
function Js(e) {
  if (je) {
    var t = mt;
    if (t) {
      var r = t;
      if (!ni(e, t)) {
        if (Xs(e)) throw Error(L(418));
        t = lr(r.nextSibling);
        var u = pt;
        t && ni(e, t) ? Gc(u, r) : (e.flags = e.flags & -4097 | 2, je = !1, pt = e);
      }
    } else {
      if (Xs(e)) throw Error(L(418));
      e.flags = e.flags & -4097 | 2, je = !1, pt = e;
    }
  }
}
function ui(e) {
  for (e = e.return; e !== null && e.tag !== 5 && e.tag !== 3 && e.tag !== 13; ) e = e.return;
  pt = e;
}
function Au(e) {
  if (e !== pt) return !1;
  if (!je) return ui(e), je = !0, !1;
  var t;
  if ((t = e.tag !== 3) && !(t = e.tag !== 5) && (t = e.type, t = t !== "head" && t !== "body" && !Ks(e.type, e.memoizedProps)), t && (t = mt)) {
    if (Xs(e)) throw Xc(), Error(L(418));
    for (; t; ) Gc(e, t), t = lr(t.nextSibling);
  }
  if (ui(e), e.tag === 13) {
    if (e = e.memoizedState, e = e !== null ? e.dehydrated : null, !e) throw Error(L(317));
    e: {
      for (e = e.nextSibling, t = 0; e; ) {
        if (e.nodeType === 8) {
          var r = e.data;
          if (r === "/$") {
            if (t === 0) {
              mt = lr(e.nextSibling);
              break e;
            }
            t--;
          } else r !== "$" && r !== "$!" && r !== "$?" || t++;
        }
        e = e.nextSibling;
      }
      mt = null;
    }
  } else mt = pt ? lr(e.stateNode.nextSibling) : null;
  return !0;
}
function Xc() {
  for (var e = mt; e; ) e = lr(e.nextSibling);
}
function mn() {
  mt = pt = null, je = !1;
}
function Ul(e) {
  Ct === null ? Ct = [e] : Ct.push(e);
}
var ip = Kt.ReactCurrentBatchConfig;
function Cn(e, t, r) {
  if (e = r.ref, e !== null && typeof e != "function" && typeof e != "object") {
    if (r._owner) {
      if (r = r._owner, r) {
        if (r.tag !== 1) throw Error(L(309));
        var u = r.stateNode;
      }
      if (!u) throw Error(L(147, e));
      var a = u, s = "" + e;
      return t !== null && t.ref !== null && typeof t.ref == "function" && t.ref._stringRef === s ? t.ref : (t = function(l) {
        var o = a.refs;
        l === null ? delete o[s] : o[s] = l;
      }, t._stringRef = s, t);
    }
    if (typeof e != "string") throw Error(L(284));
    if (!r._owner) throw Error(L(290, e));
  }
  return e;
}
function Du(e, t) {
  throw e = Object.prototype.toString.call(t), Error(L(31, e === "[object Object]" ? "object with keys {" + Object.keys(t).join(", ") + "}" : e));
}
function ai(e) {
  var t = e._init;
  return t(e._payload);
}
function Jc(e) {
  function t(p, d) {
    if (e) {
      var c = p.deletions;
      c === null ? (p.deletions = [d], p.flags |= 16) : c.push(d);
    }
  }
  function r(p, d) {
    if (!e) return null;
    for (; d !== null; ) t(p, d), d = d.sibling;
    return null;
  }
  function u(p, d) {
    for (p = /* @__PURE__ */ new Map(); d !== null; ) d.key !== null ? p.set(d.key, d) : p.set(d.index, d), d = d.sibling;
    return p;
  }
  function a(p, d) {
    return p = dr(p, d), p.index = 0, p.sibling = null, p;
  }
  function s(p, d, c) {
    return p.index = c, e ? (c = p.alternate, c !== null ? (c = c.index, c < d ? (p.flags |= 2, d) : c) : (p.flags |= 2, d)) : (p.flags |= 1048576, d);
  }
  function l(p) {
    return e && p.alternate === null && (p.flags |= 2), p;
  }
  function o(p, d, c, k) {
    return d === null || d.tag !== 6 ? (d = xs(c, p.mode, k), d.return = p, d) : (d = a(d, c), d.return = p, d);
  }
  function i(p, d, c, k) {
    var S = c.type;
    return S === qr ? F(p, d, c.props.children, k, c.key) : d !== null && (d.elementType === S || typeof S == "object" && S !== null && S.$$typeof === Xt && ai(S) === d.type) ? (k = a(d, c.props), k.ref = Cn(p, d, c), k.return = p, k) : (k = Gu(c.type, c.key, c.props, null, p.mode, k), k.ref = Cn(p, d, c), k.return = p, k);
  }
  function m(p, d, c, k) {
    return d === null || d.tag !== 4 || d.stateNode.containerInfo !== c.containerInfo || d.stateNode.implementation !== c.implementation ? (d = hs(c, p.mode, k), d.return = p, d) : (d = a(d, c.children || []), d.return = p, d);
  }
  function F(p, d, c, k, S) {
    return d === null || d.tag !== 7 ? (d = Dr(c, p.mode, k, S), d.return = p, d) : (d = a(d, c), d.return = p, d);
  }
  function v(p, d, c) {
    if (typeof d == "string" && d !== "" || typeof d == "number") return d = xs("" + d, p.mode, c), d.return = p, d;
    if (typeof d == "object" && d !== null) {
      switch (d.$$typeof) {
        case yu:
          return c = Gu(d.type, d.key, d.props, null, p.mode, c), c.ref = Cn(p, null, d), c.return = p, c;
        case Ur:
          return d = hs(d, p.mode, c), d.return = p, d;
        case Xt:
          var k = d._init;
          return v(p, k(d._payload), c);
      }
      if (_n(d) || Fn(d)) return d = Dr(d, p.mode, c, null), d.return = p, d;
      Du(p, d);
    }
    return null;
  }
  function g(p, d, c, k) {
    var S = d !== null ? d.key : null;
    if (typeof c == "string" && c !== "" || typeof c == "number") return S !== null ? null : o(p, d, "" + c, k);
    if (typeof c == "object" && c !== null) {
      switch (c.$$typeof) {
        case yu:
          return c.key === S ? i(p, d, c, k) : null;
        case Ur:
          return c.key === S ? m(p, d, c, k) : null;
        case Xt:
          return S = c._init, g(p, d, S(c._payload), k);
      }
      if (_n(c) || Fn(c)) return S !== null ? null : F(p, d, c, k, null);
      Du(p, c);
    }
    return null;
  }
  function j(p, d, c, k, S) {
    if (typeof k == "string" && k !== "" || typeof k == "number") return p = p.get(c) || null, o(d, p, "" + k, S);
    if (typeof k == "object" && k !== null) {
      switch (k.$$typeof) {
        case yu:
          return p = p.get(k.key === null ? c : k.key) || null, i(d, p, k, S);
        case Ur:
          return p = p.get(k.key === null ? c : k.key) || null, m(d, p, k, S);
        case Xt:
          var w = k._init;
          return j(p, d, c, w(k._payload), S);
      }
      if (_n(k) || Fn(k)) return p = p.get(c) || null, F(d, p, k, S, null);
      Du(d, k);
    }
    return null;
  }
  function B(p, d, c, k) {
    for (var S = null, w = null, _ = d, T = d = 0, P = null; _ !== null && T < c.length; T++) {
      _.index > T ? (P = _, _ = null) : P = _.sibling;
      var H = g(p, _, c[T], k);
      if (H === null) {
        _ === null && (_ = P);
        break;
      }
      e && _ && H.alternate === null && t(p, _), d = s(H, d, T), w === null ? S = H : w.sibling = H, w = H, _ = P;
    }
    if (T === c.length) return r(p, _), je && wr(p, T), S;
    if (_ === null) {
      for (; T < c.length; T++) _ = v(p, c[T], k), _ !== null && (d = s(_, d, T), w === null ? S = _ : w.sibling = _, w = _);
      return je && wr(p, T), S;
    }
    for (_ = u(p, _); T < c.length; T++) P = j(_, p, T, c[T], k), P !== null && (e && P.alternate !== null && _.delete(P.key === null ? T : P.key), d = s(P, d, T), w === null ? S = P : w.sibling = P, w = P);
    return e && _.forEach(function(C) {
      return t(p, C);
    }), je && wr(p, T), S;
  }
  function x(p, d, c, k) {
    var S = Fn(c);
    if (typeof S != "function") throw Error(L(150));
    if (c = S.call(c), c == null) throw Error(L(151));
    for (var w = S = null, _ = d, T = d = 0, P = null, H = c.next(); _ !== null && !H.done; T++, H = c.next()) {
      _.index > T ? (P = _, _ = null) : P = _.sibling;
      var C = g(p, _, H.value, k);
      if (C === null) {
        _ === null && (_ = P);
        break;
      }
      e && _ && C.alternate === null && t(p, _), d = s(C, d, T), w === null ? S = C : w.sibling = C, w = C, _ = P;
    }
    if (H.done) return r(p, _), je && wr(p, T), S;
    if (_ === null) {
      for (; !H.done; T++, H = c.next()) H = v(p, H.value, k), H !== null && (d = s(H, d, T), w === null ? S = H : w.sibling = H, w = H);
      return je && wr(p, T), S;
    }
    for (_ = u(p, _); !H.done; T++, H = c.next()) H = j(_, p, T, H.value, k), H !== null && (e && H.alternate !== null && _.delete(H.key === null ? T : H.key), d = s(H, d, T), w === null ? S = H : w.sibling = H, w = H);
    return e && _.forEach(function(Q) {
      return t(p, Q);
    }), je && wr(p, T), S;
  }
  function $(p, d, c, k) {
    if (typeof c == "object" && c !== null && c.type === qr && c.key === null && (c = c.props.children), typeof c == "object" && c !== null) {
      switch (c.$$typeof) {
        case yu:
          e: {
            for (var S = c.key, w = d; w !== null; ) {
              if (w.key === S) {
                if (S = c.type, S === qr) {
                  if (w.tag === 7) {
                    r(p, w.sibling), d = a(w, c.props.children), d.return = p, p = d;
                    break e;
                  }
                } else if (w.elementType === S || typeof S == "object" && S !== null && S.$$typeof === Xt && ai(S) === w.type) {
                  r(p, w.sibling), d = a(w, c.props), d.ref = Cn(p, w, c), d.return = p, p = d;
                  break e;
                }
                r(p, w);
                break;
              } else t(p, w);
              w = w.sibling;
            }
            c.type === qr ? (d = Dr(c.props.children, p.mode, k, c.key), d.return = p, p = d) : (k = Gu(c.type, c.key, c.props, null, p.mode, k), k.ref = Cn(p, d, c), k.return = p, p = k);
          }
          return l(p);
        case Ur:
          e: {
            for (w = c.key; d !== null; ) {
              if (d.key === w) if (d.tag === 4 && d.stateNode.containerInfo === c.containerInfo && d.stateNode.implementation === c.implementation) {
                r(p, d.sibling), d = a(d, c.children || []), d.return = p, p = d;
                break e;
              } else {
                r(p, d);
                break;
              }
              else t(p, d);
              d = d.sibling;
            }
            d = hs(c, p.mode, k), d.return = p, p = d;
          }
          return l(p);
        case Xt:
          return w = c._init, $(p, d, w(c._payload), k);
      }
      if (_n(c)) return B(p, d, c, k);
      if (Fn(c)) return x(p, d, c, k);
      Du(p, c);
    }
    return typeof c == "string" && c !== "" || typeof c == "number" ? (c = "" + c, d !== null && d.tag === 6 ? (r(p, d.sibling), d = a(d, c), d.return = p, p = d) : (r(p, d), d = xs(c, p.mode, k), d.return = p, p = d), l(p)) : r(p, d);
  }
  return $;
}
var pn = Jc(!0), ed = Jc(!1), ma = hr(null), pa = null, Xr = null, ql = null;
function Vl() {
  ql = Xr = pa = null;
}
function Wl(e) {
  var t = ma.current;
  we(ma), e._currentValue = t;
}
function el(e, t, r) {
  for (; e !== null; ) {
    var u = e.alternate;
    if ((e.childLanes & t) !== t ? (e.childLanes |= t, u !== null && (u.childLanes |= t)) : u !== null && (u.childLanes & t) !== t && (u.childLanes |= t), e === r) break;
    e = e.return;
  }
}
function ln(e, t) {
  pa = e, ql = Xr = null, e = e.dependencies, e !== null && e.firstContext !== null && (e.lanes & t && (st = !0), e.firstContext = null);
}
function Ft(e) {
  var t = e._currentValue;
  if (ql !== e) if (e = { context: e, memoizedValue: t, next: null }, Xr === null) {
    if (pa === null) throw Error(L(308));
    Xr = e, pa.dependencies = { lanes: 0, firstContext: e };
  } else Xr = Xr.next = e;
  return t;
}
var jr = null;
function Ql(e) {
  jr === null ? jr = [e] : jr.push(e);
}
function td(e, t, r, u) {
  var a = t.interleaved;
  return a === null ? (r.next = r, Ql(t)) : (r.next = a.next, a.next = r), t.interleaved = r, Ht(e, u);
}
function Ht(e, t) {
  e.lanes |= t;
  var r = e.alternate;
  for (r !== null && (r.lanes |= t), r = e, e = e.return; e !== null; ) e.childLanes |= t, r = e.alternate, r !== null && (r.childLanes |= t), r = e, e = e.return;
  return r.tag === 3 ? r.stateNode : null;
}
var Jt = !1;
function Kl(e) {
  e.updateQueue = { baseState: e.memoizedState, firstBaseUpdate: null, lastBaseUpdate: null, shared: { pending: null, interleaved: null, lanes: 0 }, effects: null };
}
function rd(e, t) {
  e = e.updateQueue, t.updateQueue === e && (t.updateQueue = { baseState: e.baseState, firstBaseUpdate: e.firstBaseUpdate, lastBaseUpdate: e.lastBaseUpdate, shared: e.shared, effects: e.effects });
}
function Ut(e, t) {
  return { eventTime: e, lane: t, tag: 0, payload: null, callback: null, next: null };
}
function or(e, t, r) {
  var u = e.updateQueue;
  if (u === null) return null;
  if (u = u.shared, me & 2) {
    var a = u.pending;
    return a === null ? t.next = t : (t.next = a.next, a.next = t), u.pending = t, Ht(e, r);
  }
  return a = u.interleaved, a === null ? (t.next = t, Ql(u)) : (t.next = a.next, a.next = t), u.interleaved = t, Ht(e, r);
}
function Vu(e, t, r) {
  if (t = t.updateQueue, t !== null && (t = t.shared, (r & 4194240) !== 0)) {
    var u = t.lanes;
    u &= e.pendingLanes, r |= u, t.lanes = r, Ml(e, r);
  }
}
function si(e, t) {
  var r = e.updateQueue, u = e.alternate;
  if (u !== null && (u = u.updateQueue, r === u)) {
    var a = null, s = null;
    if (r = r.firstBaseUpdate, r !== null) {
      do {
        var l = { eventTime: r.eventTime, lane: r.lane, tag: r.tag, payload: r.payload, callback: r.callback, next: null };
        s === null ? a = s = l : s = s.next = l, r = r.next;
      } while (r !== null);
      s === null ? a = s = t : s = s.next = t;
    } else a = s = t;
    r = { baseState: u.baseState, firstBaseUpdate: a, lastBaseUpdate: s, shared: u.shared, effects: u.effects }, e.updateQueue = r;
    return;
  }
  e = r.lastBaseUpdate, e === null ? r.firstBaseUpdate = t : e.next = t, r.lastBaseUpdate = t;
}
function fa(e, t, r, u) {
  var a = e.updateQueue;
  Jt = !1;
  var s = a.firstBaseUpdate, l = a.lastBaseUpdate, o = a.shared.pending;
  if (o !== null) {
    a.shared.pending = null;
    var i = o, m = i.next;
    i.next = null, l === null ? s = m : l.next = m, l = i;
    var F = e.alternate;
    F !== null && (F = F.updateQueue, o = F.lastBaseUpdate, o !== l && (o === null ? F.firstBaseUpdate = m : o.next = m, F.lastBaseUpdate = i));
  }
  if (s !== null) {
    var v = a.baseState;
    l = 0, F = m = i = null, o = s;
    do {
      var g = o.lane, j = o.eventTime;
      if ((u & g) === g) {
        F !== null && (F = F.next = { eventTime: j, lane: 0, tag: o.tag, payload: o.payload, callback: o.callback, next: null });
        e: {
          var B = e, x = o;
          switch (g = t, j = r, x.tag) {
            case 1:
              if (B = x.payload, typeof B == "function") {
                v = B.call(j, v, g);
                break e;
              }
              v = B;
              break e;
            case 3:
              B.flags = B.flags & -65537 | 128;
            case 0:
              if (B = x.payload, g = typeof B == "function" ? B.call(j, v, g) : B, g == null) break e;
              v = Be({}, v, g);
              break e;
            case 2:
              Jt = !0;
          }
        }
        o.callback !== null && o.lane !== 0 && (e.flags |= 64, g = a.effects, g === null ? a.effects = [o] : g.push(o));
      } else j = { eventTime: j, lane: g, tag: o.tag, payload: o.payload, callback: o.callback, next: null }, F === null ? (m = F = j, i = v) : F = F.next = j, l |= g;
      if (o = o.next, o === null) {
        if (o = a.shared.pending, o === null) break;
        g = o, o = g.next, g.next = null, a.lastBaseUpdate = g, a.shared.pending = null;
      }
    } while (!0);
    if (F === null && (i = v), a.baseState = i, a.firstBaseUpdate = m, a.lastBaseUpdate = F, t = a.shared.interleaved, t !== null) {
      a = t;
      do
        l |= a.lane, a = a.next;
      while (a !== t);
    } else s === null && (a.shared.lanes = 0);
    zr |= l, e.lanes = l, e.memoizedState = v;
  }
}
function li(e, t, r) {
  if (e = t.effects, t.effects = null, e !== null) for (t = 0; t < e.length; t++) {
    var u = e[t], a = u.callback;
    if (a !== null) {
      if (u.callback = null, u = r, typeof a != "function") throw Error(L(191, a));
      a.call(u);
    }
  }
}
var pu = {}, zt = hr(pu), eu = hr(pu), tu = hr(pu);
function Cr(e) {
  if (e === pu) throw Error(L(174));
  return e;
}
function Yl(e, t) {
  switch (ve(tu, t), ve(eu, e), ve(zt, pu), e = t.nodeType, e) {
    case 9:
    case 11:
      t = (t = t.documentElement) ? t.namespaceURI : $s(null, "");
      break;
    default:
      e = e === 8 ? t.parentNode : t, t = e.namespaceURI || null, e = e.tagName, t = $s(t, e);
  }
  we(zt), ve(zt, t);
}
function fn() {
  we(zt), we(eu), we(tu);
}
function nd(e) {
  Cr(tu.current);
  var t = Cr(zt.current), r = $s(t, e.type);
  t !== r && (ve(eu, e), ve(zt, r));
}
function Zl(e) {
  eu.current === e && (we(zt), we(eu));
}
var Ce = hr(0);
function xa(e) {
  for (var t = e; t !== null; ) {
    if (t.tag === 13) {
      var r = t.memoizedState;
      if (r !== null && (r = r.dehydrated, r === null || r.data === "$?" || r.data === "$!")) return t;
    } else if (t.tag === 19 && t.memoizedProps.revealOrder !== void 0) {
      if (t.flags & 128) return t;
    } else if (t.child !== null) {
      t.child.return = t, t = t.child;
      continue;
    }
    if (t === e) break;
    for (; t.sibling === null; ) {
      if (t.return === null || t.return === e) return null;
      t = t.return;
    }
    t.sibling.return = t.return, t = t.sibling;
  }
  return null;
}
var is = [];
function Gl() {
  for (var e = 0; e < is.length; e++) is[e]._workInProgressVersionPrimary = null;
  is.length = 0;
}
var Wu = Kt.ReactCurrentDispatcher, cs = Kt.ReactCurrentBatchConfig, Lr = 0, Ne = null, ze = null, Ie = null, ha = !1, In = !1, ru = 0, cp = 0;
function Qe() {
  throw Error(L(321));
}
function Xl(e, t) {
  if (t === null) return !1;
  for (var r = 0; r < t.length && r < e.length; r++) if (!At(e[r], t[r])) return !1;
  return !0;
}
function Jl(e, t, r, u, a, s) {
  if (Lr = s, Ne = t, t.memoizedState = null, t.updateQueue = null, t.lanes = 0, Wu.current = e === null || e.memoizedState === null ? fp : xp, e = r(u, a), In) {
    s = 0;
    do {
      if (In = !1, ru = 0, 25 <= s) throw Error(L(301));
      s += 1, Ie = ze = null, t.updateQueue = null, Wu.current = hp, e = r(u, a);
    } while (In);
  }
  if (Wu.current = ga, t = ze !== null && ze.next !== null, Lr = 0, Ie = ze = Ne = null, ha = !1, t) throw Error(L(300));
  return e;
}
function eo() {
  var e = ru !== 0;
  return ru = 0, e;
}
function Mt() {
  var e = { memoizedState: null, baseState: null, baseQueue: null, queue: null, next: null };
  return Ie === null ? Ne.memoizedState = Ie = e : Ie = Ie.next = e, Ie;
}
function wt() {
  if (ze === null) {
    var e = Ne.alternate;
    e = e !== null ? e.memoizedState : null;
  } else e = ze.next;
  var t = Ie === null ? Ne.memoizedState : Ie.next;
  if (t !== null) Ie = t, ze = e;
  else {
    if (e === null) throw Error(L(310));
    ze = e, e = { memoizedState: ze.memoizedState, baseState: ze.baseState, baseQueue: ze.baseQueue, queue: ze.queue, next: null }, Ie === null ? Ne.memoizedState = Ie = e : Ie = Ie.next = e;
  }
  return Ie;
}
function nu(e, t) {
  return typeof t == "function" ? t(e) : t;
}
function ds(e) {
  var t = wt(), r = t.queue;
  if (r === null) throw Error(L(311));
  r.lastRenderedReducer = e;
  var u = ze, a = u.baseQueue, s = r.pending;
  if (s !== null) {
    if (a !== null) {
      var l = a.next;
      a.next = s.next, s.next = l;
    }
    u.baseQueue = a = s, r.pending = null;
  }
  if (a !== null) {
    s = a.next, u = u.baseState;
    var o = l = null, i = null, m = s;
    do {
      var F = m.lane;
      if ((Lr & F) === F) i !== null && (i = i.next = { lane: 0, action: m.action, hasEagerState: m.hasEagerState, eagerState: m.eagerState, next: null }), u = m.hasEagerState ? m.eagerState : e(u, m.action);
      else {
        var v = { lane: F, action: m.action, hasEagerState: m.hasEagerState, eagerState: m.eagerState, next: null };
        i === null ? (o = i = v, l = u) : i = i.next = v, Ne.lanes |= F, zr |= F;
      }
      m = m.next;
    } while (m !== null && m !== s);
    i === null ? l = u : i.next = o, At(u, t.memoizedState) || (st = !0), t.memoizedState = u, t.baseState = l, t.baseQueue = i, r.lastRenderedState = u;
  }
  if (e = r.interleaved, e !== null) {
    a = e;
    do
      s = a.lane, Ne.lanes |= s, zr |= s, a = a.next;
    while (a !== e);
  } else a === null && (r.lanes = 0);
  return [t.memoizedState, r.dispatch];
}
function ms(e) {
  var t = wt(), r = t.queue;
  if (r === null) throw Error(L(311));
  r.lastRenderedReducer = e;
  var u = r.dispatch, a = r.pending, s = t.memoizedState;
  if (a !== null) {
    r.pending = null;
    var l = a = a.next;
    do
      s = e(s, l.action), l = l.next;
    while (l !== a);
    At(s, t.memoizedState) || (st = !0), t.memoizedState = s, t.baseQueue === null && (t.baseState = s), r.lastRenderedState = s;
  }
  return [s, u];
}
function ud() {
}
function ad(e, t) {
  var r = Ne, u = wt(), a = t(), s = !At(u.memoizedState, a);
  if (s && (u.memoizedState = a, st = !0), u = u.queue, to(od.bind(null, r, u, e), [e]), u.getSnapshot !== t || s || Ie !== null && Ie.memoizedState.tag & 1) {
    if (r.flags |= 2048, uu(9, ld.bind(null, r, u, a, t), void 0, null), Re === null) throw Error(L(349));
    Lr & 30 || sd(r, t, a);
  }
  return a;
}
function sd(e, t, r) {
  e.flags |= 16384, e = { getSnapshot: t, value: r }, t = Ne.updateQueue, t === null ? (t = { lastEffect: null, stores: null }, Ne.updateQueue = t, t.stores = [e]) : (r = t.stores, r === null ? t.stores = [e] : r.push(e));
}
function ld(e, t, r, u) {
  t.value = r, t.getSnapshot = u, id(t) && cd(e);
}
function od(e, t, r) {
  return r(function() {
    id(t) && cd(e);
  });
}
function id(e) {
  var t = e.getSnapshot;
  e = e.value;
  try {
    var r = t();
    return !At(e, r);
  } catch {
    return !0;
  }
}
function cd(e) {
  var t = Ht(e, 1);
  t !== null && Bt(t, e, 1, -1);
}
function oi(e) {
  var t = Mt();
  return typeof e == "function" && (e = e()), t.memoizedState = t.baseState = e, e = { pending: null, interleaved: null, lanes: 0, dispatch: null, lastRenderedReducer: nu, lastRenderedState: e }, t.queue = e, e = e.dispatch = pp.bind(null, Ne, e), [t.memoizedState, e];
}
function uu(e, t, r, u) {
  return e = { tag: e, create: t, destroy: r, deps: u, next: null }, t = Ne.updateQueue, t === null ? (t = { lastEffect: null, stores: null }, Ne.updateQueue = t, t.lastEffect = e.next = e) : (r = t.lastEffect, r === null ? t.lastEffect = e.next = e : (u = r.next, r.next = e, e.next = u, t.lastEffect = e)), e;
}
function dd() {
  return wt().memoizedState;
}
function Qu(e, t, r, u) {
  var a = Mt();
  Ne.flags |= e, a.memoizedState = uu(1 | t, r, void 0, u === void 0 ? null : u);
}
function $a(e, t, r, u) {
  var a = wt();
  u = u === void 0 ? null : u;
  var s = void 0;
  if (ze !== null) {
    var l = ze.memoizedState;
    if (s = l.destroy, u !== null && Xl(u, l.deps)) {
      a.memoizedState = uu(t, r, s, u);
      return;
    }
  }
  Ne.flags |= e, a.memoizedState = uu(1 | t, r, s, u);
}
function ii(e, t) {
  return Qu(8390656, 8, e, t);
}
function to(e, t) {
  return $a(2048, 8, e, t);
}
function md(e, t) {
  return $a(4, 2, e, t);
}
function pd(e, t) {
  return $a(4, 4, e, t);
}
function fd(e, t) {
  if (typeof t == "function") return e = e(), t(e), function() {
    t(null);
  };
  if (t != null) return e = e(), t.current = e, function() {
    t.current = null;
  };
}
function xd(e, t, r) {
  return r = r != null ? r.concat([e]) : null, $a(4, 4, fd.bind(null, t, e), r);
}
function ro() {
}
function hd(e, t) {
  var r = wt();
  t = t === void 0 ? null : t;
  var u = r.memoizedState;
  return u !== null && t !== null && Xl(t, u[1]) ? u[0] : (r.memoizedState = [e, t], e);
}
function gd(e, t) {
  var r = wt();
  t = t === void 0 ? null : t;
  var u = r.memoizedState;
  return u !== null && t !== null && Xl(t, u[1]) ? u[0] : (e = e(), r.memoizedState = [e, t], e);
}
function bd(e, t, r) {
  return Lr & 21 ? (At(r, t) || (r = Ec(), Ne.lanes |= r, zr |= r, e.baseState = !0), t) : (e.baseState && (e.baseState = !1, st = !0), e.memoizedState = r);
}
function dp(e, t) {
  var r = he;
  he = r !== 0 && 4 > r ? r : 4, e(!0);
  var u = cs.transition;
  cs.transition = {};
  try {
    e(!1), t();
  } finally {
    he = r, cs.transition = u;
  }
}
function yd() {
  return wt().memoizedState;
}
function mp(e, t, r) {
  var u = cr(e);
  if (r = { lane: u, action: r, hasEagerState: !1, eagerState: null, next: null }, vd(e)) Fd(t, r);
  else if (r = td(e, t, r, u), r !== null) {
    var a = nt();
    Bt(r, e, u, a), wd(r, t, u);
  }
}
function pp(e, t, r) {
  var u = cr(e), a = { lane: u, action: r, hasEagerState: !1, eagerState: null, next: null };
  if (vd(e)) Fd(t, a);
  else {
    var s = e.alternate;
    if (e.lanes === 0 && (s === null || s.lanes === 0) && (s = t.lastRenderedReducer, s !== null)) try {
      var l = t.lastRenderedState, o = s(l, r);
      if (a.hasEagerState = !0, a.eagerState = o, At(o, l)) {
        var i = t.interleaved;
        i === null ? (a.next = a, Ql(t)) : (a.next = i.next, i.next = a), t.interleaved = a;
        return;
      }
    } catch {
    } finally {
    }
    r = td(e, t, a, u), r !== null && (a = nt(), Bt(r, e, u, a), wd(r, t, u));
  }
}
function vd(e) {
  var t = e.alternate;
  return e === Ne || t !== null && t === Ne;
}
function Fd(e, t) {
  In = ha = !0;
  var r = e.pending;
  r === null ? t.next = t : (t.next = r.next, r.next = t), e.pending = t;
}
function wd(e, t, r) {
  if (r & 4194240) {
    var u = t.lanes;
    u &= e.pendingLanes, r |= u, t.lanes = r, Ml(e, r);
  }
}
var ga = { readContext: Ft, useCallback: Qe, useContext: Qe, useEffect: Qe, useImperativeHandle: Qe, useInsertionEffect: Qe, useLayoutEffect: Qe, useMemo: Qe, useReducer: Qe, useRef: Qe, useState: Qe, useDebugValue: Qe, useDeferredValue: Qe, useTransition: Qe, useMutableSource: Qe, useSyncExternalStore: Qe, useId: Qe, unstable_isNewReconciler: !1 }, fp = { readContext: Ft, useCallback: function(e, t) {
  return Mt().memoizedState = [e, t === void 0 ? null : t], e;
}, useContext: Ft, useEffect: ii, useImperativeHandle: function(e, t, r) {
  return r = r != null ? r.concat([e]) : null, Qu(4194308, 4, fd.bind(null, t, e), r);
}, useLayoutEffect: function(e, t) {
  return Qu(4194308, 4, e, t);
}, useInsertionEffect: function(e, t) {
  return Qu(4, 2, e, t);
}, useMemo: function(e, t) {
  var r = Mt();
  return t = t === void 0 ? null : t, e = e(), r.memoizedState = [e, t], e;
}, useReducer: function(e, t, r) {
  var u = Mt();
  return t = r !== void 0 ? r(t) : t, u.memoizedState = u.baseState = t, e = { pending: null, interleaved: null, lanes: 0, dispatch: null, lastRenderedReducer: e, lastRenderedState: t }, u.queue = e, e = e.dispatch = mp.bind(null, Ne, e), [u.memoizedState, e];
}, useRef: function(e) {
  var t = Mt();
  return e = { current: e }, t.memoizedState = e;
}, useState: oi, useDebugValue: ro, useDeferredValue: function(e) {
  return Mt().memoizedState = e;
}, useTransition: function() {
  var e = oi(!1), t = e[0];
  return e = dp.bind(null, e[1]), Mt().memoizedState = e, [t, e];
}, useMutableSource: function() {
}, useSyncExternalStore: function(e, t, r) {
  var u = Ne, a = Mt();
  if (je) {
    if (r === void 0) throw Error(L(407));
    r = r();
  } else {
    if (r = t(), Re === null) throw Error(L(349));
    Lr & 30 || sd(u, t, r);
  }
  a.memoizedState = r;
  var s = { value: r, getSnapshot: t };
  return a.queue = s, ii(od.bind(null, u, s, e), [e]), u.flags |= 2048, uu(9, ld.bind(null, u, s, r, t), void 0, null), r;
}, useId: function() {
  var e = Mt(), t = Re.identifierPrefix;
  if (je) {
    var r = Rt, u = It;
    r = (u & ~(1 << 32 - Nt(u) - 1)).toString(32) + r, t = ":" + t + "R" + r, r = ru++, 0 < r && (t += "H" + r.toString(32)), t += ":";
  } else r = cp++, t = ":" + t + "r" + r.toString(32) + ":";
  return e.memoizedState = t;
}, unstable_isNewReconciler: !1 }, xp = { readContext: Ft, useCallback: hd, useContext: Ft, useEffect: to, useImperativeHandle: xd, useInsertionEffect: md, useLayoutEffect: pd, useMemo: gd, useReducer: ds, useRef: dd, useState: function() {
  return ds(nu);
}, useDebugValue: ro, useDeferredValue: function(e) {
  var t = wt();
  return bd(t, ze.memoizedState, e);
}, useTransition: function() {
  var e = ds(nu)[0], t = wt().memoizedState;
  return [e, t];
}, useMutableSource: ud, useSyncExternalStore: ad, useId: yd, unstable_isNewReconciler: !1 }, hp = { readContext: Ft, useCallback: hd, useContext: Ft, useEffect: to, useImperativeHandle: xd, useInsertionEffect: md, useLayoutEffect: pd, useMemo: gd, useReducer: ms, useRef: dd, useState: function() {
  return ms(nu);
}, useDebugValue: ro, useDeferredValue: function(e) {
  var t = wt();
  return ze === null ? t.memoizedState = e : bd(t, ze.memoizedState, e);
}, useTransition: function() {
  var e = ms(nu)[0], t = wt().memoizedState;
  return [e, t];
}, useMutableSource: ud, useSyncExternalStore: ad, useId: yd, unstable_isNewReconciler: !1 };
function kt(e, t) {
  if (e && e.defaultProps) {
    t = Be({}, t), e = e.defaultProps;
    for (var r in e) t[r] === void 0 && (t[r] = e[r]);
    return t;
  }
  return t;
}
function tl(e, t, r, u) {
  t = e.memoizedState, r = r(u, t), r = r == null ? t : Be({}, t, r), e.memoizedState = r, e.lanes === 0 && (e.updateQueue.baseState = r);
}
var La = { isMounted: function(e) {
  return (e = e._reactInternals) ? Ir(e) === e : !1;
}, enqueueSetState: function(e, t, r) {
  e = e._reactInternals;
  var u = nt(), a = cr(e), s = Ut(u, a);
  s.payload = t, r != null && (s.callback = r), t = or(e, s, a), t !== null && (Bt(t, e, a, u), Vu(t, e, a));
}, enqueueReplaceState: function(e, t, r) {
  e = e._reactInternals;
  var u = nt(), a = cr(e), s = Ut(u, a);
  s.tag = 1, s.payload = t, r != null && (s.callback = r), t = or(e, s, a), t !== null && (Bt(t, e, a, u), Vu(t, e, a));
}, enqueueForceUpdate: function(e, t) {
  e = e._reactInternals;
  var r = nt(), u = cr(e), a = Ut(r, u);
  a.tag = 2, t != null && (a.callback = t), t = or(e, a, u), t !== null && (Bt(t, e, u, r), Vu(t, e, u));
} };
function ci(e, t, r, u, a, s, l) {
  return e = e.stateNode, typeof e.shouldComponentUpdate == "function" ? e.shouldComponentUpdate(u, s, l) : t.prototype && t.prototype.isPureReactComponent ? !Zn(r, u) || !Zn(a, s) : !0;
}
function Ed(e, t, r) {
  var u = !1, a = xr, s = t.contextType;
  return typeof s == "object" && s !== null ? s = Ft(s) : (a = ot(t) ? Mr : Xe.current, u = t.contextTypes, s = (u = u != null) ? dn(e, a) : xr), t = new t(r, s), e.memoizedState = t.state !== null && t.state !== void 0 ? t.state : null, t.updater = La, e.stateNode = t, t._reactInternals = e, u && (e = e.stateNode, e.__reactInternalMemoizedUnmaskedChildContext = a, e.__reactInternalMemoizedMaskedChildContext = s), t;
}
function di(e, t, r, u) {
  e = t.state, typeof t.componentWillReceiveProps == "function" && t.componentWillReceiveProps(r, u), typeof t.UNSAFE_componentWillReceiveProps == "function" && t.UNSAFE_componentWillReceiveProps(r, u), t.state !== e && La.enqueueReplaceState(t, t.state, null);
}
function rl(e, t, r, u) {
  var a = e.stateNode;
  a.props = r, a.state = e.memoizedState, a.refs = {}, Kl(e);
  var s = t.contextType;
  typeof s == "object" && s !== null ? a.context = Ft(s) : (s = ot(t) ? Mr : Xe.current, a.context = dn(e, s)), a.state = e.memoizedState, s = t.getDerivedStateFromProps, typeof s == "function" && (tl(e, t, s, r), a.state = e.memoizedState), typeof t.getDerivedStateFromProps == "function" || typeof a.getSnapshotBeforeUpdate == "function" || typeof a.UNSAFE_componentWillMount != "function" && typeof a.componentWillMount != "function" || (t = a.state, typeof a.componentWillMount == "function" && a.componentWillMount(), typeof a.UNSAFE_componentWillMount == "function" && a.UNSAFE_componentWillMount(), t !== a.state && La.enqueueReplaceState(a, a.state, null), fa(e, r, a, u), a.state = e.memoizedState), typeof a.componentDidMount == "function" && (e.flags |= 4194308);
}
function xn(e, t) {
  try {
    var r = "", u = t;
    do
      r += q0(u), u = u.return;
    while (u);
    var a = r;
  } catch (s) {
    a = `
Error generating stack: ` + s.message + `
` + s.stack;
  }
  return { value: e, source: t, stack: a, digest: null };
}
function ps(e, t, r) {
  return { value: e, source: null, stack: r ?? null, digest: t ?? null };
}
function nl(e, t) {
  try {
    console.error(t.value);
  } catch (r) {
    setTimeout(function() {
      throw r;
    });
  }
}
var gp = typeof WeakMap == "function" ? WeakMap : Map;
function kd(e, t, r) {
  r = Ut(-1, r), r.tag = 3, r.payload = { element: null };
  var u = t.value;
  return r.callback = function() {
    ya || (ya = !0, ml = u), nl(e, t);
  }, r;
}
function jd(e, t, r) {
  r = Ut(-1, r), r.tag = 3;
  var u = e.type.getDerivedStateFromError;
  if (typeof u == "function") {
    var a = t.value;
    r.payload = function() {
      return u(a);
    }, r.callback = function() {
      nl(e, t);
    };
  }
  var s = e.stateNode;
  return s !== null && typeof s.componentDidCatch == "function" && (r.callback = function() {
    nl(e, t), typeof u != "function" && (ir === null ? ir = /* @__PURE__ */ new Set([this]) : ir.add(this));
    var l = t.stack;
    this.componentDidCatch(t.value, { componentStack: l !== null ? l : "" });
  }), r;
}
function mi(e, t, r) {
  var u = e.pingCache;
  if (u === null) {
    u = e.pingCache = new gp();
    var a = /* @__PURE__ */ new Set();
    u.set(t, a);
  } else a = u.get(t), a === void 0 && (a = /* @__PURE__ */ new Set(), u.set(t, a));
  a.has(r) || (a.add(r), e = _p.bind(null, e, t, r), t.then(e, e));
}
function pi(e) {
  do {
    var t;
    if ((t = e.tag === 13) && (t = e.memoizedState, t = t !== null ? t.dehydrated !== null : !0), t) return e;
    e = e.return;
  } while (e !== null);
  return null;
}
function fi(e, t, r, u, a) {
  return e.mode & 1 ? (e.flags |= 65536, e.lanes = a, e) : (e === t ? e.flags |= 65536 : (e.flags |= 128, r.flags |= 131072, r.flags &= -52805, r.tag === 1 && (r.alternate === null ? r.tag = 17 : (t = Ut(-1, 1), t.tag = 2, or(r, t, 1))), r.lanes |= 1), e);
}
var bp = Kt.ReactCurrentOwner, st = !1;
function tt(e, t, r, u) {
  t.child = e === null ? ed(t, null, r, u) : pn(t, e.child, r, u);
}
function xi(e, t, r, u, a) {
  r = r.render;
  var s = t.ref;
  return ln(t, a), u = Jl(e, t, r, u, s, a), r = eo(), e !== null && !st ? (t.updateQueue = e.updateQueue, t.flags &= -2053, e.lanes &= ~a, Vt(e, t, a)) : (je && r && Ol(t), t.flags |= 1, tt(e, t, u, a), t.child);
}
function hi(e, t, r, u, a) {
  if (e === null) {
    var s = r.type;
    return typeof s == "function" && !co(s) && s.defaultProps === void 0 && r.compare === null && r.defaultProps === void 0 ? (t.tag = 15, t.type = s, Cd(e, t, s, u, a)) : (e = Gu(r.type, null, u, t, t.mode, a), e.ref = t.ref, e.return = t, t.child = e);
  }
  if (s = e.child, !(e.lanes & a)) {
    var l = s.memoizedProps;
    if (r = r.compare, r = r !== null ? r : Zn, r(l, u) && e.ref === t.ref) return Vt(e, t, a);
  }
  return t.flags |= 1, e = dr(s, u), e.ref = t.ref, e.return = t, t.child = e;
}
function Cd(e, t, r, u, a) {
  if (e !== null) {
    var s = e.memoizedProps;
    if (Zn(s, u) && e.ref === t.ref) if (st = !1, t.pendingProps = u = s, (e.lanes & a) !== 0) e.flags & 131072 && (st = !0);
    else return t.lanes = e.lanes, Vt(e, t, a);
  }
  return ul(e, t, r, u, a);
}
function Nd(e, t, r) {
  var u = t.pendingProps, a = u.children, s = e !== null ? e.memoizedState : null;
  if (u.mode === "hidden") if (!(t.mode & 1)) t.memoizedState = { baseLanes: 0, cachePool: null, transitions: null }, ve(en, dt), dt |= r;
  else {
    if (!(r & 1073741824)) return e = s !== null ? s.baseLanes | r : r, t.lanes = t.childLanes = 1073741824, t.memoizedState = { baseLanes: e, cachePool: null, transitions: null }, t.updateQueue = null, ve(en, dt), dt |= e, null;
    t.memoizedState = { baseLanes: 0, cachePool: null, transitions: null }, u = s !== null ? s.baseLanes : r, ve(en, dt), dt |= u;
  }
  else s !== null ? (u = s.baseLanes | r, t.memoizedState = null) : u = r, ve(en, dt), dt |= u;
  return tt(e, t, a, r), t.child;
}
function Bd(e, t) {
  var r = t.ref;
  (e === null && r !== null || e !== null && e.ref !== r) && (t.flags |= 512, t.flags |= 2097152);
}
function ul(e, t, r, u, a) {
  var s = ot(r) ? Mr : Xe.current;
  return s = dn(t, s), ln(t, a), r = Jl(e, t, r, u, s, a), u = eo(), e !== null && !st ? (t.updateQueue = e.updateQueue, t.flags &= -2053, e.lanes &= ~a, Vt(e, t, a)) : (je && u && Ol(t), t.flags |= 1, tt(e, t, r, a), t.child);
}
function gi(e, t, r, u, a) {
  if (ot(r)) {
    var s = !0;
    ia(t);
  } else s = !1;
  if (ln(t, a), t.stateNode === null) Ku(e, t), Ed(t, r, u), rl(t, r, u, a), u = !0;
  else if (e === null) {
    var l = t.stateNode, o = t.memoizedProps;
    l.props = o;
    var i = l.context, m = r.contextType;
    typeof m == "object" && m !== null ? m = Ft(m) : (m = ot(r) ? Mr : Xe.current, m = dn(t, m));
    var F = r.getDerivedStateFromProps, v = typeof F == "function" || typeof l.getSnapshotBeforeUpdate == "function";
    v || typeof l.UNSAFE_componentWillReceiveProps != "function" && typeof l.componentWillReceiveProps != "function" || (o !== u || i !== m) && di(t, l, u, m), Jt = !1;
    var g = t.memoizedState;
    l.state = g, fa(t, u, l, a), i = t.memoizedState, o !== u || g !== i || lt.current || Jt ? (typeof F == "function" && (tl(t, r, F, u), i = t.memoizedState), (o = Jt || ci(t, r, o, u, g, i, m)) ? (v || typeof l.UNSAFE_componentWillMount != "function" && typeof l.componentWillMount != "function" || (typeof l.componentWillMount == "function" && l.componentWillMount(), typeof l.UNSAFE_componentWillMount == "function" && l.UNSAFE_componentWillMount()), typeof l.componentDidMount == "function" && (t.flags |= 4194308)) : (typeof l.componentDidMount == "function" && (t.flags |= 4194308), t.memoizedProps = u, t.memoizedState = i), l.props = u, l.state = i, l.context = m, u = o) : (typeof l.componentDidMount == "function" && (t.flags |= 4194308), u = !1);
  } else {
    l = t.stateNode, rd(e, t), o = t.memoizedProps, m = t.type === t.elementType ? o : kt(t.type, o), l.props = m, v = t.pendingProps, g = l.context, i = r.contextType, typeof i == "object" && i !== null ? i = Ft(i) : (i = ot(r) ? Mr : Xe.current, i = dn(t, i));
    var j = r.getDerivedStateFromProps;
    (F = typeof j == "function" || typeof l.getSnapshotBeforeUpdate == "function") || typeof l.UNSAFE_componentWillReceiveProps != "function" && typeof l.componentWillReceiveProps != "function" || (o !== v || g !== i) && di(t, l, u, i), Jt = !1, g = t.memoizedState, l.state = g, fa(t, u, l, a);
    var B = t.memoizedState;
    o !== v || g !== B || lt.current || Jt ? (typeof j == "function" && (tl(t, r, j, u), B = t.memoizedState), (m = Jt || ci(t, r, m, u, g, B, i) || !1) ? (F || typeof l.UNSAFE_componentWillUpdate != "function" && typeof l.componentWillUpdate != "function" || (typeof l.componentWillUpdate == "function" && l.componentWillUpdate(u, B, i), typeof l.UNSAFE_componentWillUpdate == "function" && l.UNSAFE_componentWillUpdate(u, B, i)), typeof l.componentDidUpdate == "function" && (t.flags |= 4), typeof l.getSnapshotBeforeUpdate == "function" && (t.flags |= 1024)) : (typeof l.componentDidUpdate != "function" || o === e.memoizedProps && g === e.memoizedState || (t.flags |= 4), typeof l.getSnapshotBeforeUpdate != "function" || o === e.memoizedProps && g === e.memoizedState || (t.flags |= 1024), t.memoizedProps = u, t.memoizedState = B), l.props = u, l.state = B, l.context = i, u = m) : (typeof l.componentDidUpdate != "function" || o === e.memoizedProps && g === e.memoizedState || (t.flags |= 4), typeof l.getSnapshotBeforeUpdate != "function" || o === e.memoizedProps && g === e.memoizedState || (t.flags |= 1024), u = !1);
  }
  return al(e, t, r, u, s, a);
}
function al(e, t, r, u, a, s) {
  Bd(e, t);
  var l = (t.flags & 128) !== 0;
  if (!u && !l) return a && ri(t, r, !1), Vt(e, t, s);
  u = t.stateNode, bp.current = t;
  var o = l && typeof r.getDerivedStateFromError != "function" ? null : u.render();
  return t.flags |= 1, e !== null && l ? (t.child = pn(t, e.child, null, s), t.child = pn(t, null, o, s)) : tt(e, t, o, s), t.memoizedState = u.state, a && ri(t, r, !0), t.child;
}
function Ad(e) {
  var t = e.stateNode;
  t.pendingContext ? ti(e, t.pendingContext, t.pendingContext !== t.context) : t.context && ti(e, t.context, !1), Yl(e, t.containerInfo);
}
function bi(e, t, r, u, a) {
  return mn(), Ul(a), t.flags |= 256, tt(e, t, r, u), t.child;
}
var sl = { dehydrated: null, treeContext: null, retryLane: 0 };
function ll(e) {
  return { baseLanes: e, cachePool: null, transitions: null };
}
function Dd(e, t, r) {
  var u = t.pendingProps, a = Ce.current, s = !1, l = (t.flags & 128) !== 0, o;
  if ((o = l) || (o = e !== null && e.memoizedState === null ? !1 : (a & 2) !== 0), o ? (s = !0, t.flags &= -129) : (e === null || e.memoizedState !== null) && (a |= 1), ve(Ce, a & 1), e === null) return Js(t), e = t.memoizedState, e !== null && (e = e.dehydrated, e !== null) ? (t.mode & 1 ? e.data === "$!" ? t.lanes = 8 : t.lanes = 1073741824 : t.lanes = 1, null) : (l = u.children, e = u.fallback, s ? (u = t.mode, s = t.child, l = { mode: "hidden", children: l }, !(u & 1) && s !== null ? (s.childLanes = 0, s.pendingProps = l) : s = Ta(l, u, 0, null), e = Dr(e, u, r, null), s.return = t, e.return = t, s.sibling = e, t.child = s, t.child.memoizedState = ll(r), t.memoizedState = sl, e) : no(t, l));
  if (a = e.memoizedState, a !== null && (o = a.dehydrated, o !== null)) return yp(e, t, l, u, o, a, r);
  if (s) {
    s = u.fallback, l = t.mode, a = e.child, o = a.sibling;
    var i = { mode: "hidden", children: u.children };
    return !(l & 1) && t.child !== a ? (u = t.child, u.childLanes = 0, u.pendingProps = i, t.deletions = null) : (u = dr(a, i), u.subtreeFlags = a.subtreeFlags & 14680064), o !== null ? s = dr(o, s) : (s = Dr(s, l, r, null), s.flags |= 2), s.return = t, u.return = t, u.sibling = s, t.child = u, u = s, s = t.child, l = e.child.memoizedState, l = l === null ? ll(r) : { baseLanes: l.baseLanes | r, cachePool: null, transitions: l.transitions }, s.memoizedState = l, s.childLanes = e.childLanes & ~r, t.memoizedState = sl, u;
  }
  return s = e.child, e = s.sibling, u = dr(s, { mode: "visible", children: u.children }), !(t.mode & 1) && (u.lanes = r), u.return = t, u.sibling = null, e !== null && (r = t.deletions, r === null ? (t.deletions = [e], t.flags |= 16) : r.push(e)), t.child = u, t.memoizedState = null, u;
}
function no(e, t) {
  return t = Ta({ mode: "visible", children: t }, e.mode, 0, null), t.return = e, e.child = t;
}
function _u(e, t, r, u) {
  return u !== null && Ul(u), pn(t, e.child, null, r), e = no(t, t.pendingProps.children), e.flags |= 2, t.memoizedState = null, e;
}
function yp(e, t, r, u, a, s, l) {
  if (r) return t.flags & 256 ? (t.flags &= -257, u = ps(Error(L(422))), _u(e, t, l, u)) : t.memoizedState !== null ? (t.child = e.child, t.flags |= 128, null) : (s = u.fallback, a = t.mode, u = Ta({ mode: "visible", children: u.children }, a, 0, null), s = Dr(s, a, l, null), s.flags |= 2, u.return = t, s.return = t, u.sibling = s, t.child = u, t.mode & 1 && pn(t, e.child, null, l), t.child.memoizedState = ll(l), t.memoizedState = sl, s);
  if (!(t.mode & 1)) return _u(e, t, l, null);
  if (a.data === "$!") {
    if (u = a.nextSibling && a.nextSibling.dataset, u) var o = u.dgst;
    return u = o, s = Error(L(419)), u = ps(s, u, void 0), _u(e, t, l, u);
  }
  if (o = (l & e.childLanes) !== 0, st || o) {
    if (u = Re, u !== null) {
      switch (l & -l) {
        case 4:
          a = 2;
          break;
        case 16:
          a = 8;
          break;
        case 64:
        case 128:
        case 256:
        case 512:
        case 1024:
        case 2048:
        case 4096:
        case 8192:
        case 16384:
        case 32768:
        case 65536:
        case 131072:
        case 262144:
        case 524288:
        case 1048576:
        case 2097152:
        case 4194304:
        case 8388608:
        case 16777216:
        case 33554432:
        case 67108864:
          a = 32;
          break;
        case 536870912:
          a = 268435456;
          break;
        default:
          a = 0;
      }
      a = a & (u.suspendedLanes | l) ? 0 : a, a !== 0 && a !== s.retryLane && (s.retryLane = a, Ht(e, a), Bt(u, e, a, -1));
    }
    return io(), u = ps(Error(L(421))), _u(e, t, l, u);
  }
  return a.data === "$?" ? (t.flags |= 128, t.child = e.child, t = Sp.bind(null, e), a._reactRetry = t, null) : (e = s.treeContext, mt = lr(a.nextSibling), pt = t, je = !0, Ct = null, e !== null && (gt[bt++] = It, gt[bt++] = Rt, gt[bt++] = $r, It = e.id, Rt = e.overflow, $r = t), t = no(t, u.children), t.flags |= 4096, t);
}
function yi(e, t, r) {
  e.lanes |= t;
  var u = e.alternate;
  u !== null && (u.lanes |= t), el(e.return, t, r);
}
function fs(e, t, r, u, a) {
  var s = e.memoizedState;
  s === null ? e.memoizedState = { isBackwards: t, rendering: null, renderingStartTime: 0, last: u, tail: r, tailMode: a } : (s.isBackwards = t, s.rendering = null, s.renderingStartTime = 0, s.last = u, s.tail = r, s.tailMode = a);
}
function _d(e, t, r) {
  var u = t.pendingProps, a = u.revealOrder, s = u.tail;
  if (tt(e, t, u.children, r), u = Ce.current, u & 2) u = u & 1 | 2, t.flags |= 128;
  else {
    if (e !== null && e.flags & 128) e: for (e = t.child; e !== null; ) {
      if (e.tag === 13) e.memoizedState !== null && yi(e, r, t);
      else if (e.tag === 19) yi(e, r, t);
      else if (e.child !== null) {
        e.child.return = e, e = e.child;
        continue;
      }
      if (e === t) break e;
      for (; e.sibling === null; ) {
        if (e.return === null || e.return === t) break e;
        e = e.return;
      }
      e.sibling.return = e.return, e = e.sibling;
    }
    u &= 1;
  }
  if (ve(Ce, u), !(t.mode & 1)) t.memoizedState = null;
  else switch (a) {
    case "forwards":
      for (r = t.child, a = null; r !== null; ) e = r.alternate, e !== null && xa(e) === null && (a = r), r = r.sibling;
      r = a, r === null ? (a = t.child, t.child = null) : (a = r.sibling, r.sibling = null), fs(t, !1, a, r, s);
      break;
    case "backwards":
      for (r = null, a = t.child, t.child = null; a !== null; ) {
        if (e = a.alternate, e !== null && xa(e) === null) {
          t.child = a;
          break;
        }
        e = a.sibling, a.sibling = r, r = a, a = e;
      }
      fs(t, !0, r, null, s);
      break;
    case "together":
      fs(t, !1, null, null, void 0);
      break;
    default:
      t.memoizedState = null;
  }
  return t.child;
}
function Ku(e, t) {
  !(t.mode & 1) && e !== null && (e.alternate = null, t.alternate = null, t.flags |= 2);
}
function Vt(e, t, r) {
  if (e !== null && (t.dependencies = e.dependencies), zr |= t.lanes, !(r & t.childLanes)) return null;
  if (e !== null && t.child !== e.child) throw Error(L(153));
  if (t.child !== null) {
    for (e = t.child, r = dr(e, e.pendingProps), t.child = r, r.return = t; e.sibling !== null; ) e = e.sibling, r = r.sibling = dr(e, e.pendingProps), r.return = t;
    r.sibling = null;
  }
  return t.child;
}
function vp(e, t, r) {
  switch (t.tag) {
    case 3:
      Ad(t), mn();
      break;
    case 5:
      nd(t);
      break;
    case 1:
      ot(t.type) && ia(t);
      break;
    case 4:
      Yl(t, t.stateNode.containerInfo);
      break;
    case 10:
      var u = t.type._context, a = t.memoizedProps.value;
      ve(ma, u._currentValue), u._currentValue = a;
      break;
    case 13:
      if (u = t.memoizedState, u !== null) return u.dehydrated !== null ? (ve(Ce, Ce.current & 1), t.flags |= 128, null) : r & t.child.childLanes ? Dd(e, t, r) : (ve(Ce, Ce.current & 1), e = Vt(e, t, r), e !== null ? e.sibling : null);
      ve(Ce, Ce.current & 1);
      break;
    case 19:
      if (u = (r & t.childLanes) !== 0, e.flags & 128) {
        if (u) return _d(e, t, r);
        t.flags |= 128;
      }
      if (a = t.memoizedState, a !== null && (a.rendering = null, a.tail = null, a.lastEffect = null), ve(Ce, Ce.current), u) break;
      return null;
    case 22:
    case 23:
      return t.lanes = 0, Nd(e, t, r);
  }
  return Vt(e, t, r);
}
var Sd, ol, Md, $d;
Sd = function(e, t) {
  for (var r = t.child; r !== null; ) {
    if (r.tag === 5 || r.tag === 6) e.appendChild(r.stateNode);
    else if (r.tag !== 4 && r.child !== null) {
      r.child.return = r, r = r.child;
      continue;
    }
    if (r === t) break;
    for (; r.sibling === null; ) {
      if (r.return === null || r.return === t) return;
      r = r.return;
    }
    r.sibling.return = r.return, r = r.sibling;
  }
}, ol = function() {
}, Md = function(e, t, r, u) {
  var a = e.memoizedProps;
  if (a !== u) {
    e = t.stateNode, Cr(zt.current);
    var s = null;
    switch (r) {
      case "input":
        a = Ds(e, a), u = Ds(e, u), s = [];
        break;
      case "select":
        a = Be({}, a, { value: void 0 }), u = Be({}, u, { value: void 0 }), s = [];
        break;
      case "textarea":
        a = Ms(e, a), u = Ms(e, u), s = [];
        break;
      default:
        typeof a.onClick != "function" && typeof u.onClick == "function" && (e.onclick = la);
    }
    Ls(r, u);
    var l;
    r = null;
    for (m in a) if (!u.hasOwnProperty(m) && a.hasOwnProperty(m) && a[m] != null) if (m === "style") {
      var o = a[m];
      for (l in o) o.hasOwnProperty(l) && (r || (r = {}), r[l] = "");
    } else m !== "dangerouslySetInnerHTML" && m !== "children" && m !== "suppressContentEditableWarning" && m !== "suppressHydrationWarning" && m !== "autoFocus" && (Un.hasOwnProperty(m) ? s || (s = []) : (s = s || []).push(m, null));
    for (m in u) {
      var i = u[m];
      if (o = a?.[m], u.hasOwnProperty(m) && i !== o && (i != null || o != null)) if (m === "style") if (o) {
        for (l in o) !o.hasOwnProperty(l) || i && i.hasOwnProperty(l) || (r || (r = {}), r[l] = "");
        for (l in i) i.hasOwnProperty(l) && o[l] !== i[l] && (r || (r = {}), r[l] = i[l]);
      } else r || (s || (s = []), s.push(m, r)), r = i;
      else m === "dangerouslySetInnerHTML" ? (i = i ? i.__html : void 0, o = o ? o.__html : void 0, i != null && o !== i && (s = s || []).push(m, i)) : m === "children" ? typeof i != "string" && typeof i != "number" || (s = s || []).push(m, "" + i) : m !== "suppressContentEditableWarning" && m !== "suppressHydrationWarning" && (Un.hasOwnProperty(m) ? (i != null && m === "onScroll" && Fe("scroll", e), s || o === i || (s = [])) : (s = s || []).push(m, i));
    }
    r && (s = s || []).push("style", r);
    var m = s;
    (t.updateQueue = m) && (t.flags |= 4);
  }
}, $d = function(e, t, r, u) {
  r !== u && (t.flags |= 4);
};
function Nn(e, t) {
  if (!je) switch (e.tailMode) {
    case "hidden":
      t = e.tail;
      for (var r = null; t !== null; ) t.alternate !== null && (r = t), t = t.sibling;
      r === null ? e.tail = null : r.sibling = null;
      break;
    case "collapsed":
      r = e.tail;
      for (var u = null; r !== null; ) r.alternate !== null && (u = r), r = r.sibling;
      u === null ? t || e.tail === null ? e.tail = null : e.tail.sibling = null : u.sibling = null;
  }
}
function Ke(e) {
  var t = e.alternate !== null && e.alternate.child === e.child, r = 0, u = 0;
  if (t) for (var a = e.child; a !== null; ) r |= a.lanes | a.childLanes, u |= a.subtreeFlags & 14680064, u |= a.flags & 14680064, a.return = e, a = a.sibling;
  else for (a = e.child; a !== null; ) r |= a.lanes | a.childLanes, u |= a.subtreeFlags, u |= a.flags, a.return = e, a = a.sibling;
  return e.subtreeFlags |= u, e.childLanes = r, t;
}
function Fp(e, t, r) {
  var u = t.pendingProps;
  switch (Hl(t), t.tag) {
    case 2:
    case 16:
    case 15:
    case 0:
    case 11:
    case 7:
    case 8:
    case 12:
    case 9:
    case 14:
      return Ke(t), null;
    case 1:
      return ot(t.type) && oa(), Ke(t), null;
    case 3:
      return u = t.stateNode, fn(), we(lt), we(Xe), Gl(), u.pendingContext && (u.context = u.pendingContext, u.pendingContext = null), (e === null || e.child === null) && (Au(t) ? t.flags |= 4 : e === null || e.memoizedState.isDehydrated && !(t.flags & 256) || (t.flags |= 1024, Ct !== null && (xl(Ct), Ct = null))), ol(e, t), Ke(t), null;
    case 5:
      Zl(t);
      var a = Cr(tu.current);
      if (r = t.type, e !== null && t.stateNode != null) Md(e, t, r, u, a), e.ref !== t.ref && (t.flags |= 512, t.flags |= 2097152);
      else {
        if (!u) {
          if (t.stateNode === null) throw Error(L(166));
          return Ke(t), null;
        }
        if (e = Cr(zt.current), Au(t)) {
          u = t.stateNode, r = t.type;
          var s = t.memoizedProps;
          switch (u[$t] = t, u[Jn] = s, e = (t.mode & 1) !== 0, r) {
            case "dialog":
              Fe("cancel", u), Fe("close", u);
              break;
            case "iframe":
            case "object":
            case "embed":
              Fe("load", u);
              break;
            case "video":
            case "audio":
              for (a = 0; a < Mn.length; a++) Fe(Mn[a], u);
              break;
            case "source":
              Fe("error", u);
              break;
            case "img":
            case "image":
            case "link":
              Fe("error", u), Fe("load", u);
              break;
            case "details":
              Fe("toggle", u);
              break;
            case "input":
              Bo(u, s), Fe("invalid", u);
              break;
            case "select":
              u._wrapperState = { wasMultiple: !!s.multiple }, Fe("invalid", u);
              break;
            case "textarea":
              Do(u, s), Fe("invalid", u);
          }
          Ls(r, s), a = null;
          for (var l in s) if (s.hasOwnProperty(l)) {
            var o = s[l];
            l === "children" ? typeof o == "string" ? u.textContent !== o && (s.suppressHydrationWarning !== !0 && Bu(u.textContent, o, e), a = ["children", o]) : typeof o == "number" && u.textContent !== "" + o && (s.suppressHydrationWarning !== !0 && Bu(u.textContent, o, e), a = ["children", "" + o]) : Un.hasOwnProperty(l) && o != null && l === "onScroll" && Fe("scroll", u);
          }
          switch (r) {
            case "input":
              vu(u), Ao(u, s, !0);
              break;
            case "textarea":
              vu(u), _o(u);
              break;
            case "select":
            case "option":
              break;
            default:
              typeof s.onClick == "function" && (u.onclick = la);
          }
          u = a, t.updateQueue = u, u !== null && (t.flags |= 4);
        } else {
          l = a.nodeType === 9 ? a : a.ownerDocument, e === "http://www.w3.org/1999/xhtml" && (e = oc(r)), e === "http://www.w3.org/1999/xhtml" ? r === "script" ? (e = l.createElement("div"), e.innerHTML = "<script><\/script>", e = e.removeChild(e.firstChild)) : typeof u.is == "string" ? e = l.createElement(r, { is: u.is }) : (e = l.createElement(r), r === "select" && (l = e, u.multiple ? l.multiple = !0 : u.size && (l.size = u.size))) : e = l.createElementNS(e, r), e[$t] = t, e[Jn] = u, Sd(e, t, !1, !1), t.stateNode = e;
          e: {
            switch (l = zs(r, u), r) {
              case "dialog":
                Fe("cancel", e), Fe("close", e), a = u;
                break;
              case "iframe":
              case "object":
              case "embed":
                Fe("load", e), a = u;
                break;
              case "video":
              case "audio":
                for (a = 0; a < Mn.length; a++) Fe(Mn[a], e);
                a = u;
                break;
              case "source":
                Fe("error", e), a = u;
                break;
              case "img":
              case "image":
              case "link":
                Fe("error", e), Fe("load", e), a = u;
                break;
              case "details":
                Fe("toggle", e), a = u;
                break;
              case "input":
                Bo(e, u), a = Ds(e, u), Fe("invalid", e);
                break;
              case "option":
                a = u;
                break;
              case "select":
                e._wrapperState = { wasMultiple: !!u.multiple }, a = Be({}, u, { value: void 0 }), Fe("invalid", e);
                break;
              case "textarea":
                Do(e, u), a = Ms(e, u), Fe("invalid", e);
                break;
              default:
                a = u;
            }
            Ls(r, a), o = a;
            for (s in o) if (o.hasOwnProperty(s)) {
              var i = o[s];
              s === "style" ? dc(e, i) : s === "dangerouslySetInnerHTML" ? (i = i ? i.__html : void 0, i != null && ic(e, i)) : s === "children" ? typeof i == "string" ? (r !== "textarea" || i !== "") && qn(e, i) : typeof i == "number" && qn(e, "" + i) : s !== "suppressContentEditableWarning" && s !== "suppressHydrationWarning" && s !== "autoFocus" && (Un.hasOwnProperty(s) ? i != null && s === "onScroll" && Fe("scroll", e) : i != null && Nl(e, s, i, l));
            }
            switch (r) {
              case "input":
                vu(e), Ao(e, u, !1);
                break;
              case "textarea":
                vu(e), _o(e);
                break;
              case "option":
                u.value != null && e.setAttribute("value", "" + fr(u.value));
                break;
              case "select":
                e.multiple = !!u.multiple, s = u.value, s != null ? nn(e, !!u.multiple, s, !1) : u.defaultValue != null && nn(e, !!u.multiple, u.defaultValue, !0);
                break;
              default:
                typeof a.onClick == "function" && (e.onclick = la);
            }
            switch (r) {
              case "button":
              case "input":
              case "select":
              case "textarea":
                u = !!u.autoFocus;
                break e;
              case "img":
                u = !0;
                break e;
              default:
                u = !1;
            }
          }
          u && (t.flags |= 4);
        }
        t.ref !== null && (t.flags |= 512, t.flags |= 2097152);
      }
      return Ke(t), null;
    case 6:
      if (e && t.stateNode != null) $d(e, t, e.memoizedProps, u);
      else {
        if (typeof u != "string" && t.stateNode === null) throw Error(L(166));
        if (r = Cr(tu.current), Cr(zt.current), Au(t)) {
          if (u = t.stateNode, r = t.memoizedProps, u[$t] = t, (s = u.nodeValue !== r) && (e = pt, e !== null)) switch (e.tag) {
            case 3:
              Bu(u.nodeValue, r, (e.mode & 1) !== 0);
              break;
            case 5:
              e.memoizedProps.suppressHydrationWarning !== !0 && Bu(u.nodeValue, r, (e.mode & 1) !== 0);
          }
          s && (t.flags |= 4);
        } else u = (r.nodeType === 9 ? r : r.ownerDocument).createTextNode(u), u[$t] = t, t.stateNode = u;
      }
      return Ke(t), null;
    case 13:
      if (we(Ce), u = t.memoizedState, e === null || e.memoizedState !== null && e.memoizedState.dehydrated !== null) {
        if (je && mt !== null && t.mode & 1 && !(t.flags & 128)) Xc(), mn(), t.flags |= 98560, s = !1;
        else if (s = Au(t), u !== null && u.dehydrated !== null) {
          if (e === null) {
            if (!s) throw Error(L(318));
            if (s = t.memoizedState, s = s !== null ? s.dehydrated : null, !s) throw Error(L(317));
            s[$t] = t;
          } else mn(), !(t.flags & 128) && (t.memoizedState = null), t.flags |= 4;
          Ke(t), s = !1;
        } else Ct !== null && (xl(Ct), Ct = null), s = !0;
        if (!s) return t.flags & 65536 ? t : null;
      }
      return t.flags & 128 ? (t.lanes = r, t) : (u = u !== null, u !== (e !== null && e.memoizedState !== null) && u && (t.child.flags |= 8192, t.mode & 1 && (e === null || Ce.current & 1 ? Te === 0 && (Te = 3) : io())), t.updateQueue !== null && (t.flags |= 4), Ke(t), null);
    case 4:
      return fn(), ol(e, t), e === null && Gn(t.stateNode.containerInfo), Ke(t), null;
    case 10:
      return Wl(t.type._context), Ke(t), null;
    case 17:
      return ot(t.type) && oa(), Ke(t), null;
    case 19:
      if (we(Ce), s = t.memoizedState, s === null) return Ke(t), null;
      if (u = (t.flags & 128) !== 0, l = s.rendering, l === null) if (u) Nn(s, !1);
      else {
        if (Te !== 0 || e !== null && e.flags & 128) for (e = t.child; e !== null; ) {
          if (l = xa(e), l !== null) {
            for (t.flags |= 128, Nn(s, !1), u = l.updateQueue, u !== null && (t.updateQueue = u, t.flags |= 4), t.subtreeFlags = 0, u = r, r = t.child; r !== null; ) s = r, e = u, s.flags &= 14680066, l = s.alternate, l === null ? (s.childLanes = 0, s.lanes = e, s.child = null, s.subtreeFlags = 0, s.memoizedProps = null, s.memoizedState = null, s.updateQueue = null, s.dependencies = null, s.stateNode = null) : (s.childLanes = l.childLanes, s.lanes = l.lanes, s.child = l.child, s.subtreeFlags = 0, s.deletions = null, s.memoizedProps = l.memoizedProps, s.memoizedState = l.memoizedState, s.updateQueue = l.updateQueue, s.type = l.type, e = l.dependencies, s.dependencies = e === null ? null : { lanes: e.lanes, firstContext: e.firstContext }), r = r.sibling;
            return ve(Ce, Ce.current & 1 | 2), t.child;
          }
          e = e.sibling;
        }
        s.tail !== null && Me() > hn && (t.flags |= 128, u = !0, Nn(s, !1), t.lanes = 4194304);
      }
      else {
        if (!u) if (e = xa(l), e !== null) {
          if (t.flags |= 128, u = !0, r = e.updateQueue, r !== null && (t.updateQueue = r, t.flags |= 4), Nn(s, !0), s.tail === null && s.tailMode === "hidden" && !l.alternate && !je) return Ke(t), null;
        } else 2 * Me() - s.renderingStartTime > hn && r !== 1073741824 && (t.flags |= 128, u = !0, Nn(s, !1), t.lanes = 4194304);
        s.isBackwards ? (l.sibling = t.child, t.child = l) : (r = s.last, r !== null ? r.sibling = l : t.child = l, s.last = l);
      }
      return s.tail !== null ? (t = s.tail, s.rendering = t, s.tail = t.sibling, s.renderingStartTime = Me(), t.sibling = null, r = Ce.current, ve(Ce, u ? r & 1 | 2 : r & 1), t) : (Ke(t), null);
    case 22:
    case 23:
      return oo(), u = t.memoizedState !== null, e !== null && e.memoizedState !== null !== u && (t.flags |= 8192), u && t.mode & 1 ? dt & 1073741824 && (Ke(t), t.subtreeFlags & 6 && (t.flags |= 8192)) : Ke(t), null;
    case 24:
      return null;
    case 25:
      return null;
  }
  throw Error(L(156, t.tag));
}
function wp(e, t) {
  switch (Hl(t), t.tag) {
    case 1:
      return ot(t.type) && oa(), e = t.flags, e & 65536 ? (t.flags = e & -65537 | 128, t) : null;
    case 3:
      return fn(), we(lt), we(Xe), Gl(), e = t.flags, e & 65536 && !(e & 128) ? (t.flags = e & -65537 | 128, t) : null;
    case 5:
      return Zl(t), null;
    case 13:
      if (we(Ce), e = t.memoizedState, e !== null && e.dehydrated !== null) {
        if (t.alternate === null) throw Error(L(340));
        mn();
      }
      return e = t.flags, e & 65536 ? (t.flags = e & -65537 | 128, t) : null;
    case 19:
      return we(Ce), null;
    case 4:
      return fn(), null;
    case 10:
      return Wl(t.type._context), null;
    case 22:
    case 23:
      return oo(), null;
    case 24:
      return null;
    default:
      return null;
  }
}
var Su = !1, Ye = !1, Ep = typeof WeakSet == "function" ? WeakSet : Set, W = null;
function Jr(e, t) {
  var r = e.ref;
  if (r !== null) if (typeof r == "function") try {
    r(null);
  } catch (u) {
    De(e, t, u);
  }
  else r.current = null;
}
function Ld(e, t, r) {
  try {
    r();
  } catch (u) {
    De(e, t, u);
  }
}
var vi = !1;
function kp(e, t) {
  if (Ws = ua, e = Ic(), Rl(e)) {
    if ("selectionStart" in e) var r = { start: e.selectionStart, end: e.selectionEnd };
    else e: {
      r = (r = e.ownerDocument) && r.defaultView || window;
      var u = r.getSelection && r.getSelection();
      if (u && u.rangeCount !== 0) {
        r = u.anchorNode;
        var a = u.anchorOffset, s = u.focusNode;
        u = u.focusOffset;
        try {
          r.nodeType, s.nodeType;
        } catch {
          r = null;
          break e;
        }
        var l = 0, o = -1, i = -1, m = 0, F = 0, v = e, g = null;
        t: for (; ; ) {
          for (var j; v !== r || a !== 0 && v.nodeType !== 3 || (o = l + a), v !== s || u !== 0 && v.nodeType !== 3 || (i = l + u), v.nodeType === 3 && (l += v.nodeValue.length), (j = v.firstChild) !== null; ) g = v, v = j;
          for (; ; ) {
            if (v === e) break t;
            if (g === r && ++m === a && (o = l), g === s && ++F === u && (i = l), (j = v.nextSibling) !== null) break;
            v = g, g = v.parentNode;
          }
          v = j;
        }
        r = o === -1 || i === -1 ? null : { start: o, end: i };
      } else r = null;
    }
    r = r || { start: 0, end: 0 };
  } else r = null;
  for (Qs = { focusedElem: e, selectionRange: r }, ua = !1, W = t; W !== null; ) if (t = W, e = t.child, (t.subtreeFlags & 1028) !== 0 && e !== null) e.return = t, W = e;
  else for (; W !== null; ) {
    t = W;
    try {
      var B = t.alternate;
      if (t.flags & 1024) switch (t.tag) {
        case 0:
        case 11:
        case 15:
          break;
        case 1:
          if (B !== null) {
            var x = B.memoizedProps, $ = B.memoizedState, p = t.stateNode, d = p.getSnapshotBeforeUpdate(t.elementType === t.type ? x : kt(t.type, x), $);
            p.__reactInternalSnapshotBeforeUpdate = d;
          }
          break;
        case 3:
          var c = t.stateNode.containerInfo;
          c.nodeType === 1 ? c.textContent = "" : c.nodeType === 9 && c.documentElement && c.removeChild(c.documentElement);
          break;
        case 5:
        case 6:
        case 4:
        case 17:
          break;
        default:
          throw Error(L(163));
      }
    } catch (k) {
      De(t, t.return, k);
    }
    if (e = t.sibling, e !== null) {
      e.return = t.return, W = e;
      break;
    }
    W = t.return;
  }
  return B = vi, vi = !1, B;
}
function Rn(e, t, r) {
  var u = t.updateQueue;
  if (u = u !== null ? u.lastEffect : null, u !== null) {
    var a = u = u.next;
    do {
      if ((a.tag & e) === e) {
        var s = a.destroy;
        a.destroy = void 0, s !== void 0 && Ld(t, r, s);
      }
      a = a.next;
    } while (a !== u);
  }
}
function za(e, t) {
  if (t = t.updateQueue, t = t !== null ? t.lastEffect : null, t !== null) {
    var r = t = t.next;
    do {
      if ((r.tag & e) === e) {
        var u = r.create;
        r.destroy = u();
      }
      r = r.next;
    } while (r !== t);
  }
}
function il(e) {
  var t = e.ref;
  if (t !== null) {
    var r = e.stateNode;
    switch (e.tag) {
      case 5:
        e = r;
        break;
      default:
        e = r;
    }
    typeof t == "function" ? t(e) : t.current = e;
  }
}
function zd(e) {
  var t = e.alternate;
  t !== null && (e.alternate = null, zd(t)), e.child = null, e.deletions = null, e.sibling = null, e.tag === 5 && (t = e.stateNode, t !== null && (delete t[$t], delete t[Jn], delete t[Zs], delete t[sp], delete t[lp])), e.stateNode = null, e.return = null, e.dependencies = null, e.memoizedProps = null, e.memoizedState = null, e.pendingProps = null, e.stateNode = null, e.updateQueue = null;
}
function Pd(e) {
  return e.tag === 5 || e.tag === 3 || e.tag === 4;
}
function Fi(e) {
  e: for (; ; ) {
    for (; e.sibling === null; ) {
      if (e.return === null || Pd(e.return)) return null;
      e = e.return;
    }
    for (e.sibling.return = e.return, e = e.sibling; e.tag !== 5 && e.tag !== 6 && e.tag !== 18; ) {
      if (e.flags & 2 || e.child === null || e.tag === 4) continue e;
      e.child.return = e, e = e.child;
    }
    if (!(e.flags & 2)) return e.stateNode;
  }
}
function cl(e, t, r) {
  var u = e.tag;
  if (u === 5 || u === 6) e = e.stateNode, t ? r.nodeType === 8 ? r.parentNode.insertBefore(e, t) : r.insertBefore(e, t) : (r.nodeType === 8 ? (t = r.parentNode, t.insertBefore(e, r)) : (t = r, t.appendChild(e)), r = r._reactRootContainer, r != null || t.onclick !== null || (t.onclick = la));
  else if (u !== 4 && (e = e.child, e !== null)) for (cl(e, t, r), e = e.sibling; e !== null; ) cl(e, t, r), e = e.sibling;
}
function dl(e, t, r) {
  var u = e.tag;
  if (u === 5 || u === 6) e = e.stateNode, t ? r.insertBefore(e, t) : r.appendChild(e);
  else if (u !== 4 && (e = e.child, e !== null)) for (dl(e, t, r), e = e.sibling; e !== null; ) dl(e, t, r), e = e.sibling;
}
var qe = null, jt = !1;
function Yt(e, t, r) {
  for (r = r.child; r !== null; ) Td(e, t, r), r = r.sibling;
}
function Td(e, t, r) {
  if (Lt && typeof Lt.onCommitFiberUnmount == "function") try {
    Lt.onCommitFiberUnmount(Ba, r);
  } catch {
  }
  switch (r.tag) {
    case 5:
      Ye || Jr(r, t);
    case 6:
      var u = qe, a = jt;
      qe = null, Yt(e, t, r), qe = u, jt = a, qe !== null && (jt ? (e = qe, r = r.stateNode, e.nodeType === 8 ? e.parentNode.removeChild(r) : e.removeChild(r)) : qe.removeChild(r.stateNode));
      break;
    case 18:
      qe !== null && (jt ? (e = qe, r = r.stateNode, e.nodeType === 8 ? ls(e.parentNode, r) : e.nodeType === 1 && ls(e, r), Kn(e)) : ls(qe, r.stateNode));
      break;
    case 4:
      u = qe, a = jt, qe = r.stateNode.containerInfo, jt = !0, Yt(e, t, r), qe = u, jt = a;
      break;
    case 0:
    case 11:
    case 14:
    case 15:
      if (!Ye && (u = r.updateQueue, u !== null && (u = u.lastEffect, u !== null))) {
        a = u = u.next;
        do {
          var s = a, l = s.destroy;
          s = s.tag, l !== void 0 && (s & 2 || s & 4) && Ld(r, t, l), a = a.next;
        } while (a !== u);
      }
      Yt(e, t, r);
      break;
    case 1:
      if (!Ye && (Jr(r, t), u = r.stateNode, typeof u.componentWillUnmount == "function")) try {
        u.props = r.memoizedProps, u.state = r.memoizedState, u.componentWillUnmount();
      } catch (o) {
        De(r, t, o);
      }
      Yt(e, t, r);
      break;
    case 21:
      Yt(e, t, r);
      break;
    case 22:
      r.mode & 1 ? (Ye = (u = Ye) || r.memoizedState !== null, Yt(e, t, r), Ye = u) : Yt(e, t, r);
      break;
    default:
      Yt(e, t, r);
  }
}
function wi(e) {
  var t = e.updateQueue;
  if (t !== null) {
    e.updateQueue = null;
    var r = e.stateNode;
    r === null && (r = e.stateNode = new Ep()), t.forEach(function(u) {
      var a = Mp.bind(null, e, u);
      r.has(u) || (r.add(u), u.then(a, a));
    });
  }
}
function Et(e, t) {
  var r = t.deletions;
  if (r !== null) for (var u = 0; u < r.length; u++) {
    var a = r[u];
    try {
      var s = e, l = t, o = l;
      e: for (; o !== null; ) {
        switch (o.tag) {
          case 5:
            qe = o.stateNode, jt = !1;
            break e;
          case 3:
            qe = o.stateNode.containerInfo, jt = !0;
            break e;
          case 4:
            qe = o.stateNode.containerInfo, jt = !0;
            break e;
        }
        o = o.return;
      }
      if (qe === null) throw Error(L(160));
      Td(s, l, a), qe = null, jt = !1;
      var i = a.alternate;
      i !== null && (i.return = null), a.return = null;
    } catch (m) {
      De(a, t, m);
    }
  }
  if (t.subtreeFlags & 12854) for (t = t.child; t !== null; ) Id(t, e), t = t.sibling;
}
function Id(e, t) {
  var r = e.alternate, u = e.flags;
  switch (e.tag) {
    case 0:
    case 11:
    case 14:
    case 15:
      if (Et(t, e), St(e), u & 4) {
        try {
          Rn(3, e, e.return), za(3, e);
        } catch (x) {
          De(e, e.return, x);
        }
        try {
          Rn(5, e, e.return);
        } catch (x) {
          De(e, e.return, x);
        }
      }
      break;
    case 1:
      Et(t, e), St(e), u & 512 && r !== null && Jr(r, r.return);
      break;
    case 5:
      if (Et(t, e), St(e), u & 512 && r !== null && Jr(r, r.return), e.flags & 32) {
        var a = e.stateNode;
        try {
          qn(a, "");
        } catch (x) {
          De(e, e.return, x);
        }
      }
      if (u & 4 && (a = e.stateNode, a != null)) {
        var s = e.memoizedProps, l = r !== null ? r.memoizedProps : s, o = e.type, i = e.updateQueue;
        if (e.updateQueue = null, i !== null) try {
          o === "input" && s.type === "radio" && s.name != null && sc(a, s), zs(o, l);
          var m = zs(o, s);
          for (l = 0; l < i.length; l += 2) {
            var F = i[l], v = i[l + 1];
            F === "style" ? dc(a, v) : F === "dangerouslySetInnerHTML" ? ic(a, v) : F === "children" ? qn(a, v) : Nl(a, F, v, m);
          }
          switch (o) {
            case "input":
              _s(a, s);
              break;
            case "textarea":
              lc(a, s);
              break;
            case "select":
              var g = a._wrapperState.wasMultiple;
              a._wrapperState.wasMultiple = !!s.multiple;
              var j = s.value;
              j != null ? nn(a, !!s.multiple, j, !1) : g !== !!s.multiple && (s.defaultValue != null ? nn(a, !!s.multiple, s.defaultValue, !0) : nn(a, !!s.multiple, s.multiple ? [] : "", !1));
          }
          a[Jn] = s;
        } catch (x) {
          De(e, e.return, x);
        }
      }
      break;
    case 6:
      if (Et(t, e), St(e), u & 4) {
        if (e.stateNode === null) throw Error(L(162));
        a = e.stateNode, s = e.memoizedProps;
        try {
          a.nodeValue = s;
        } catch (x) {
          De(e, e.return, x);
        }
      }
      break;
    case 3:
      if (Et(t, e), St(e), u & 4 && r !== null && r.memoizedState.isDehydrated) try {
        Kn(t.containerInfo);
      } catch (x) {
        De(e, e.return, x);
      }
      break;
    case 4:
      Et(t, e), St(e);
      break;
    case 13:
      Et(t, e), St(e), a = e.child, a.flags & 8192 && (s = a.memoizedState !== null, a.stateNode.isHidden = s, !s || a.alternate !== null && a.alternate.memoizedState !== null || (so = Me())), u & 4 && wi(e);
      break;
    case 22:
      if (F = r !== null && r.memoizedState !== null, e.mode & 1 ? (Ye = (m = Ye) || F, Et(t, e), Ye = m) : Et(t, e), St(e), u & 8192) {
        if (m = e.memoizedState !== null, (e.stateNode.isHidden = m) && !F && e.mode & 1) for (W = e, F = e.child; F !== null; ) {
          for (v = W = F; W !== null; ) {
            switch (g = W, j = g.child, g.tag) {
              case 0:
              case 11:
              case 14:
              case 15:
                Rn(4, g, g.return);
                break;
              case 1:
                Jr(g, g.return);
                var B = g.stateNode;
                if (typeof B.componentWillUnmount == "function") {
                  u = g, r = g.return;
                  try {
                    t = u, B.props = t.memoizedProps, B.state = t.memoizedState, B.componentWillUnmount();
                  } catch (x) {
                    De(u, r, x);
                  }
                }
                break;
              case 5:
                Jr(g, g.return);
                break;
              case 22:
                if (g.memoizedState !== null) {
                  ki(v);
                  continue;
                }
            }
            j !== null ? (j.return = g, W = j) : ki(v);
          }
          F = F.sibling;
        }
        e: for (F = null, v = e; ; ) {
          if (v.tag === 5) {
            if (F === null) {
              F = v;
              try {
                a = v.stateNode, m ? (s = a.style, typeof s.setProperty == "function" ? s.setProperty("display", "none", "important") : s.display = "none") : (o = v.stateNode, i = v.memoizedProps.style, l = i != null && i.hasOwnProperty("display") ? i.display : null, o.style.display = cc("display", l));
              } catch (x) {
                De(e, e.return, x);
              }
            }
          } else if (v.tag === 6) {
            if (F === null) try {
              v.stateNode.nodeValue = m ? "" : v.memoizedProps;
            } catch (x) {
              De(e, e.return, x);
            }
          } else if ((v.tag !== 22 && v.tag !== 23 || v.memoizedState === null || v === e) && v.child !== null) {
            v.child.return = v, v = v.child;
            continue;
          }
          if (v === e) break e;
          for (; v.sibling === null; ) {
            if (v.return === null || v.return === e) break e;
            F === v && (F = null), v = v.return;
          }
          F === v && (F = null), v.sibling.return = v.return, v = v.sibling;
        }
      }
      break;
    case 19:
      Et(t, e), St(e), u & 4 && wi(e);
      break;
    case 21:
      break;
    default:
      Et(t, e), St(e);
  }
}
function St(e) {
  var t = e.flags;
  if (t & 2) {
    try {
      e: {
        for (var r = e.return; r !== null; ) {
          if (Pd(r)) {
            var u = r;
            break e;
          }
          r = r.return;
        }
        throw Error(L(160));
      }
      switch (u.tag) {
        case 5:
          var a = u.stateNode;
          u.flags & 32 && (qn(a, ""), u.flags &= -33);
          var s = Fi(e);
          dl(e, s, a);
          break;
        case 3:
        case 4:
          var l = u.stateNode.containerInfo, o = Fi(e);
          cl(e, o, l);
          break;
        default:
          throw Error(L(161));
      }
    } catch (i) {
      De(e, e.return, i);
    }
    e.flags &= -3;
  }
  t & 4096 && (e.flags &= -4097);
}
function jp(e, t, r) {
  W = e, Rd(e);
}
function Rd(e, t, r) {
  for (var u = (e.mode & 1) !== 0; W !== null; ) {
    var a = W, s = a.child;
    if (a.tag === 22 && u) {
      var l = a.memoizedState !== null || Su;
      if (!l) {
        var o = a.alternate, i = o !== null && o.memoizedState !== null || Ye;
        o = Su;
        var m = Ye;
        if (Su = l, (Ye = i) && !m) for (W = a; W !== null; ) l = W, i = l.child, l.tag === 22 && l.memoizedState !== null ? ji(a) : i !== null ? (i.return = l, W = i) : ji(a);
        for (; s !== null; ) W = s, Rd(s), s = s.sibling;
        W = a, Su = o, Ye = m;
      }
      Ei(e);
    } else a.subtreeFlags & 8772 && s !== null ? (s.return = a, W = s) : Ei(e);
  }
}
function Ei(e) {
  for (; W !== null; ) {
    var t = W;
    if (t.flags & 8772) {
      var r = t.alternate;
      try {
        if (t.flags & 8772) switch (t.tag) {
          case 0:
          case 11:
          case 15:
            Ye || za(5, t);
            break;
          case 1:
            var u = t.stateNode;
            if (t.flags & 4 && !Ye) if (r === null) u.componentDidMount();
            else {
              var a = t.elementType === t.type ? r.memoizedProps : kt(t.type, r.memoizedProps);
              u.componentDidUpdate(a, r.memoizedState, u.__reactInternalSnapshotBeforeUpdate);
            }
            var s = t.updateQueue;
            s !== null && li(t, s, u);
            break;
          case 3:
            var l = t.updateQueue;
            if (l !== null) {
              if (r = null, t.child !== null) switch (t.child.tag) {
                case 5:
                  r = t.child.stateNode;
                  break;
                case 1:
                  r = t.child.stateNode;
              }
              li(t, l, r);
            }
            break;
          case 5:
            var o = t.stateNode;
            if (r === null && t.flags & 4) {
              r = o;
              var i = t.memoizedProps;
              switch (t.type) {
                case "button":
                case "input":
                case "select":
                case "textarea":
                  i.autoFocus && r.focus();
                  break;
                case "img":
                  i.src && (r.src = i.src);
              }
            }
            break;
          case 6:
            break;
          case 4:
            break;
          case 12:
            break;
          case 13:
            if (t.memoizedState === null) {
              var m = t.alternate;
              if (m !== null) {
                var F = m.memoizedState;
                if (F !== null) {
                  var v = F.dehydrated;
                  v !== null && Kn(v);
                }
              }
            }
            break;
          case 19:
          case 17:
          case 21:
          case 22:
          case 23:
          case 25:
            break;
          default:
            throw Error(L(163));
        }
        Ye || t.flags & 512 && il(t);
      } catch (g) {
        De(t, t.return, g);
      }
    }
    if (t === e) {
      W = null;
      break;
    }
    if (r = t.sibling, r !== null) {
      r.return = t.return, W = r;
      break;
    }
    W = t.return;
  }
}
function ki(e) {
  for (; W !== null; ) {
    var t = W;
    if (t === e) {
      W = null;
      break;
    }
    var r = t.sibling;
    if (r !== null) {
      r.return = t.return, W = r;
      break;
    }
    W = t.return;
  }
}
function ji(e) {
  for (; W !== null; ) {
    var t = W;
    try {
      switch (t.tag) {
        case 0:
        case 11:
        case 15:
          var r = t.return;
          try {
            za(4, t);
          } catch (i) {
            De(t, r, i);
          }
          break;
        case 1:
          var u = t.stateNode;
          if (typeof u.componentDidMount == "function") {
            var a = t.return;
            try {
              u.componentDidMount();
            } catch (i) {
              De(t, a, i);
            }
          }
          var s = t.return;
          try {
            il(t);
          } catch (i) {
            De(t, s, i);
          }
          break;
        case 5:
          var l = t.return;
          try {
            il(t);
          } catch (i) {
            De(t, l, i);
          }
      }
    } catch (i) {
      De(t, t.return, i);
    }
    if (t === e) {
      W = null;
      break;
    }
    var o = t.sibling;
    if (o !== null) {
      o.return = t.return, W = o;
      break;
    }
    W = t.return;
  }
}
var Cp = Math.ceil, ba = Kt.ReactCurrentDispatcher, uo = Kt.ReactCurrentOwner, vt = Kt.ReactCurrentBatchConfig, me = 0, Re = null, Le = null, We = 0, dt = 0, en = hr(0), Te = 0, au = null, zr = 0, Pa = 0, ao = 0, On = null, at = null, so = 0, hn = 1 / 0, Pt = null, ya = !1, ml = null, ir = null, Mu = !1, nr = null, va = 0, Hn = 0, pl = null, Yu = -1, Zu = 0;
function nt() {
  return me & 6 ? Me() : Yu !== -1 ? Yu : Yu = Me();
}
function cr(e) {
  return e.mode & 1 ? me & 2 && We !== 0 ? We & -We : ip.transition !== null ? (Zu === 0 && (Zu = Ec()), Zu) : (e = he, e !== 0 || (e = window.event, e = e === void 0 ? 16 : Dc(e.type)), e) : 1;
}
function Bt(e, t, r, u) {
  if (50 < Hn) throw Hn = 0, pl = null, Error(L(185));
  cu(e, r, u), (!(me & 2) || e !== Re) && (e === Re && (!(me & 2) && (Pa |= r), Te === 4 && tr(e, We)), it(e, u), r === 1 && me === 0 && !(t.mode & 1) && (hn = Me() + 500, Ma && gr()));
}
function it(e, t) {
  var r = e.callbackNode;
  im(e, t);
  var u = na(e, e === Re ? We : 0);
  if (u === 0) r !== null && $o(r), e.callbackNode = null, e.callbackPriority = 0;
  else if (t = u & -u, e.callbackPriority !== t) {
    if (r != null && $o(r), t === 1) e.tag === 0 ? op(Ci.bind(null, e)) : Yc(Ci.bind(null, e)), up(function() {
      !(me & 6) && gr();
    }), r = null;
    else {
      switch (kc(u)) {
        case 1:
          r = Sl;
          break;
        case 4:
          r = Fc;
          break;
        case 16:
          r = ra;
          break;
        case 536870912:
          r = wc;
          break;
        default:
          r = ra;
      }
      r = Kd(r, Od.bind(null, e));
    }
    e.callbackPriority = t, e.callbackNode = r;
  }
}
function Od(e, t) {
  if (Yu = -1, Zu = 0, me & 6) throw Error(L(327));
  var r = e.callbackNode;
  if (on() && e.callbackNode !== r) return null;
  var u = na(e, e === Re ? We : 0);
  if (u === 0) return null;
  if (u & 30 || u & e.expiredLanes || t) t = Fa(e, u);
  else {
    t = u;
    var a = me;
    me |= 2;
    var s = Ud();
    (Re !== e || We !== t) && (Pt = null, hn = Me() + 500, Ar(e, t));
    do
      try {
        Ap();
        break;
      } catch (o) {
        Hd(e, o);
      }
    while (!0);
    Vl(), ba.current = s, me = a, Le !== null ? t = 0 : (Re = null, We = 0, t = Te);
  }
  if (t !== 0) {
    if (t === 2 && (a = Os(e), a !== 0 && (u = a, t = fl(e, a))), t === 1) throw r = au, Ar(e, 0), tr(e, u), it(e, Me()), r;
    if (t === 6) tr(e, u);
    else {
      if (a = e.current.alternate, !(u & 30) && !Np(a) && (t = Fa(e, u), t === 2 && (s = Os(e), s !== 0 && (u = s, t = fl(e, s))), t === 1)) throw r = au, Ar(e, 0), tr(e, u), it(e, Me()), r;
      switch (e.finishedWork = a, e.finishedLanes = u, t) {
        case 0:
        case 1:
          throw Error(L(345));
        case 2:
          Er(e, at, Pt);
          break;
        case 3:
          if (tr(e, u), (u & 130023424) === u && (t = so + 500 - Me(), 10 < t)) {
            if (na(e, 0) !== 0) break;
            if (a = e.suspendedLanes, (a & u) !== u) {
              nt(), e.pingedLanes |= e.suspendedLanes & a;
              break;
            }
            e.timeoutHandle = Ys(Er.bind(null, e, at, Pt), t);
            break;
          }
          Er(e, at, Pt);
          break;
        case 4:
          if (tr(e, u), (u & 4194240) === u) break;
          for (t = e.eventTimes, a = -1; 0 < u; ) {
            var l = 31 - Nt(u);
            s = 1 << l, l = t[l], l > a && (a = l), u &= ~s;
          }
          if (u = a, u = Me() - u, u = (120 > u ? 120 : 480 > u ? 480 : 1080 > u ? 1080 : 1920 > u ? 1920 : 3e3 > u ? 3e3 : 4320 > u ? 4320 : 1960 * Cp(u / 1960)) - u, 10 < u) {
            e.timeoutHandle = Ys(Er.bind(null, e, at, Pt), u);
            break;
          }
          Er(e, at, Pt);
          break;
        case 5:
          Er(e, at, Pt);
          break;
        default:
          throw Error(L(329));
      }
    }
  }
  return it(e, Me()), e.callbackNode === r ? Od.bind(null, e) : null;
}
function fl(e, t) {
  var r = On;
  return e.current.memoizedState.isDehydrated && (Ar(e, t).flags |= 256), e = Fa(e, t), e !== 2 && (t = at, at = r, t !== null && xl(t)), e;
}
function xl(e) {
  at === null ? at = e : at.push.apply(at, e);
}
function Np(e) {
  for (var t = e; ; ) {
    if (t.flags & 16384) {
      var r = t.updateQueue;
      if (r !== null && (r = r.stores, r !== null)) for (var u = 0; u < r.length; u++) {
        var a = r[u], s = a.getSnapshot;
        a = a.value;
        try {
          if (!At(s(), a)) return !1;
        } catch {
          return !1;
        }
      }
    }
    if (r = t.child, t.subtreeFlags & 16384 && r !== null) r.return = t, t = r;
    else {
      if (t === e) break;
      for (; t.sibling === null; ) {
        if (t.return === null || t.return === e) return !0;
        t = t.return;
      }
      t.sibling.return = t.return, t = t.sibling;
    }
  }
  return !0;
}
function tr(e, t) {
  for (t &= ~ao, t &= ~Pa, e.suspendedLanes |= t, e.pingedLanes &= ~t, e = e.expirationTimes; 0 < t; ) {
    var r = 31 - Nt(t), u = 1 << r;
    e[r] = -1, t &= ~u;
  }
}
function Ci(e) {
  if (me & 6) throw Error(L(327));
  on();
  var t = na(e, 0);
  if (!(t & 1)) return it(e, Me()), null;
  var r = Fa(e, t);
  if (e.tag !== 0 && r === 2) {
    var u = Os(e);
    u !== 0 && (t = u, r = fl(e, u));
  }
  if (r === 1) throw r = au, Ar(e, 0), tr(e, t), it(e, Me()), r;
  if (r === 6) throw Error(L(345));
  return e.finishedWork = e.current.alternate, e.finishedLanes = t, Er(e, at, Pt), it(e, Me()), null;
}
function lo(e, t) {
  var r = me;
  me |= 1;
  try {
    return e(t);
  } finally {
    me = r, me === 0 && (hn = Me() + 500, Ma && gr());
  }
}
function Pr(e) {
  nr !== null && nr.tag === 0 && !(me & 6) && on();
  var t = me;
  me |= 1;
  var r = vt.transition, u = he;
  try {
    if (vt.transition = null, he = 1, e) return e();
  } finally {
    he = u, vt.transition = r, me = t, !(me & 6) && gr();
  }
}
function oo() {
  dt = en.current, we(en);
}
function Ar(e, t) {
  e.finishedWork = null, e.finishedLanes = 0;
  var r = e.timeoutHandle;
  if (r !== -1 && (e.timeoutHandle = -1, np(r)), Le !== null) for (r = Le.return; r !== null; ) {
    var u = r;
    switch (Hl(u), u.tag) {
      case 1:
        u = u.type.childContextTypes, u != null && oa();
        break;
      case 3:
        fn(), we(lt), we(Xe), Gl();
        break;
      case 5:
        Zl(u);
        break;
      case 4:
        fn();
        break;
      case 13:
        we(Ce);
        break;
      case 19:
        we(Ce);
        break;
      case 10:
        Wl(u.type._context);
        break;
      case 22:
      case 23:
        oo();
    }
    r = r.return;
  }
  if (Re = e, Le = e = dr(e.current, null), We = dt = t, Te = 0, au = null, ao = Pa = zr = 0, at = On = null, jr !== null) {
    for (t = 0; t < jr.length; t++) if (r = jr[t], u = r.interleaved, u !== null) {
      r.interleaved = null;
      var a = u.next, s = r.pending;
      if (s !== null) {
        var l = s.next;
        s.next = a, u.next = l;
      }
      r.pending = u;
    }
    jr = null;
  }
  return e;
}
function Hd(e, t) {
  do {
    var r = Le;
    try {
      if (Vl(), Wu.current = ga, ha) {
        for (var u = Ne.memoizedState; u !== null; ) {
          var a = u.queue;
          a !== null && (a.pending = null), u = u.next;
        }
        ha = !1;
      }
      if (Lr = 0, Ie = ze = Ne = null, In = !1, ru = 0, uo.current = null, r === null || r.return === null) {
        Te = 1, au = t, Le = null;
        break;
      }
      e: {
        var s = e, l = r.return, o = r, i = t;
        if (t = We, o.flags |= 32768, i !== null && typeof i == "object" && typeof i.then == "function") {
          var m = i, F = o, v = F.tag;
          if (!(F.mode & 1) && (v === 0 || v === 11 || v === 15)) {
            var g = F.alternate;
            g ? (F.updateQueue = g.updateQueue, F.memoizedState = g.memoizedState, F.lanes = g.lanes) : (F.updateQueue = null, F.memoizedState = null);
          }
          var j = pi(l);
          if (j !== null) {
            j.flags &= -257, fi(j, l, o, s, t), j.mode & 1 && mi(s, m, t), t = j, i = m;
            var B = t.updateQueue;
            if (B === null) {
              var x = /* @__PURE__ */ new Set();
              x.add(i), t.updateQueue = x;
            } else B.add(i);
            break e;
          } else {
            if (!(t & 1)) {
              mi(s, m, t), io();
              break e;
            }
            i = Error(L(426));
          }
        } else if (je && o.mode & 1) {
          var $ = pi(l);
          if ($ !== null) {
            !($.flags & 65536) && ($.flags |= 256), fi($, l, o, s, t), Ul(xn(i, o));
            break e;
          }
        }
        s = i = xn(i, o), Te !== 4 && (Te = 2), On === null ? On = [s] : On.push(s), s = l;
        do {
          switch (s.tag) {
            case 3:
              s.flags |= 65536, t &= -t, s.lanes |= t;
              var p = kd(s, i, t);
              si(s, p);
              break e;
            case 1:
              o = i;
              var d = s.type, c = s.stateNode;
              if (!(s.flags & 128) && (typeof d.getDerivedStateFromError == "function" || c !== null && typeof c.componentDidCatch == "function" && (ir === null || !ir.has(c)))) {
                s.flags |= 65536, t &= -t, s.lanes |= t;
                var k = jd(s, o, t);
                si(s, k);
                break e;
              }
          }
          s = s.return;
        } while (s !== null);
      }
      Vd(r);
    } catch (S) {
      t = S, Le === r && r !== null && (Le = r = r.return);
      continue;
    }
    break;
  } while (!0);
}
function Ud() {
  var e = ba.current;
  return ba.current = ga, e === null ? ga : e;
}
function io() {
  (Te === 0 || Te === 3 || Te === 2) && (Te = 4), Re === null || !(zr & 268435455) && !(Pa & 268435455) || tr(Re, We);
}
function Fa(e, t) {
  var r = me;
  me |= 2;
  var u = Ud();
  (Re !== e || We !== t) && (Pt = null, Ar(e, t));
  do
    try {
      Bp();
      break;
    } catch (a) {
      Hd(e, a);
    }
  while (!0);
  if (Vl(), me = r, ba.current = u, Le !== null) throw Error(L(261));
  return Re = null, We = 0, Te;
}
function Bp() {
  for (; Le !== null; ) qd(Le);
}
function Ap() {
  for (; Le !== null && !em(); ) qd(Le);
}
function qd(e) {
  var t = Qd(e.alternate, e, dt);
  e.memoizedProps = e.pendingProps, t === null ? Vd(e) : Le = t, uo.current = null;
}
function Vd(e) {
  var t = e;
  do {
    var r = t.alternate;
    if (e = t.return, t.flags & 32768) {
      if (r = wp(r, t), r !== null) {
        r.flags &= 32767, Le = r;
        return;
      }
      if (e !== null) e.flags |= 32768, e.subtreeFlags = 0, e.deletions = null;
      else {
        Te = 6, Le = null;
        return;
      }
    } else if (r = Fp(r, t, dt), r !== null) {
      Le = r;
      return;
    }
    if (t = t.sibling, t !== null) {
      Le = t;
      return;
    }
    Le = t = e;
  } while (t !== null);
  Te === 0 && (Te = 5);
}
function Er(e, t, r) {
  var u = he, a = vt.transition;
  try {
    vt.transition = null, he = 1, Dp(e, t, r, u);
  } finally {
    vt.transition = a, he = u;
  }
  return null;
}
function Dp(e, t, r, u) {
  do
    on();
  while (nr !== null);
  if (me & 6) throw Error(L(327));
  r = e.finishedWork;
  var a = e.finishedLanes;
  if (r === null) return null;
  if (e.finishedWork = null, e.finishedLanes = 0, r === e.current) throw Error(L(177));
  e.callbackNode = null, e.callbackPriority = 0;
  var s = r.lanes | r.childLanes;
  if (cm(e, s), e === Re && (Le = Re = null, We = 0), !(r.subtreeFlags & 2064) && !(r.flags & 2064) || Mu || (Mu = !0, Kd(ra, function() {
    return on(), null;
  })), s = (r.flags & 15990) !== 0, r.subtreeFlags & 15990 || s) {
    s = vt.transition, vt.transition = null;
    var l = he;
    he = 1;
    var o = me;
    me |= 4, uo.current = null, kp(e, r), Id(r, e), Zm(Qs), ua = !!Ws, Qs = Ws = null, e.current = r, jp(r), tm(), me = o, he = l, vt.transition = s;
  } else e.current = r;
  if (Mu && (Mu = !1, nr = e, va = a), s = e.pendingLanes, s === 0 && (ir = null), um(r.stateNode), it(e, Me()), t !== null) for (u = e.onRecoverableError, r = 0; r < t.length; r++) a = t[r], u(a.value, { componentStack: a.stack, digest: a.digest });
  if (ya) throw ya = !1, e = ml, ml = null, e;
  return va & 1 && e.tag !== 0 && on(), s = e.pendingLanes, s & 1 ? e === pl ? Hn++ : (Hn = 0, pl = e) : Hn = 0, gr(), null;
}
function on() {
  if (nr !== null) {
    var e = kc(va), t = vt.transition, r = he;
    try {
      if (vt.transition = null, he = 16 > e ? 16 : e, nr === null) var u = !1;
      else {
        if (e = nr, nr = null, va = 0, me & 6) throw Error(L(331));
        var a = me;
        for (me |= 4, W = e.current; W !== null; ) {
          var s = W, l = s.child;
          if (W.flags & 16) {
            var o = s.deletions;
            if (o !== null) {
              for (var i = 0; i < o.length; i++) {
                var m = o[i];
                for (W = m; W !== null; ) {
                  var F = W;
                  switch (F.tag) {
                    case 0:
                    case 11:
                    case 15:
                      Rn(8, F, s);
                  }
                  var v = F.child;
                  if (v !== null) v.return = F, W = v;
                  else for (; W !== null; ) {
                    F = W;
                    var g = F.sibling, j = F.return;
                    if (zd(F), F === m) {
                      W = null;
                      break;
                    }
                    if (g !== null) {
                      g.return = j, W = g;
                      break;
                    }
                    W = j;
                  }
                }
              }
              var B = s.alternate;
              if (B !== null) {
                var x = B.child;
                if (x !== null) {
                  B.child = null;
                  do {
                    var $ = x.sibling;
                    x.sibling = null, x = $;
                  } while (x !== null);
                }
              }
              W = s;
            }
          }
          if (s.subtreeFlags & 2064 && l !== null) l.return = s, W = l;
          else e: for (; W !== null; ) {
            if (s = W, s.flags & 2048) switch (s.tag) {
              case 0:
              case 11:
              case 15:
                Rn(9, s, s.return);
            }
            var p = s.sibling;
            if (p !== null) {
              p.return = s.return, W = p;
              break e;
            }
            W = s.return;
          }
        }
        var d = e.current;
        for (W = d; W !== null; ) {
          l = W;
          var c = l.child;
          if (l.subtreeFlags & 2064 && c !== null) c.return = l, W = c;
          else e: for (l = d; W !== null; ) {
            if (o = W, o.flags & 2048) try {
              switch (o.tag) {
                case 0:
                case 11:
                case 15:
                  za(9, o);
              }
            } catch (S) {
              De(o, o.return, S);
            }
            if (o === l) {
              W = null;
              break e;
            }
            var k = o.sibling;
            if (k !== null) {
              k.return = o.return, W = k;
              break e;
            }
            W = o.return;
          }
        }
        if (me = a, gr(), Lt && typeof Lt.onPostCommitFiberRoot == "function") try {
          Lt.onPostCommitFiberRoot(Ba, e);
        } catch {
        }
        u = !0;
      }
      return u;
    } finally {
      he = r, vt.transition = t;
    }
  }
  return !1;
}
function Ni(e, t, r) {
  t = xn(r, t), t = kd(e, t, 1), e = or(e, t, 1), t = nt(), e !== null && (cu(e, 1, t), it(e, t));
}
function De(e, t, r) {
  if (e.tag === 3) Ni(e, e, r);
  else for (; t !== null; ) {
    if (t.tag === 3) {
      Ni(t, e, r);
      break;
    } else if (t.tag === 1) {
      var u = t.stateNode;
      if (typeof t.type.getDerivedStateFromError == "function" || typeof u.componentDidCatch == "function" && (ir === null || !ir.has(u))) {
        e = xn(r, e), e = jd(t, e, 1), t = or(t, e, 1), e = nt(), t !== null && (cu(t, 1, e), it(t, e));
        break;
      }
    }
    t = t.return;
  }
}
function _p(e, t, r) {
  var u = e.pingCache;
  u !== null && u.delete(t), t = nt(), e.pingedLanes |= e.suspendedLanes & r, Re === e && (We & r) === r && (Te === 4 || Te === 3 && (We & 130023424) === We && 500 > Me() - so ? Ar(e, 0) : ao |= r), it(e, t);
}
function Wd(e, t) {
  t === 0 && (e.mode & 1 ? (t = Eu, Eu <<= 1, !(Eu & 130023424) && (Eu = 4194304)) : t = 1);
  var r = nt();
  e = Ht(e, t), e !== null && (cu(e, t, r), it(e, r));
}
function Sp(e) {
  var t = e.memoizedState, r = 0;
  t !== null && (r = t.retryLane), Wd(e, r);
}
function Mp(e, t) {
  var r = 0;
  switch (e.tag) {
    case 13:
      var u = e.stateNode, a = e.memoizedState;
      a !== null && (r = a.retryLane);
      break;
    case 19:
      u = e.stateNode;
      break;
    default:
      throw Error(L(314));
  }
  u !== null && u.delete(t), Wd(e, r);
}
var Qd;
Qd = function(e, t, r) {
  if (e !== null) if (e.memoizedProps !== t.pendingProps || lt.current) st = !0;
  else {
    if (!(e.lanes & r) && !(t.flags & 128)) return st = !1, vp(e, t, r);
    st = !!(e.flags & 131072);
  }
  else st = !1, je && t.flags & 1048576 && Zc(t, da, t.index);
  switch (t.lanes = 0, t.tag) {
    case 2:
      var u = t.type;
      Ku(e, t), e = t.pendingProps;
      var a = dn(t, Xe.current);
      ln(t, r), a = Jl(null, t, u, e, a, r);
      var s = eo();
      return t.flags |= 1, typeof a == "object" && a !== null && typeof a.render == "function" && a.$$typeof === void 0 ? (t.tag = 1, t.memoizedState = null, t.updateQueue = null, ot(u) ? (s = !0, ia(t)) : s = !1, t.memoizedState = a.state !== null && a.state !== void 0 ? a.state : null, Kl(t), a.updater = La, t.stateNode = a, a._reactInternals = t, rl(t, u, e, r), t = al(null, t, u, !0, s, r)) : (t.tag = 0, je && s && Ol(t), tt(null, t, a, r), t = t.child), t;
    case 16:
      u = t.elementType;
      e: {
        switch (Ku(e, t), e = t.pendingProps, a = u._init, u = a(u._payload), t.type = u, a = t.tag = Lp(u), e = kt(u, e), a) {
          case 0:
            t = ul(null, t, u, e, r);
            break e;
          case 1:
            t = gi(null, t, u, e, r);
            break e;
          case 11:
            t = xi(null, t, u, e, r);
            break e;
          case 14:
            t = hi(null, t, u, kt(u.type, e), r);
            break e;
        }
        throw Error(L(306, u, ""));
      }
      return t;
    case 0:
      return u = t.type, a = t.pendingProps, a = t.elementType === u ? a : kt(u, a), ul(e, t, u, a, r);
    case 1:
      return u = t.type, a = t.pendingProps, a = t.elementType === u ? a : kt(u, a), gi(e, t, u, a, r);
    case 3:
      e: {
        if (Ad(t), e === null) throw Error(L(387));
        u = t.pendingProps, s = t.memoizedState, a = s.element, rd(e, t), fa(t, u, null, r);
        var l = t.memoizedState;
        if (u = l.element, s.isDehydrated) if (s = { element: u, isDehydrated: !1, cache: l.cache, pendingSuspenseBoundaries: l.pendingSuspenseBoundaries, transitions: l.transitions }, t.updateQueue.baseState = s, t.memoizedState = s, t.flags & 256) {
          a = xn(Error(L(423)), t), t = bi(e, t, u, r, a);
          break e;
        } else if (u !== a) {
          a = xn(Error(L(424)), t), t = bi(e, t, u, r, a);
          break e;
        } else for (mt = lr(t.stateNode.containerInfo.firstChild), pt = t, je = !0, Ct = null, r = ed(t, null, u, r), t.child = r; r; ) r.flags = r.flags & -3 | 4096, r = r.sibling;
        else {
          if (mn(), u === a) {
            t = Vt(e, t, r);
            break e;
          }
          tt(e, t, u, r);
        }
        t = t.child;
      }
      return t;
    case 5:
      return nd(t), e === null && Js(t), u = t.type, a = t.pendingProps, s = e !== null ? e.memoizedProps : null, l = a.children, Ks(u, a) ? l = null : s !== null && Ks(u, s) && (t.flags |= 32), Bd(e, t), tt(e, t, l, r), t.child;
    case 6:
      return e === null && Js(t), null;
    case 13:
      return Dd(e, t, r);
    case 4:
      return Yl(t, t.stateNode.containerInfo), u = t.pendingProps, e === null ? t.child = pn(t, null, u, r) : tt(e, t, u, r), t.child;
    case 11:
      return u = t.type, a = t.pendingProps, a = t.elementType === u ? a : kt(u, a), xi(e, t, u, a, r);
    case 7:
      return tt(e, t, t.pendingProps, r), t.child;
    case 8:
      return tt(e, t, t.pendingProps.children, r), t.child;
    case 12:
      return tt(e, t, t.pendingProps.children, r), t.child;
    case 10:
      e: {
        if (u = t.type._context, a = t.pendingProps, s = t.memoizedProps, l = a.value, ve(ma, u._currentValue), u._currentValue = l, s !== null) if (At(s.value, l)) {
          if (s.children === a.children && !lt.current) {
            t = Vt(e, t, r);
            break e;
          }
        } else for (s = t.child, s !== null && (s.return = t); s !== null; ) {
          var o = s.dependencies;
          if (o !== null) {
            l = s.child;
            for (var i = o.firstContext; i !== null; ) {
              if (i.context === u) {
                if (s.tag === 1) {
                  i = Ut(-1, r & -r), i.tag = 2;
                  var m = s.updateQueue;
                  if (m !== null) {
                    m = m.shared;
                    var F = m.pending;
                    F === null ? i.next = i : (i.next = F.next, F.next = i), m.pending = i;
                  }
                }
                s.lanes |= r, i = s.alternate, i !== null && (i.lanes |= r), el(s.return, r, t), o.lanes |= r;
                break;
              }
              i = i.next;
            }
          } else if (s.tag === 10) l = s.type === t.type ? null : s.child;
          else if (s.tag === 18) {
            if (l = s.return, l === null) throw Error(L(341));
            l.lanes |= r, o = l.alternate, o !== null && (o.lanes |= r), el(l, r, t), l = s.sibling;
          } else l = s.child;
          if (l !== null) l.return = s;
          else for (l = s; l !== null; ) {
            if (l === t) {
              l = null;
              break;
            }
            if (s = l.sibling, s !== null) {
              s.return = l.return, l = s;
              break;
            }
            l = l.return;
          }
          s = l;
        }
        tt(e, t, a.children, r), t = t.child;
      }
      return t;
    case 9:
      return a = t.type, u = t.pendingProps.children, ln(t, r), a = Ft(a), u = u(a), t.flags |= 1, tt(e, t, u, r), t.child;
    case 14:
      return u = t.type, a = kt(u, t.pendingProps), a = kt(u.type, a), hi(e, t, u, a, r);
    case 15:
      return Cd(e, t, t.type, t.pendingProps, r);
    case 17:
      return u = t.type, a = t.pendingProps, a = t.elementType === u ? a : kt(u, a), Ku(e, t), t.tag = 1, ot(u) ? (e = !0, ia(t)) : e = !1, ln(t, r), Ed(t, u, a), rl(t, u, a, r), al(null, t, u, !0, e, r);
    case 19:
      return _d(e, t, r);
    case 22:
      return Nd(e, t, r);
  }
  throw Error(L(156, t.tag));
};
function Kd(e, t) {
  return vc(e, t);
}
function $p(e, t, r, u) {
  this.tag = e, this.key = r, this.sibling = this.child = this.return = this.stateNode = this.type = this.elementType = null, this.index = 0, this.ref = null, this.pendingProps = t, this.dependencies = this.memoizedState = this.updateQueue = this.memoizedProps = null, this.mode = u, this.subtreeFlags = this.flags = 0, this.deletions = null, this.childLanes = this.lanes = 0, this.alternate = null;
}
function yt(e, t, r, u) {
  return new $p(e, t, r, u);
}
function co(e) {
  return e = e.prototype, !(!e || !e.isReactComponent);
}
function Lp(e) {
  if (typeof e == "function") return co(e) ? 1 : 0;
  if (e != null) {
    if (e = e.$$typeof, e === Al) return 11;
    if (e === Dl) return 14;
  }
  return 2;
}
function dr(e, t) {
  var r = e.alternate;
  return r === null ? (r = yt(e.tag, t, e.key, e.mode), r.elementType = e.elementType, r.type = e.type, r.stateNode = e.stateNode, r.alternate = e, e.alternate = r) : (r.pendingProps = t, r.type = e.type, r.flags = 0, r.subtreeFlags = 0, r.deletions = null), r.flags = e.flags & 14680064, r.childLanes = e.childLanes, r.lanes = e.lanes, r.child = e.child, r.memoizedProps = e.memoizedProps, r.memoizedState = e.memoizedState, r.updateQueue = e.updateQueue, t = e.dependencies, r.dependencies = t === null ? null : { lanes: t.lanes, firstContext: t.firstContext }, r.sibling = e.sibling, r.index = e.index, r.ref = e.ref, r;
}
function Gu(e, t, r, u, a, s) {
  var l = 2;
  if (u = e, typeof e == "function") co(e) && (l = 1);
  else if (typeof e == "string") l = 5;
  else e: switch (e) {
    case qr:
      return Dr(r.children, a, s, t);
    case Bl:
      l = 8, a |= 8;
      break;
    case Cs:
      return e = yt(12, r, t, a | 2), e.elementType = Cs, e.lanes = s, e;
    case Ns:
      return e = yt(13, r, t, a), e.elementType = Ns, e.lanes = s, e;
    case Bs:
      return e = yt(19, r, t, a), e.elementType = Bs, e.lanes = s, e;
    case nc:
      return Ta(r, a, s, t);
    default:
      if (typeof e == "object" && e !== null) switch (e.$$typeof) {
        case tc:
          l = 10;
          break e;
        case rc:
          l = 9;
          break e;
        case Al:
          l = 11;
          break e;
        case Dl:
          l = 14;
          break e;
        case Xt:
          l = 16, u = null;
          break e;
      }
      throw Error(L(130, e == null ? e : typeof e, ""));
  }
  return t = yt(l, r, t, a), t.elementType = e, t.type = u, t.lanes = s, t;
}
function Dr(e, t, r, u) {
  return e = yt(7, e, u, t), e.lanes = r, e;
}
function Ta(e, t, r, u) {
  return e = yt(22, e, u, t), e.elementType = nc, e.lanes = r, e.stateNode = { isHidden: !1 }, e;
}
function xs(e, t, r) {
  return e = yt(6, e, null, t), e.lanes = r, e;
}
function hs(e, t, r) {
  return t = yt(4, e.children !== null ? e.children : [], e.key, t), t.lanes = r, t.stateNode = { containerInfo: e.containerInfo, pendingChildren: null, implementation: e.implementation }, t;
}
function zp(e, t, r, u, a) {
  this.tag = t, this.containerInfo = e, this.finishedWork = this.pingCache = this.current = this.pendingChildren = null, this.timeoutHandle = -1, this.callbackNode = this.pendingContext = this.context = null, this.callbackPriority = 0, this.eventTimes = Za(0), this.expirationTimes = Za(-1), this.entangledLanes = this.finishedLanes = this.mutableReadLanes = this.expiredLanes = this.pingedLanes = this.suspendedLanes = this.pendingLanes = 0, this.entanglements = Za(0), this.identifierPrefix = u, this.onRecoverableError = a, this.mutableSourceEagerHydrationData = null;
}
function mo(e, t, r, u, a, s, l, o, i) {
  return e = new zp(e, t, r, o, i), t === 1 ? (t = 1, s === !0 && (t |= 8)) : t = 0, s = yt(3, null, null, t), e.current = s, s.stateNode = e, s.memoizedState = { element: u, isDehydrated: r, cache: null, transitions: null, pendingSuspenseBoundaries: null }, Kl(s), e;
}
function Pp(e, t, r) {
  var u = 3 < arguments.length && arguments[3] !== void 0 ? arguments[3] : null;
  return { $$typeof: Ur, key: u == null ? null : "" + u, children: e, containerInfo: t, implementation: r };
}
function Yd(e) {
  if (!e) return xr;
  e = e._reactInternals;
  e: {
    if (Ir(e) !== e || e.tag !== 1) throw Error(L(170));
    var t = e;
    do {
      switch (t.tag) {
        case 3:
          t = t.stateNode.context;
          break e;
        case 1:
          if (ot(t.type)) {
            t = t.stateNode.__reactInternalMemoizedMergedChildContext;
            break e;
          }
      }
      t = t.return;
    } while (t !== null);
    throw Error(L(171));
  }
  if (e.tag === 1) {
    var r = e.type;
    if (ot(r)) return Kc(e, r, t);
  }
  return t;
}
function Zd(e, t, r, u, a, s, l, o, i) {
  return e = mo(r, u, !0, e, a, s, l, o, i), e.context = Yd(null), r = e.current, u = nt(), a = cr(r), s = Ut(u, a), s.callback = t ?? null, or(r, s, a), e.current.lanes = a, cu(e, a, u), it(e, u), e;
}
function wa(e, t, r, u) {
  var a = t.current, s = nt(), l = cr(a);
  return r = Yd(r), t.context === null ? t.context = r : t.pendingContext = r, t = Ut(s, l), t.payload = { element: e }, u = u === void 0 ? null : u, u !== null && (t.callback = u), e = or(a, t, l), e !== null && (Bt(e, a, l, s), Vu(e, a, l)), l;
}
function Ea(e) {
  if (e = e.current, !e.child) return null;
  switch (e.child.tag) {
    case 5:
      return e.child.stateNode;
    default:
      return e.child.stateNode;
  }
}
function Bi(e, t) {
  if (e = e.memoizedState, e !== null && e.dehydrated !== null) {
    var r = e.retryLane;
    e.retryLane = r !== 0 && r < t ? r : t;
  }
}
function gs(e, t) {
  Bi(e, t), (e = e.alternate) && Bi(e, t);
}
function Tp() {
  return null;
}
var Ai = typeof reportError == "function" ? reportError : function(e) {
  console.error(e);
};
function hl(e) {
  this._internalRoot = e;
}
ka.prototype.render = hl.prototype.render = function(e) {
  var t = this._internalRoot;
  if (t === null) throw Error(L(409));
  wa(e, t, null, null);
}, ka.prototype.unmount = hl.prototype.unmount = function() {
  var e = this._internalRoot;
  if (e !== null) {
    this._internalRoot = null;
    var t = e.containerInfo;
    Pr(function() {
      wa(null, e, null, null);
    }), t[Ot] = null;
  }
};
function ka(e) {
  this._internalRoot = e;
}
ka.prototype.unstable_scheduleHydration = function(e) {
  if (e) {
    var t = Nc();
    e = { blockedOn: null, target: e, priority: t };
    for (var r = 0; r < er.length && t !== 0 && t < er[r].priority; r++) ;
    er.splice(r, 0, e), r === 0 && Ac(e);
  }
};
function bs(e) {
  return !(!e || e.nodeType !== 1 && e.nodeType !== 9 && e.nodeType !== 11);
}
function $u(e) {
  return !(!e || e.nodeType !== 1 && e.nodeType !== 9 && e.nodeType !== 11 && (e.nodeType !== 8 || e.nodeValue !== " react-mount-point-unstable "));
}
function Di() {
}
function Ip(e, t, r, u, a) {
  if (a) {
    if (typeof u == "function") {
      var s = u;
      u = function() {
        var m = Ea(l);
        s.call(m);
      };
    }
    var l = Zd(t, u, e, 0, null, !1, !1, "", Di);
    return e._reactRootContainer = l, e[Ot] = l.current, Gn(e.nodeType === 8 ? e.parentNode : e), Pr(), l;
  }
  for (; a = e.lastChild; ) e.removeChild(a);
  if (typeof u == "function") {
    var o = u;
    u = function() {
      var m = Ea(i);
      o.call(m);
    };
  }
  var i = mo(e, 0, !1, null, null, !1, !1, "", Di);
  return e._reactRootContainer = i, e[Ot] = i.current, Gn(e.nodeType === 8 ? e.parentNode : e), Pr(function() {
    wa(t, i, r, u);
  }), i;
}
function Lu(e, t, r, u, a) {
  var s = r._reactRootContainer;
  if (s) {
    var l = s;
    if (typeof a == "function") {
      var o = a;
      a = function() {
        var i = Ea(l);
        o.call(i);
      };
    }
    wa(t, l, e, a);
  } else l = Ip(r, t, e, a, u);
  return Ea(l);
}
jc = function(e) {
  switch (e.tag) {
    case 3:
      var t = e.stateNode;
      if (t.current.memoizedState.isDehydrated) {
        var r = Sn(t.pendingLanes);
        r !== 0 && (Ml(t, r | 1), it(t, Me()), !(me & 6) && (hn = Me() + 500, gr()));
      }
      break;
    case 13:
      Pr(function() {
        var u = Ht(e, 1);
        if (u !== null) {
          var a = nt();
          Bt(u, e, 1, a);
        }
      }), gs(e, 1);
  }
}, $l = function(e) {
  if (e.tag === 13) {
    var t = Ht(e, 134217728);
    if (t !== null) {
      var r = nt();
      Bt(t, e, 134217728, r);
    }
    gs(e, 134217728);
  }
}, Cc = function(e) {
  if (e.tag === 13) {
    var t = cr(e), r = Ht(e, t);
    if (r !== null) {
      var u = nt();
      Bt(r, e, t, u);
    }
    gs(e, t);
  }
}, Nc = function() {
  return he;
}, Bc = function(e, t) {
  var r = he;
  try {
    return he = e, t();
  } finally {
    he = r;
  }
}, Ts = function(e, t, r) {
  switch (t) {
    case "input":
      if (_s(e, r), t = r.name, r.type === "radio" && t != null) {
        for (r = e; r.parentNode; ) r = r.parentNode;
        for (r = r.querySelectorAll("input[name=" + JSON.stringify("" + t) + '][type="radio"]'), t = 0; t < r.length; t++) {
          var u = r[t];
          if (u !== e && u.form === e.form) {
            var a = Sa(u);
            if (!a) throw Error(L(90));
            ac(u), _s(u, a);
          }
        }
      }
      break;
    case "textarea":
      lc(e, r);
      break;
    case "select":
      t = r.value, t != null && nn(e, !!r.multiple, t, !1);
  }
}, fc = lo, xc = Pr;
var Rp = { usingClientEntryPoint: !1, Events: [mu, Kr, Sa, mc, pc, lo] }, Bn = { findFiberByHostInstance: kr, bundleType: 0, version: "18.3.1", rendererPackageName: "react-dom" }, Op = { bundleType: Bn.bundleType, version: Bn.version, rendererPackageName: Bn.rendererPackageName, rendererConfig: Bn.rendererConfig, overrideHookState: null, overrideHookStateDeletePath: null, overrideHookStateRenamePath: null, overrideProps: null, overridePropsDeletePath: null, overridePropsRenamePath: null, setErrorHandler: null, setSuspenseHandler: null, scheduleUpdate: null, currentDispatcherRef: Kt.ReactCurrentDispatcher, findHostInstanceByFiber: function(e) {
  return e = bc(e), e === null ? null : e.stateNode;
}, findFiberByHostInstance: Bn.findFiberByHostInstance || Tp, findHostInstancesForRefresh: null, scheduleRefresh: null, scheduleRoot: null, setRefreshHandler: null, getCurrentFiber: null, reconcilerVersion: "18.3.1-next-f1338f8080-20240426" };
if (typeof __REACT_DEVTOOLS_GLOBAL_HOOK__ < "u") {
  var zu = __REACT_DEVTOOLS_GLOBAL_HOOK__;
  if (!zu.isDisabled && zu.supportsFiber) try {
    Ba = zu.inject(Op), Lt = zu;
  } catch {
  }
}
ct.__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED = Rp, ct.createPortal = function(e, t) {
  var r = 2 < arguments.length && arguments[2] !== void 0 ? arguments[2] : null;
  if (!bs(t)) throw Error(L(200));
  return Pp(e, t, null, r);
}, ct.createRoot = function(e, t) {
  if (!bs(e)) throw Error(L(299));
  var r = !1, u = "", a = Ai;
  return t != null && (t.unstable_strictMode === !0 && (r = !0), t.identifierPrefix !== void 0 && (u = t.identifierPrefix), t.onRecoverableError !== void 0 && (a = t.onRecoverableError)), t = mo(e, 1, !1, null, null, r, !1, u, a), e[Ot] = t.current, Gn(e.nodeType === 8 ? e.parentNode : e), new hl(t);
}, ct.findDOMNode = function(e) {
  if (e == null) return null;
  if (e.nodeType === 1) return e;
  var t = e._reactInternals;
  if (t === void 0) throw typeof e.render == "function" ? Error(L(188)) : (e = Object.keys(e).join(","), Error(L(268, e)));
  return e = bc(t), e = e === null ? null : e.stateNode, e;
}, ct.flushSync = function(e) {
  return Pr(e);
}, ct.hydrate = function(e, t, r) {
  if (!$u(t)) throw Error(L(200));
  return Lu(null, e, t, !0, r);
}, ct.hydrateRoot = function(e, t, r) {
  if (!bs(e)) throw Error(L(405));
  var u = r != null && r.hydratedSources || null, a = !1, s = "", l = Ai;
  if (r != null && (r.unstable_strictMode === !0 && (a = !0), r.identifierPrefix !== void 0 && (s = r.identifierPrefix), r.onRecoverableError !== void 0 && (l = r.onRecoverableError)), t = Zd(t, null, e, 1, r ?? null, a, !1, s, l), e[Ot] = t.current, Gn(e), u) for (e = 0; e < u.length; e++) r = u[e], a = r._getVersion, a = a(r._source), t.mutableSourceEagerHydrationData == null ? t.mutableSourceEagerHydrationData = [r, a] : t.mutableSourceEagerHydrationData.push(r, a);
  return new ka(t);
}, ct.render = function(e, t, r) {
  if (!$u(t)) throw Error(L(200));
  return Lu(null, e, t, !1, r);
}, ct.unmountComponentAtNode = function(e) {
  if (!$u(e)) throw Error(L(40));
  return e._reactRootContainer ? (Pr(function() {
    Lu(null, null, e, !1, function() {
      e._reactRootContainer = null, e[Ot] = null;
    });
  }), !0) : !1;
}, ct.unstable_batchedUpdates = lo, ct.unstable_renderSubtreeIntoContainer = function(e, t, r, u) {
  if (!$u(r)) throw Error(L(200));
  if (e == null || e._reactInternals === void 0) throw Error(L(38));
  return Lu(e, t, r, !1, u);
}, ct.version = "18.3.1-next-f1338f8080-20240426";
function Gd() {
  if (!(typeof __REACT_DEVTOOLS_GLOBAL_HOOK__ > "u" || typeof __REACT_DEVTOOLS_GLOBAL_HOOK__.checkDCE != "function")) try {
    __REACT_DEVTOOLS_GLOBAL_HOOK__.checkDCE(Gd);
  } catch (e) {
    console.error(e);
  }
}
Gd(), Xi.exports = ct;
var Hp = Xi.exports, Xd, _i = Hp;
Xd = _i.createRoot, _i.hydrateRoot;
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Up = (e) => e.replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase(), Jd = (...e) => e.filter((t, r, u) => !!t && t.trim() !== "" && u.indexOf(t) === r).join(" ").trim();
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
var qp = { xmlns: "http://www.w3.org/2000/svg", width: 24, height: 24, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: 2, strokeLinecap: "round", strokeLinejoin: "round" };
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Vp = b.forwardRef(({ color: e = "currentColor", size: t = 24, strokeWidth: r = 2, absoluteStrokeWidth: u, className: a = "", children: s, iconNode: l, ...o }, i) => b.createElement("svg", { ref: i, ...qp, width: t, height: t, stroke: e, strokeWidth: u ? Number(r) * 24 / Number(t) : r, className: Jd("lucide", a), ...o }, [...l.map(([m, F]) => b.createElement(m, F)), ...Array.isArray(s) ? s : [s]]));
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const q = (e, t) => {
  const r = b.forwardRef(({ className: u, ...a }, s) => b.createElement(Vp, { ref: s, iconNode: t, className: Jd(`lucide-${Up(e)}`, u), ...a }));
  return r.displayName = `${e}`, r;
};
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Ia = q("Activity", [["path", { d: "M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2", key: "169zse" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const e0 = q("Archive", [["rect", { width: "20", height: "5", x: "2", y: "3", rx: "1", key: "1wp1u1" }], ["path", { d: "M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8", key: "1s80jp" }], ["path", { d: "M10 12h4", key: "a56b0p" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Wp = q("ArrowRight", [["path", { d: "M5 12h14", key: "1ays0h" }], ["path", { d: "m12 5 7 7-7 7", key: "xquz4c" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const fu = q("ArrowUpRight", [["path", { d: "M7 7h10v10", key: "1tivn9" }], ["path", { d: "M7 17 17 7", key: "1vkiza" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Qp = q("BellOff", [["path", { d: "M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5", key: "o7mx20" }], ["path", { d: "M17 17H3s3-2 3-9a4.67 4.67 0 0 1 .3-1.7", key: "16f1lm" }], ["path", { d: "M10.3 21a1.94 1.94 0 0 0 3.4 0", key: "qgo35s" }], ["path", { d: "m2 2 20 20", key: "1ooewy" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Nr = q("Bell", [["path", { d: "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9", key: "1qo2s2" }], ["path", { d: "M10.3 21a1.94 1.94 0 0 0 3.4 0", key: "qgo35s" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Kp = q("BookOpen", [["path", { d: "M12 7v14", key: "1akyts" }], ["path", { d: "M3 18a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h5a4 4 0 0 1 4 4 4 4 0 0 1 4-4h5a1 1 0 0 1 1 1v13a1 1 0 0 1-1 1h-6a3 3 0 0 0-3 3 3 3 0 0 0-3-3z", key: "ruj8y" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const t0 = q("Bookmark", [["path", { d: "m19 21-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z", key: "1fy3hk" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Yp = q("Bot", [["path", { d: "M12 8V4H8", key: "hb8ula" }], ["rect", { width: "16", height: "12", x: "4", y: "8", rx: "2", key: "enze0r" }], ["path", { d: "M2 14h2", key: "vft8re" }], ["path", { d: "M20 14h2", key: "4cs60a" }], ["path", { d: "M15 13v2", key: "1xurst" }], ["path", { d: "M9 13v2", key: "rq6x2g" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Zp = q("Building2", [["path", { d: "M6 22V4a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v18Z", key: "1b4qmf" }], ["path", { d: "M6 12H4a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2h2", key: "i71pzd" }], ["path", { d: "M18 9h2a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-2", key: "10jefs" }], ["path", { d: "M10 6h4", key: "1itunk" }], ["path", { d: "M10 10h4", key: "tcdvrf" }], ["path", { d: "M10 14h4", key: "kelpxr" }], ["path", { d: "M10 18h4", key: "1ulq68" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Gp = q("ChartColumn", [["path", { d: "M3 3v16a2 2 0 0 0 2 2h16", key: "c24i48" }], ["path", { d: "M18 17V9", key: "2bz60n" }], ["path", { d: "M13 17V5", key: "1frdt8" }], ["path", { d: "M8 17v-3", key: "17ska0" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const r0 = q("CheckCheck", [["path", { d: "M18 6 7 17l-5-5", key: "116fxf" }], ["path", { d: "m22 10-7.5 7.5L13 16", key: "ke71qq" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const po = q("Check", [["path", { d: "M20 6 9 17l-5-5", key: "1gmf2c" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const gl = q("ChevronLeft", [["path", { d: "m15 18-6-6 6-6", key: "1wnfg3" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const bl = q("ChevronRight", [["path", { d: "m9 18 6-6-6-6", key: "mthhwq" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Ra = q("Clock", [["circle", { cx: "12", cy: "12", r: "10", key: "1mglay" }], ["polyline", { points: "12 6 12 12 16 14", key: "68esgv" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Si = q("Compass", [["path", { d: "m16.24 7.76-1.804 5.411a2 2 0 0 1-1.265 1.265L7.76 16.24l1.804-5.411a2 2 0 0 1 1.265-1.265z", key: "9ktpf1" }], ["circle", { cx: "12", cy: "12", r: "10", key: "1mglay" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const yl = q("Copy", [["rect", { width: "14", height: "14", x: "8", y: "8", rx: "2", ry: "2", key: "17jyea" }], ["path", { d: "M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2", key: "zix9uf" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Xp = q("Cpu", [["rect", { width: "16", height: "16", x: "4", y: "4", rx: "2", key: "14l7u7" }], ["rect", { width: "6", height: "6", x: "9", y: "9", rx: "1", key: "5aljv4" }], ["path", { d: "M15 2v2", key: "13l42r" }], ["path", { d: "M15 20v2", key: "15mkzm" }], ["path", { d: "M2 15h2", key: "1gxd5l" }], ["path", { d: "M2 9h2", key: "1bbxkp" }], ["path", { d: "M20 15h2", key: "19e6y8" }], ["path", { d: "M20 9h2", key: "19tzq7" }], ["path", { d: "M9 2v2", key: "165o2o" }], ["path", { d: "M9 20v2", key: "i2bqo8" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const ja = q("Download", [["path", { d: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4", key: "ih7n3h" }], ["polyline", { points: "7 10 12 15 17 10", key: "2ggqvy" }], ["line", { x1: "12", x2: "12", y1: "15", y2: "3", key: "1vk2je" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const fo = q("Earth", [["path", { d: "M21.54 15H17a2 2 0 0 0-2 2v4.54", key: "1djwo0" }], ["path", { d: "M7 3.34V5a3 3 0 0 0 3 3a2 2 0 0 1 2 2c0 1.1.9 2 2 2a2 2 0 0 0 2-2c0-1.1.9-2 2-2h3.17", key: "1tzkfa" }], ["path", { d: "M11 21.95V18a2 2 0 0 0-2-2a2 2 0 0 1-2-2v-1a2 2 0 0 0-2-2H2.05", key: "14pb5j" }], ["circle", { cx: "12", cy: "12", r: "10", key: "1mglay" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Mi = q("ExternalLink", [["path", { d: "M15 3h6v6", key: "1q9fwt" }], ["path", { d: "M10 14 21 3", key: "gplh6r" }], ["path", { d: "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6", key: "a6xqqp" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const xo = q("FileText", [["path", { d: "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z", key: "1rqfz7" }], ["path", { d: "M14 2v4a2 2 0 0 0 2 2h4", key: "tnqrlb" }], ["path", { d: "M10 9H8", key: "b1mrlr" }], ["path", { d: "M16 13H8", key: "t4e002" }], ["path", { d: "M16 17H8", key: "z1uh3a" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const ho = q("Flame", [["path", { d: "M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.072-2.143-.224-4.054 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.153.433-2.294 1-3a2.5 2.5 0 0 0 2.5 2.5z", key: "96xj49" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Jp = q("FolderKanban", [["path", { d: "M4 20h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.93a2 2 0 0 1-1.66-.9l-.82-1.2A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13c0 1.1.9 2 2 2Z", key: "1fr9dc" }], ["path", { d: "M8 10v4", key: "tgpxqk" }], ["path", { d: "M12 10v2", key: "hh53o1" }], ["path", { d: "M16 10v6", key: "1d6xys" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const e1 = q("GitBranch", [["line", { x1: "6", x2: "6", y1: "3", y2: "15", key: "17qcm7" }], ["circle", { cx: "18", cy: "6", r: "3", key: "1h7g24" }], ["circle", { cx: "6", cy: "18", r: "3", key: "fqmcym" }], ["path", { d: "M18 9a9 9 0 0 1-9 9", key: "n2h4wq" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const t1 = q("Globe", [["circle", { cx: "12", cy: "12", r: "10", key: "1mglay" }], ["path", { d: "M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20", key: "13o1zl" }], ["path", { d: "M2 12h20", key: "9i4pu4" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const r1 = q("GraduationCap", [["path", { d: "M21.42 10.922a1 1 0 0 0-.019-1.838L12.83 5.18a2 2 0 0 0-1.66 0L2.6 9.08a1 1 0 0 0 0 1.832l8.57 3.908a2 2 0 0 0 1.66 0z", key: "j76jl0" }], ["path", { d: "M22 10v6", key: "1lu8f3" }], ["path", { d: "M6 12.5V16a6 3 0 0 0 12 0v-3.5", key: "1r8lef" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const n1 = q("Grid2x2", [["path", { d: "M12 3v18", key: "108xh3" }], ["path", { d: "M3 12h18", key: "1i2n21" }], ["rect", { x: "3", y: "3", width: "18", height: "18", rx: "2", key: "h1oib" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const n0 = q("Highlighter", [["path", { d: "m9 11-6 6v3h9l3-3", key: "1a3l36" }], ["path", { d: "m22 12-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L14 4", key: "14a9rk" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const u1 = q("Inbox", [["polyline", { points: "22 12 16 12 14 15 10 15 8 12 2 12", key: "o97t9d" }], ["path", { d: "M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z", key: "oot6mr" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const vl = q("Languages", [["path", { d: "m5 8 6 6", key: "1wu5hv" }], ["path", { d: "m4 14 6-6 2-3", key: "1k1g8d" }], ["path", { d: "M2 5h12", key: "or177f" }], ["path", { d: "M7 2h1", key: "1t2jsx" }], ["path", { d: "m22 22-5-10-5 10", key: "don7ne" }], ["path", { d: "M14 18h6", key: "1m8k6r" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const su = q("Layers", [["path", { d: "m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z", key: "8b97xw" }], ["path", { d: "m22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65", key: "dd6zsq" }], ["path", { d: "m22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65", key: "ep9fru" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Pe = q("LoaderCircle", [["path", { d: "M21 12a9 9 0 1 1-6.219-8.56", key: "13zald" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const a1 = q("Maximize2", [["polyline", { points: "15 3 21 3 21 9", key: "mznyad" }], ["polyline", { points: "9 21 3 21 3 15", key: "1avn1i" }], ["line", { x1: "21", x2: "14", y1: "3", y2: "10", key: "ota7mn" }], ["line", { x1: "3", x2: "10", y1: "21", y2: "14", key: "1atl0r" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const s1 = q("MessageCircle", [["path", { d: "M7.9 20A9 9 0 1 0 4 16.1L2 22Z", key: "vv11sd" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const l1 = q("MessageSquarePlus", [["path", { d: "M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z", key: "1lielz" }], ["path", { d: "M12 7v6", key: "lw1j43" }], ["path", { d: "M9 10h6", key: "9gxzsh" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const u0 = q("Minimize2", [["polyline", { points: "4 14 10 14 10 20", key: "11kfnr" }], ["polyline", { points: "20 10 14 10 14 4", key: "rlmsce" }], ["line", { x1: "14", x2: "21", y1: "10", y2: "3", key: "o5lafz" }], ["line", { x1: "3", x2: "10", y1: "21", y2: "14", key: "1atl0r" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const $i = q("Monitor", [["rect", { width: "20", height: "14", x: "2", y: "3", rx: "2", key: "48i651" }], ["line", { x1: "8", x2: "16", y1: "21", y2: "21", key: "1svkeh" }], ["line", { x1: "12", x2: "12", y1: "17", y2: "21", key: "vw1qmm" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const mr = q("Network", [["rect", { x: "16", y: "16", width: "6", height: "6", rx: "1", key: "4q2zg0" }], ["rect", { x: "2", y: "16", width: "6", height: "6", rx: "1", key: "8cvhb9" }], ["rect", { x: "9", y: "2", width: "6", height: "6", rx: "1", key: "1egb70" }], ["path", { d: "M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3", key: "1jsf9p" }], ["path", { d: "M12 12V8", key: "2874zd" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const o1 = q("Pause", [["rect", { x: "14", y: "4", width: "4", height: "16", rx: "1", key: "zuxfzm" }], ["rect", { x: "6", y: "4", width: "4", height: "16", rx: "1", key: "1okwgv" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const a0 = q("Pin", [["path", { d: "M12 17v5", key: "bb1du9" }], ["path", { d: "M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z", key: "1nkz8b" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const i1 = q("Play", [["polygon", { points: "6 3 20 12 6 21 6 3", key: "1oa8hb" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Ca = q("Plus", [["path", { d: "M5 12h14", key: "1ays0h" }], ["path", { d: "M12 5v14", key: "s699le" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const cn = q("Radar", [["path", { d: "M19.07 4.93A10 10 0 0 0 6.99 3.34", key: "z3du51" }], ["path", { d: "M4 6h.01", key: "oypzma" }], ["path", { d: "M2.29 9.62A10 10 0 1 0 21.31 8.35", key: "qzzz0" }], ["path", { d: "M16.24 7.76A6 6 0 1 0 8.23 16.67", key: "1yjesh" }], ["path", { d: "M12 18h.01", key: "mhygvu" }], ["path", { d: "M17.99 11.66A6 6 0 0 1 15.77 16.67", key: "1u2y91" }], ["circle", { cx: "12", cy: "12", r: "2", key: "1c9p78" }], ["path", { d: "m13.41 10.59 5.66-5.66", key: "mhq4k0" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Na = q("Radio", [["path", { d: "M4.9 19.1C1 15.2 1 8.8 4.9 4.9", key: "1vaf9d" }], ["path", { d: "M7.8 16.2c-2.3-2.3-2.3-6.1 0-8.5", key: "u1ii0m" }], ["circle", { cx: "12", cy: "12", r: "2", key: "1c9p78" }], ["path", { d: "M16.2 7.8c2.3 2.3 2.3 6.1 0 8.5", key: "1j5fej" }], ["path", { d: "M19.1 4.9C23 8.8 23 15.1 19.1 19", key: "10b0cb" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Dt = q("RefreshCw", [["path", { d: "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8", key: "v9h5vc" }], ["path", { d: "M21 3v5h-5", key: "1q7to0" }], ["path", { d: "M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16", key: "3uifl3" }], ["path", { d: "M8 16H3v5", key: "1cv678" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const gn = q("Rss", [["path", { d: "M4 11a9 9 0 0 1 9 9", key: "pv89mb" }], ["path", { d: "M4 4a16 16 0 0 1 16 16", key: "k0647b" }], ["circle", { cx: "5", cy: "19", r: "1", key: "bfqh0e" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const c1 = q("Save", [["path", { d: "M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z", key: "1c8476" }], ["path", { d: "M17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7", key: "1ydtos" }], ["path", { d: "M7 3v4a1 1 0 0 0 1 1h7", key: "t51u73" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Tr = q("Search", [["circle", { cx: "11", cy: "11", r: "8", key: "4ej97u" }], ["path", { d: "m21 21-4.3-4.3", key: "1qie3q" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const d1 = q("Send", [["path", { d: "M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z", key: "1ffxy3" }], ["path", { d: "m21.854 2.147-10.94 10.939", key: "12cjpa" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const m1 = q("Server", [["rect", { width: "20", height: "8", x: "2", y: "2", rx: "2", ry: "2", key: "ngkwjq" }], ["rect", { width: "20", height: "8", x: "2", y: "14", rx: "2", ry: "2", key: "iecqi9" }], ["line", { x1: "6", x2: "6.01", y1: "6", y2: "6", key: "16zg32" }], ["line", { x1: "6", x2: "6.01", y1: "18", y2: "18", key: "nzw8ys" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const p1 = q("Settings", [["path", { d: "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z", key: "1qme2f" }], ["circle", { cx: "12", cy: "12", r: "3", key: "1v7zrd" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const f1 = q("ShieldCheck", [["path", { d: "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z", key: "oel41y" }], ["path", { d: "m9 12 2 2 4-4", key: "dzmm74" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const s0 = q("Shield", [["path", { d: "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z", key: "oel41y" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const x1 = q("SlidersHorizontal", [["line", { x1: "21", x2: "14", y1: "4", y2: "4", key: "obuewd" }], ["line", { x1: "10", x2: "3", y1: "4", y2: "4", key: "1q6298" }], ["line", { x1: "21", x2: "12", y1: "12", y2: "12", key: "1iu8h1" }], ["line", { x1: "8", x2: "3", y1: "12", y2: "12", key: "ntss68" }], ["line", { x1: "21", x2: "16", y1: "20", y2: "20", key: "14d8ph" }], ["line", { x1: "12", x2: "3", y1: "20", y2: "20", key: "m0wm8r" }], ["line", { x1: "14", x2: "14", y1: "2", y2: "6", key: "14e1ph" }], ["line", { x1: "8", x2: "8", y1: "10", y2: "14", key: "1i6ji0" }], ["line", { x1: "16", x2: "16", y1: "18", y2: "22", key: "1lctlv" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Ze = q("Sparkles", [["path", { d: "M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z", key: "4pj2yx" }], ["path", { d: "M20 3v4", key: "1olli1" }], ["path", { d: "M22 5h-4", key: "1gvqau" }], ["path", { d: "M4 17v2", key: "vumght" }], ["path", { d: "M5 18H3", key: "zchphs" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const h1 = q("Square", [["rect", { width: "18", height: "18", x: "3", y: "3", rx: "2", key: "afitv7" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const _r = q("Star", [["path", { d: "M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z", key: "r04s7s" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const g1 = q("Tag", [["path", { d: "M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z", key: "vktsd0" }], ["circle", { cx: "7.5", cy: "7.5", r: ".5", fill: "currentColor", key: "kqv944" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const lu = q("Trash2", [["path", { d: "M3 6h18", key: "d0wm0j" }], ["path", { d: "M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6", key: "4alrt4" }], ["path", { d: "M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2", key: "v07s0e" }], ["line", { x1: "10", x2: "10", y1: "11", y2: "17", key: "1uufr5" }], ["line", { x1: "14", x2: "14", y1: "11", y2: "17", key: "xtxkd" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const go = q("TrendingDown", [["polyline", { points: "22 17 13.5 8.5 8.5 13.5 2 7", key: "1r2t7k" }], ["polyline", { points: "16 17 22 17 22 11", key: "11uiuu" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Rr = q("TrendingUp", [["polyline", { points: "22 7 13.5 15.5 8.5 10.5 2 17", key: "126l90" }], ["polyline", { points: "16 7 22 7 22 13", key: "kwv8wd" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Li = q("TriangleAlert", [["path", { d: "m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3", key: "wmoenq" }], ["path", { d: "M12 9v4", key: "juzpu7" }], ["path", { d: "M12 17h.01", key: "p32p05" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const zi = q("Upload", [["path", { d: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4", key: "ih7n3h" }], ["polyline", { points: "17 8 12 3 7 8", key: "t8dd8p" }], ["line", { x1: "12", x2: "12", y1: "3", y2: "15", key: "widbto" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const b1 = q("Volume2", [["path", { d: "M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z", key: "uqj9uw" }], ["path", { d: "M16 9a5 5 0 0 1 0 6", key: "1q6k2b" }], ["path", { d: "M19.364 18.364a9 9 0 0 0 0-12.728", key: "ijwkga" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const Fl = q("VolumeX", [["path", { d: "M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z", key: "uqj9uw" }], ["line", { x1: "22", x2: "16", y1: "9", y2: "15", key: "1ewh16" }], ["line", { x1: "16", x2: "22", y1: "9", y2: "15", key: "5ykzw1" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const pr = q("X", [["path", { d: "M18 6 6 18", key: "1bl5f8" }], ["path", { d: "m6 6 12 12", key: "d8bk6v" }]]);
/**
* @license lucide-react v0.462.0 - ISC
*
* This source code is licensed under the ISC license.
* See the LICENSE file in the root directory of this source tree.
*/
const wl = q("Zap", [["path", { d: "M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z", key: "1xq2db" }]]);
let l0 = null;
function Pi(e) {
  l0 = e;
}
function y1(e) {
  if (!e || typeof e != "object") return null;
  const t = (r) => r === "warning" ? "warn" : r || "default";
  return { rpc: e.rpc?.call ? { call: (r, u) => e.rpc.call(r, u) } : void 0, chat: e.chat ? { send: async (r) => {
    if (typeof e.chat.send == "function") return e.chat.send(r);
  }, insertContext: async (r) => {
    if (typeof e.chat.insertContext == "function") return e.chat.insertContext(r);
  } } : void 0, ui: e.ui ? { toast: async (r, u) => {
    typeof e.ui.toast == "function" && e.ui.toast(r, u);
  }, setPageContext: async (r) => {
    typeof e.ui.setPageContext == "function" && e.ui.setPageContext(r);
  }, openExternal: async (r) => {
    typeof e.ui.openExternal == "function" ? await e.ui.openExternal(r) : window.open(r, "_blank", "noopener,noreferrer");
  } } : void 0, statusBar: e.ui ? { set: async (r, u) => {
    typeof e.ui.setStatusBar == "function" && e.ui.setStatusBar(r, { ...u, tone: t(u.tone) });
  }, clear: async (r) => {
    typeof e.ui.clearStatusBar == "function" && e.ui.clearStatusBar(r);
  } } : void 0, mesh: e.mesh?.listNodes ? { listNodes: () => e.mesh.listNodes() } : void 0, events: e.events?.emit ? { emit: (r, u) => e.events.emit(r, u) } : void 0 };
}
function br() {
  return l0 ?? window.astmora ?? null;
}
async function ne(e, t = {}) {
  const r = br();
  if (r?.rpc?.call) {
    const a = await r.rpc.call(e, t);
    if (a && typeof a == "object" && "ok" in a) {
      if (a.ok === !1) throw new Error(String(a.error || `RPC ${e} failed`));
      if ("result" in a) return a.result;
    }
    return a;
  }
  const u = await (await fetch("/rpc", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ method: e, params: t }) })).json();
  if (!u.ok) throw new Error(u.error || `RPC ${e} failed`);
  return u.result;
}
function M(e, t = "info") {
  const r = br();
  r?.ui?.toast && r.ui.toast(e, t).catch(() => {
  });
}
async function Ge(e, t = "已发送到 Astmora 智能体") {
  const r = br();
  if (r?.chat?.send) try {
    return await r.chat.send(e), M(t, "success"), !0;
  } catch {
  }
  if (r?.chat?.insertContext) try {
    return await r.chat.insertContext(e), M("已插入到对话输入框", "info"), !0;
  } catch {
  }
  return M("当前为独立预览模式，未连接到 Astmora 对话宿主", "warning"), !1;
}
async function tn(e) {
  if (!e) return;
  const t = br();
  if (t?.ui?.openExternal) try {
    await t.ui.openExternal(e);
    return;
  } catch {
  }
  window.open(e, "_blank", "noopener,noreferrer");
}
function ys(e, t) {
  const r = br();
  r?.ui?.setPageContext && r.ui.setPageContext({ subtitle: e, details: t }).catch(() => {
  });
}
function Ti(e, t) {
  const r = br();
  if (!r?.statusBar?.set) return;
  const u = e > 0 ? `情报 ${e} 高信号` : `情报 今日 ${t}`, a = e > 0 ? "warning" : "default";
  r.statusBar.set("news-studio-live", { label: u, title: `情报资讯台 · 未读高信号 ${e} 条 · 今日入库 ${t} 条`, tone: a }).catch(() => {
  });
}
async function v1() {
  const e = br();
  if (!e?.mesh?.listNodes) return [];
  try {
    const t = await e.mesh.listNodes();
    if (Array.isArray(t)) return t;
    if (t && Array.isArray(t.nodes)) return t.nodes;
  } catch {
  }
  return [];
}
function F1(e) {
  const t = br();
  !t?.events?.emit || e.length === 0 || t.events.emit("news_studio.high_signal", { count: e.length, top_items: e.slice(0, 5) }).catch(() => {
  });
}
const Z = { overview: (e = 48, t = 0) => ne("news_overview", { hours: e, max_tier: t }), markets: (e = !1) => ne("news_markets", { force: e }), muteTerm: (e, t = !1) => ne("news_mute_term", { term: e, remove: t }), translateTitles: (e) => ne("news_translate_titles", { ids: e }), listStorylines: () => ne("news_list_storylines"), upsertStoryline: (e) => ne("news_upsert_storyline", e), deleteStoryline: (e) => ne("news_delete_storyline", { id: e }), listAlerts: (e = 40) => ne("news_list_alerts", { limit: e }), markAlertsRead: (e = "") => ne("news_mark_alerts_read", { id: e }), entities: (e = {}) => ne("news_entities", e), discoverFeed: (e) => ne("news_discover_feed", { url: e }), testWebhook: (e = {}) => ne("news_test_webhook", e), podcastScript: (e = {}) => ne("news_podcast_script", e), pollUpdates: (e) => ne("news_poll_updates", { since_ts: e }), sectorMatrix: (e = 48) => ne("news_sector_matrix", { hours: e }), exportDossier: (e = {}) => ne("news_export_dossier", e), listPresets: () => ne("news_list_presets"), listSources: () => ne("news_list_sources"), upsertSource: (e) => ne("news_upsert_source", e), deleteSource: (e) => ne("news_delete_source", { id: e }), applyPack: (e, t, r = !1) => ne("news_apply_pack", { pack_id: e, enable: t, fetch_now: r }), fetchSource: (e, t = !0) => ne("news_fetch_source", { id: e, force: t }), fetchAll: (e = {}) => ne("news_fetch_all", e), listItems: (e = {}) => ne("news_list_items", e), getItem: (e) => ne("news_get_item", { id: e }), fetchFulltext: (e) => ne("news_fetch_fulltext", { id: e }), markItem: (e, t) => ne("news_mark_item", { id: e, ...t }), markAllRead: (e = {}) => ne("news_mark_all_read", e), listSnippets: (e = "") => ne("news_list_snippets", { item_id: e }), saveSnippet: (e) => ne("news_save_snippet", e), deleteSnippet: (e) => ne("news_delete_snippet", { id: e }), getClusters: (e = 48) => ne("news_get_clusters", { hours: e }), listRadars: () => ne("news_list_radars"), upsertRadar: (e) => ne("news_upsert_radar", e), deleteRadar: (e) => ne("news_delete_radar", { id: e }), rescoreRadars: () => ne("news_rescore_radars"), listBriefs: () => ne("news_list_briefs"), generateBrief: (e = {}) => ne("news_generate_brief", e), saveBrief: (e) => ne("news_save_brief", e), deleteBrief: (e) => ne("news_delete_brief", { id: e }), importOpml: (e) => ne("news_import_opml", { opml: e }), exportOpml: () => ne("news_export_opml"), proxyImage: (e) => ne("news_proxy_image", { url: e }), getSettings: () => ne("news_get_settings"), saveSettings: (e) => ne("news_save_settings", { settings: e }) }, Br = /* @__PURE__ */ new Map();
let El = !1, Pu = null;
const o0 = "news_studio_ui_prefs_v1";
let i0 = null;
function Ii(e) {
  i0 = e, El = !1;
}
function c0() {
  return i0 || (window?.astmora?.storage ?? null);
}
function Ri() {
  Pu !== null && window.clearTimeout(Pu), Pu = window.setTimeout(() => {
    Pu = null;
    const e = c0();
    if (!e?.set) return;
    const t = {};
    for (const [r, u] of Br.entries()) u.length <= 32768 && (t[r] = u);
    e.set(o0, t).catch(() => {
    });
  }, 400);
}
async function w1() {
  if (El) return;
  El = !0;
  const e = c0();
  if (e?.get) try {
    const t = await e.get(o0), r = t && typeof t == "object" && "value" in t ? t.value : t;
    if (r && typeof r == "object" && !Array.isArray(r)) for (const [u, a] of Object.entries(r)) typeof a == "string" && !Br.has(u) && Br.set(u, a);
  } catch {
  }
}
const Tu = { getItem(e) {
  return Br.has(e) ? Br.get(e) : null;
}, setItem(e, t) {
  Br.set(e, String(t)), Ri();
}, removeItem(e) {
  Br.delete(e), Ri();
} };
async function Xu(e) {
  try {
    if (navigator.clipboard && typeof navigator.clipboard.writeText == "function") return await navigator.clipboard.writeText(e), !0;
  } catch {
  }
  try {
    const t = document.createElement("textarea");
    t.value = e, t.style.position = "fixed", t.style.opacity = "0", t.style.left = "-9999px", document.body.appendChild(t), t.select();
    const r = document.execCommand("copy");
    return document.body.removeChild(t), r;
  } catch {
    return !1;
  }
}
function kl(e, t, r = "text/markdown;charset=utf-8") {
  const u = new Blob([t], { type: r }), a = URL.createObjectURL(u), s = document.createElement("a");
  s.href = a, s.download = e, document.body.appendChild(s), s.click(), document.body.removeChild(s), setTimeout(() => URL.revokeObjectURL(a), 1e3);
}
function rt(e) {
  if (!e) return "未知";
  const t = Date.now() - e;
  if (t < 6e4) return "刚刚";
  const r = Math.floor(t / 6e4);
  if (r < 60) return `${r} 分钟前`;
  const u = Math.floor(r / 60);
  if (u < 24) return `${u} 小时前`;
  const a = Math.floor(u / 24);
  if (a < 14) return `${a} 天前`;
  const s = new Date(e);
  return `${s.getMonth() + 1}/${s.getDate()}`;
}
function ou(e) {
  if (!e) return "";
  const t = new Date(e), r = (u) => String(u).padStart(2, "0");
  return `${t.getFullYear()}-${r(t.getMonth() + 1)}-${r(t.getDate())} ${r(t.getHours())}:${r(t.getMinutes())}`;
}
function Wt(e) {
  switch (e) {
    case "world":
      return "#e11d48";
    case "ai":
      return "#8b5cf6";
    case "dev":
      return "#0ea5e9";
    case "hot":
      return "#f97316";
    case "tech":
      return "#10b981";
    case "finance":
      return "#eab308";
    case "security":
      return "#ef4444";
    default:
      return "#64748b";
  }
}
function Qt(e) {
  switch (e) {
    case "world":
      return "全球大事";
    case "ai":
      return "AI";
    case "dev":
      return "研发";
    case "hot":
      return "热榜";
    case "tech":
      return "科技";
    case "finance":
      return "财经";
    case "security":
      return "安全";
    default:
      return "自定义";
  }
}
function d0(e) {
  return e.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}
function Iu(e) {
  let t = d0(e);
  return t = t.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (r, u, a) => `<a href="${a}" data-external-href="${a}">${u}</a>`), t = t.replace(/`([^`]+)`/g, "<code>$1</code>"), t = t.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>"), t = t.replace(/(^|[^*])_([^_]+)_/g, "$1<em>$2</em>"), t;
}
function E1(e) {
  const t = String(e || "").split(/\r?\n/), r = [];
  let u = !1, a = !1;
  const s = () => {
    u && (r.push("</ul>"), u = !1);
  };
  for (const l of t) {
    if (l.trim().startsWith("```")) {
      s(), a ? (r.push("</code></pre>"), a = !1) : (r.push("<pre><code>"), a = !0);
      continue;
    }
    if (a) {
      r.push(`${d0(l)}
`);
      continue;
    }
    const o = l.trim();
    if (!o) {
      s();
      continue;
    }
    if (/^---+$/.test(o)) {
      s(), r.push("<hr />");
      continue;
    }
    const i = /^(#{1,4})\s+(.*)$/.exec(o);
    if (i) {
      s();
      const m = i[1].length;
      r.push(`<h${m}>${Iu(i[2])}</h${m}>`);
      continue;
    }
    if (o.startsWith("> ")) {
      s(), r.push(`<blockquote>${Iu(o.slice(2))}</blockquote>`);
      continue;
    }
    if (/^[-*]\s+/.test(o)) {
      u || (r.push("<ul>"), u = !0), r.push(`<li>${Iu(o.replace(/^[-*]\s+/, ""))}</li>`);
      continue;
    }
    s(), r.push(`<p>${Iu(o)}</p>`);
  }
  return s(), a && r.push("</code></pre>"), r.join(`
`);
}
function m0({ item: e, loading: t = !1, fontSize: r, imageProxyEnabled: u, onChangeFontSize: a, onItemUpdated: s, onClose: l, onPrev: o, onNext: i, onMutedChanged: m, compactHeader: F = !1, zenMode: v = !1, onToggleZenMode: g }) {
  const [j, B] = b.useState(!1), [x, $] = b.useState(""), [p, d] = b.useState(""), [c, k] = b.useState(!1), [S, w] = b.useState(!1), [_, T] = b.useState(""), [P, H] = b.useState(!1), [C, Q] = b.useState(null), [oe, ce] = b.useState(""), [ue, E] = b.useState(0), [G, D] = b.useState(!1), R = b.useRef(null), O = b.useRef(null), I = b.useRef(null), te = b.useRef(/* @__PURE__ */ new Set()), re = b.useMemo(() => {
    const z = (e?.content_text || e?.summary || "").trim();
    if (!z) return 1;
    const Y = (z.match(/[\u4e00-\u9fff]/g) || []).length, de = (z.replace(/[\u4e00-\u9fff]/g, " ").match(/[A-Za-z0-9]+/g) || []).length;
    return Math.max(1, Math.ceil(Y / 350 + de / 200));
  }, [e?.content_text, e?.summary]);
  b.useEffect(() => {
    $(e?.notes || ""), d((e?.tags || []).join(", ")), Q(null), ce(""), E(0), I.current && (I.current.scrollTop = 0);
  }, [e?.id]);
  const fe = b.useCallback((z) => {
    const Y = z.currentTarget, de = Y.scrollHeight - Y.clientHeight;
    if (de <= 20) {
      E(0);
      return;
    }
    E(Math.max(0, Math.min(100, Math.round(Y.scrollTop / de * 100))));
  }, []);
  b.useEffect(() => {
    if (!e || !e.url || e.full_text_fetched || (e.content_text || "").trim().length >= 260 || te.current.has(e.id) || ["github_trending", "wallstreetcn", "eastmoney", "sina_roll"].includes(e.source_kind) || /\.(pdf|zip|png|jpe?g|mp4)(\?|$)/i.test(e.url)) return;
    te.current.add(e.id);
    let z = !1;
    return B(!0), Z.fetchFulltext(e.id).then((Y) => {
      z || s(Y.item);
    }).catch(() => {
    }).finally(() => {
      z || B(!1);
    }), () => {
      z = !0;
    };
  }, [e?.id, e?.full_text_fetched, e?.url, e?.content_text, e?.source_kind]), b.useEffect(() => {
    if (!e || !u) return;
    let z = !1;
    const Y = R.current, de = Y ? Array.from(Y.querySelectorAll("img[data-proxy-src]")).slice(0, 14) : [], He = new Set(de.map((pe) => pe.getAttribute("data-proxy-src") || ""));
    e.image_url && !He.has(e.image_url) && Z.proxyImage(e.image_url).then((pe) => {
      !z && pe.ok && pe.data_url && ce(pe.data_url);
    }).catch(() => {
    });
    const f = de.filter((pe) => pe.getAttribute("data-loaded") !== "1");
    let V = 0;
    const le = async () => {
      for (; !z && V < f.length; ) {
        const pe = f[V++], ye = pe.getAttribute("data-proxy-src");
        if (ye) {
          pe.setAttribute("data-loaded", "1");
          try {
            const yr = await Z.proxyImage(ye);
            !z && yr.ok && yr.data_url ? pe.src = yr.data_url : pe.style.display = "none";
          } catch {
            pe.style.display = "none";
          }
        }
      }
    };
    return Promise.all([le(), le(), le()]), () => {
      z = !0;
    };
  }, [e?.id, e?.content_html, e?.image_url, u]);
  const se = async () => {
    if (!(!e || j)) {
      B(!0);
      try {
        const z = await Z.fetchFulltext(e.id);
        s(z.item), M("正文提取完成并已写入本地全文索引", "success");
      } catch (z) {
        M(z instanceof Error ? z.message : "抓取全文失败", "error");
      } finally {
        B(!1);
      }
    }
  }, ge = async (z, Y) => {
    if (e) try {
      const de = await Z.markItem(e.id, z);
      s(de.item), Y && M(Y, "success");
    } catch (de) {
      M(de instanceof Error ? de.message : "更新失败", "error");
    }
  }, Ae = async () => {
    if (e) {
      H(!0);
      try {
        const z = p.split(/[,，]/).map((de) => de.trim()).filter(Boolean), Y = await Z.markItem(e.id, { notes: x, tags: z });
        s(Y.item), M("个人批注与标签已保存", "success"), k(!1);
      } catch (z) {
        M(z instanceof Error ? z.message : "保存失败", "error");
      } finally {
        H(!1);
      }
    }
  }, Oe = () => {
    if (!e) return "";
    const z = (e.content_text || e.summary || "").slice(0, 3600);
    return [`【资讯来源】${e.source_name} (${Qt(e.source_category)})`, `【标题】${e.title}`, `【链接】${e.url}`, `【本地条目 ID】${e.id}`, e.matched_radars?.length ? `【命中情报雷达】${e.matched_radars.map((Y) => `${Y.name}(${Y.score})`).join("、")}` : "", `【内容摘录】
${z}`].filter(Boolean).join(`
`);
  }, Ee = (z) => {
    if (!e) return;
    const Y = Oe(), de = { tldr: `请为以下资讯做高信噪比情报提炼（1. 三句话核心事实 2. 关键数据/细节 3. 为什么重要与后续关注点）：

${Y}`, translate: `请将以下资讯核心内容精准翻译并整理为流畅的中文技术/商业导读（保留关键专有名词英文原文）：

${Y}`, workspace: `请结合我当前活跃工作区的项目背景与技术栈，分析下面这条情报对我们是否有启发、机会或风险，并给出具体可执行建议：

${Y}`, deep: `请针对下面这条情报做深度交叉核验与背景调研（必要时通过 news-studio 读取关联报道或检索历史库），梳理事件来龙去脉、技术/商业本质及各方观点：

${Y}`, ops_check: `我刚在情报资讯台发现一条安全/运维预警，请先阅读 ops-studio 的 SKILL.md，调用 \`ops_list_assets\` 检查我纳管的主机/数据库/容器是否涉及以下漏洞或风险组件，并给出只读排查命令与缓解建议：

${Y}`, pm_task: `我刚在情报资讯台看到一条重要产品/技术情报，请结合 astmora-studio 的 SKILL.md（先 \`studio_list_projects\` 确认目标项目），把这条情报提炼为一份可落地的调研需求或行动项建议供我确认入库：

${Y}`, geo_impact: `请从宏观经济、地缘政治与供应链/市场资产联动视角，深度推演下面这条大事件对全球股市、债券、黄金原油、汇率及科技产业链的短中长期影响：

${Y}`, arxiv_paper: `请将这篇 arXiv 学术论文做专家级结构化速读：
1. 核心痛点与研究问题
2. 方法论创新与架构亮点
3. 关键实验指标与局限性
4. 工程落地 / 开源复现价值评估：

${Y}`, github_repo: `请对这个开源 GitHub 项目做技术架构与工程实用价值评估：
1. 解决了什么真实痛点、与主流替代方案差异
2. 技术栈、性能/协议/安全架构亮点
3. 是否值得引入我们当前工作区或作为参考：

${Y}` };
    Ge(de[z], "已发送给 Astmora 智能体");
  }, _e = e?.url ? /arxiv\.org\/abs\/([0-9]+\.[0-9]+(?:v\d+)?)/i.exec(e.url) : null, Se = e?.url ? /^https?:\/\/github\.com\/([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+)(?:\/|$)/i.exec(e.url) : null, be = Se && !["topics", "trending", "explore", "orgs", "settings"].includes(Se[1].toLowerCase()) ? { owner: Se[1], repo: Se[2].replace(/\.git$/i, "") } : null, A = async () => {
    if (!(!be || G)) {
      D(!0);
      try {
        const z = `https://github.com/${be.owner}/${be.repo}/releases.atom`;
        await Z.upsertSource({ name: `${be.owner}/${be.repo} Releases`, kind: "rss", url: z, category: "dev", enabled: !0, fetch_now: !0 }), M(`已一键订阅 ${be.owner}/${be.repo} 版本更新`, "success");
      } catch (z) {
        M(z instanceof Error ? z.message : "订阅仓库失败", "error");
      } finally {
        D(!1);
      }
    }
  }, h = async () => {
    const z = _.trim();
    if (z) try {
      await Z.muteTerm(z, !1), T(""), w(!1), m?.(), M(`已静音关键词「${z}」，后续信息流自动过滤`, "success");
    } catch (Y) {
      M(Y instanceof Error ? Y.message : "静音失败", "error");
    }
  }, K = (z) => {
    const Y = z.target?.closest?.("a");
    if (!Y) return;
    const de = Y.getAttribute("data-external-href") || Y.getAttribute("href") || "";
    de && /^https?:\/\//i.test(de) && (z.preventDefault(), tn(de));
  }, ee = () => {
    const z = window.getSelection(), Y = z ? z.toString().trim() : "";
    if (!Y || Y.length < 6 || !O.current) {
      Q(null);
      return;
    }
    try {
      const de = z.getRangeAt(0).getBoundingClientRect(), He = O.current.getBoundingClientRect();
      Q({ text: Y.slice(0, 1500), x: Math.max(12, Math.min(He.width - 310, de.left - He.left + de.width / 2 - 140)), y: Math.max(12, de.top - He.top - 44) });
    } catch {
      Q(null);
    }
  }, J = async (z) => {
    if (e) try {
      await Z.saveSnippet({ item_id: e.id, quote: z });
      const Y = await Z.getItem(e.id);
      s(Y.item), Q(null), M("已存入精华摘录库并自动收藏该文章", "success");
    } catch (Y) {
      M(Y instanceof Error ? Y.message : "保存摘录失败", "error");
    }
  };
  if (t) return n.jsxs("div", { className: "flex h-full items-center justify-center text-muted-foreground", children: [n.jsx(Pe, { className: "mr-2 h-4 w-4 animate-spin" }), n.jsx("span", { className: "text-sm", children: "正在加载文章…" })] });
  if (!e) return n.jsxs("div", { className: "flex h-full flex-col items-center justify-center gap-3 px-6 text-center text-muted-foreground", children: [n.jsx(xo, { className: "h-10 w-10 opacity-30" }), n.jsx("div", { className: "text-sm font-medium text-foreground", children: "选择一条资讯开始沉浸阅读" }), n.jsxs("div", { className: "max-w-sm text-xs leading-relaxed", children: ["支持键盘快捷键：", n.jsx("kbd", { className: "rounded border px-1 py-0.5 font-mono", children: "j/k" }), " 上下切换、", n.jsx("kbd", { className: "rounded border px-1 py-0.5 font-mono", children: "s" }), " 收藏、", n.jsx("kbd", { className: "rounded border px-1 py-0.5 font-mono", children: "f" }), " 拉取全文、", n.jsx("kbd", { className: "rounded border px-1 py-0.5 font-mono", children: "o" }), " 打开原文、", n.jsx("kbd", { className: "rounded border px-1 py-0.5 font-mono", children: "/" }), " 全文检索。"] })] });
  const ut = e.content_html && e.content_html.trim().length > 0 ? e.content_html : `<p>${(e.summary || "暂无正文摘要，点击上方「拉取全文」自动提取网页正文。").replace(/</g, "&lt;")}</p>`;
  return n.jsxs("div", { ref: O, className: "relative flex h-full flex-col bg-background", children: [n.jsxs("div", { className: `flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-chrome/60 px-4 ${F ? "py-2" : "py-2.5"}`, children: [n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsxs("button", { type: "button", onClick: () => void ge({ is_starred: !e.is_starred }, e.is_starred ? "已取消收藏" : "已加入收藏"), className: `inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs transition ${e.is_starred ? "border-amber-500/50 bg-amber-500/15 text-amber-600 dark:text-amber-400" : "bg-card hover:bg-accent"}`, title: "收藏 / 稍后阅读 (快捷键 s)", children: [n.jsx(_r, { className: `h-3.5 w-3.5 ${e.is_starred ? "fill-current" : ""}` }), n.jsx("span", { children: e.is_starred ? "已收藏" : "收藏" })] }), n.jsxs("button", { type: "button", onClick: () => void ge({ is_read: !e.is_read }), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-xs hover:bg-accent", title: "切换已读/未读 (快捷键 m)", children: [n.jsx(po, { className: "h-3.5 w-3.5" }), n.jsx("span", { children: e.is_read ? "标为未读" : "标为已读" })] }), n.jsxs("button", { type: "button", onClick: () => void se(), disabled: j || !e.url, className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-xs hover:bg-accent disabled:opacity-50", title: "通过 Readability 提取完整正文并写入本地全文搜索 (快捷键 f)", children: [j ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(ja, { className: "h-3.5 w-3.5" }), n.jsx("span", { children: e.full_text_fetched ? "重抓全文" : "拉取全文" })] }), n.jsxs("button", { type: "button", onClick: () => k((z) => !z), className: `inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs ${c || e.notes ? "border-primary/40 bg-primary/10 text-primary" : "bg-card hover:bg-accent"}`, title: "添加个人批注与自定义标签", children: [n.jsx(g1, { className: "h-3.5 w-3.5" }), n.jsx("span", { children: "批注/标签" })] }), n.jsx("button", { type: "button", onClick: () => w((z) => !z), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground", title: "少看此类：一键静音关键词", children: n.jsx(Fl, { className: "h-3.5 w-3.5" }) }), n.jsx("button", { type: "button", onClick: () => void ge({ is_archived: !e.is_archived }, e.is_archived ? "已移出归档" : "已归档"), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-xs hover:bg-accent", title: "归档", children: n.jsx(e0, { className: "h-3.5 w-3.5" }) })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [(o || i) && n.jsxs("div", { className: "flex items-center rounded-md border bg-card", children: [n.jsx("button", { type: "button", disabled: !o, onClick: o, className: "rounded-l-md p-1 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-35", title: "上一篇", children: n.jsx(gl, { className: "h-3.5 w-3.5" }) }), n.jsx("button", { type: "button", disabled: !i, onClick: i, className: "rounded-r-md border-l p-1 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-35", title: "下一篇", children: n.jsx(bl, { className: "h-3.5 w-3.5" }) })] }), a && n.jsx("div", { className: "flex items-center rounded-md border bg-card text-[11px]", children: [14, 15, 17].map((z, Y) => n.jsx("button", { type: "button", onClick: () => a(z), className: `px-1.5 py-1 ${r === z ? "bg-primary text-primary-foreground" : "hover:bg-accent"} ${Y === 0 ? "rounded-l-md" : Y === 2 ? "rounded-r-md" : ""}`, children: Y === 0 ? "小" : Y === 1 ? "中" : "大" }, z)) }), typeof e.extra?.discussion_url == "string" && e.extra.discussion_url && n.jsxs("button", { type: "button", onClick: () => void tn(String(e.extra.discussion_url)), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-xs hover:bg-accent", title: "打开 Hacker News 原始社区讨论区", children: [n.jsx(s1, { className: "h-3.5 w-3.5 text-orange-500" }), n.jsxs("span", { children: ["讨论 (", Number(e.extra.comments || 0), ")"] })] }), e.url && n.jsxs("button", { type: "button", onClick: () => void tn(e.url), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2.5 py-1 text-xs font-medium hover:bg-accent", title: "在系统浏览器中打开原文 (快捷键 o)", children: [n.jsx(Mi, { className: "h-3.5 w-3.5" }), n.jsx("span", { children: "打开原文" })] }), g && n.jsxs("button", { type: "button", onClick: g, className: `inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs transition ${v ? "border-primary/40 bg-primary/15 text-primary" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, title: v ? "退出专注阅读模式 (快捷键 z)" : "进入专注全宽阅读模式 (快捷键 z)", children: [v ? n.jsx(u0, { className: "h-3.5 w-3.5" }) : n.jsx(a1, { className: "h-3.5 w-3.5" }), n.jsx("span", { className: "hidden sm:inline", children: v ? "退出专注" : "专注" })] }), l && n.jsx("button", { type: "button", onClick: l, className: "rounded-md border bg-card p-1 text-muted-foreground hover:bg-accent hover:text-foreground", children: n.jsx(pr, { className: "h-4 w-4" }) })] })] }), n.jsxs("div", { className: "flex shrink-0 flex-wrap items-center gap-1.5 border-b bg-primary/5 px-4 py-1.5", children: [n.jsxs("span", { className: "inline-flex items-center gap-1 text-[11px] font-medium text-primary", children: [n.jsx(Ze, { className: "h-3.5 w-3.5" }), "AI 情报助手:"] }), n.jsx("button", { type: "button", onClick: () => Ee("tldr"), className: "rounded-md border border-primary/25 bg-card px-2 py-0.5 text-[11px] hover:bg-primary hover:text-primary-foreground", children: "3 句话省流" }), n.jsxs("button", { type: "button", onClick: () => Ee("translate"), className: "inline-flex items-center gap-1 rounded-md border border-primary/25 bg-card px-2 py-0.5 text-[11px] hover:bg-primary hover:text-primary-foreground", children: [n.jsx(vl, { className: "h-3 w-3" }), "中文导读精译"] }), n.jsx("button", { type: "button", onClick: () => Ee("workspace"), className: "rounded-md border border-primary/25 bg-card px-2 py-0.5 text-[11px] hover:bg-primary hover:text-primary-foreground", children: "结合工作区分析" }), n.jsx("button", { type: "button", onClick: () => Ee("deep"), className: "rounded-md border border-primary/25 bg-card px-2 py-0.5 text-[11px] hover:bg-primary hover:text-primary-foreground", children: "深度交叉调研" }), (e.source_category === "security" || /CVE-|漏洞|RCE|安全|攻击/i.test(e.title)) && n.jsxs("button", { type: "button", onClick: () => Ee("ops_check"), className: "inline-flex items-center gap-1 rounded-md border border-rose-500/35 bg-rose-500/10 px-2 py-0.5 text-[11px] font-medium text-rose-600 hover:bg-rose-500 hover:text-white dark:text-rose-400", children: [n.jsx(m1, { className: "h-3 w-3" }), "联动运维台排查"] }), (e.source_category === "world" || e.source_category === "finance") && n.jsxs("button", { type: "button", onClick: () => Ee("geo_impact"), className: "inline-flex items-center gap-1 rounded-md border border-amber-500/35 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium text-amber-700 hover:bg-amber-500 hover:text-white dark:text-amber-300", children: [n.jsx(fo, { className: "h-3 w-3" }), "推演市场连锁影响"] }), (e.source_category === "ai" || e.source_category === "dev" || e.source_category === "tech") && n.jsxs("button", { type: "button", onClick: () => Ee("pm_task"), className: "inline-flex items-center gap-1 rounded-md border border-violet-500/35 bg-violet-500/10 px-2 py-0.5 text-[11px] font-medium text-violet-600 hover:bg-violet-500 hover:text-white dark:text-violet-400", children: [n.jsx(Jp, { className: "h-3 w-3" }), "转产研台调研"] }), _e && n.jsxs(n.Fragment, { children: [n.jsxs("button", { type: "button", onClick: () => Ee("arxiv_paper"), className: "inline-flex items-center gap-1 rounded-md border border-sky-500/35 bg-sky-500/10 px-2 py-0.5 text-[11px] font-medium text-sky-600 hover:bg-sky-500 hover:text-white dark:text-sky-400", children: [n.jsx(r1, { className: "h-3 w-3" }), "论文结构化速读"] }), n.jsxs("button", { type: "button", onClick: () => void tn(`https://arxiv.org/pdf/${_e[1]}.pdf`), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-0.5 text-[11px] hover:bg-accent", children: [n.jsx(Mi, { className: "h-3 w-3" }), "直达 PDF"] })] }), be && n.jsxs(n.Fragment, { children: [n.jsxs("button", { type: "button", onClick: () => Ee("github_repo"), className: "inline-flex items-center gap-1 rounded-md border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium text-emerald-700 hover:bg-emerald-500 hover:text-white dark:text-emerald-300", children: [n.jsx(e1, { className: "h-3 w-3" }), "AI 源码评估"] }), n.jsxs("button", { type: "button", disabled: G, onClick: () => void A(), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-0.5 text-[11px] hover:bg-accent disabled:opacity-50", title: `一键订阅 ${be.owner}/${be.repo} 官方 Releases Atom`, children: [n.jsx(gn, { className: "h-3 w-3 text-primary" }), "订阅 Releases"] })] }), n.jsx("span", { className: "ml-auto hidden text-[11px] text-muted-foreground xl:inline", children: "提示：正文中划选任意段落可即问 AI 或摘录" })] }), S && n.jsxs("div", { className: "flex shrink-0 items-center gap-2 border-b bg-card px-4 py-2 text-xs", children: [n.jsx(Fl, { className: "h-3.5 w-3.5 shrink-0 text-muted-foreground" }), n.jsx("span", { className: "shrink-0 text-muted-foreground", children: "少看此类：" }), n.jsx("input", { type: "text", value: _, onChange: (z) => T(z.target.value), onKeyDown: (z) => z.key === "Enter" && void h(), placeholder: "输入想永久静音的关键词（如 广告 / 某公司名 / 某话题）...", className: "flex-1 rounded-md border bg-background px-2.5 py-1 text-xs focus:outline-none focus:ring-1 focus:ring-primary" }), n.jsx("button", { type: "button", onClick: () => void h(), className: "rounded-md bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground hover:opacity-90", children: "屏蔽该词" }), n.jsx("button", { type: "button", onClick: () => w(!1), className: "rounded-md border px-2 py-1 text-xs hover:bg-accent", children: "取消" })] }), c && n.jsxs("div", { className: "shrink-0 space-y-2 border-b bg-card px-4 py-3", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx("label", { className: "w-14 text-xs text-muted-foreground", children: "标签" }), n.jsx("input", { type: "text", value: p, onChange: (z) => d(z.target.value), placeholder: "逗号分隔，例如：AI, 竞品, 架构参考", className: "flex-1 rounded-md border bg-background px-2.5 py-1 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] }), n.jsxs("div", { className: "flex items-start gap-2", children: [n.jsx("label", { className: "mt-1 w-14 text-xs text-muted-foreground", children: "批注" }), n.jsx("textarea", { value: x, onChange: (z) => $(z.target.value), rows: 2, placeholder: "记录你的判断、待办或引用备忘（支持本地全文检索）...", className: "flex-1 rounded-md border bg-background px-2.5 py-1.5 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] }), n.jsxs("div", { className: "flex justify-end gap-2", children: [n.jsx("button", { type: "button", onClick: () => k(!1), className: "rounded-md border px-2.5 py-1 text-xs hover:bg-accent", children: "取消" }), n.jsx("button", { type: "button", disabled: P, onClick: () => void Ae(), className: "rounded-md bg-primary px-3 py-1 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: P ? "保存中..." : "保存批注" })] })] }), C && n.jsxs("div", { style: { left: C.x, top: C.y }, className: "absolute z-30 flex items-center gap-1 rounded-lg border bg-card/95 p-1 shadow-lg backdrop-blur", children: [n.jsxs("button", { type: "button", onClick: () => {
    Xu(C.text), M("已复制选中片段", "success"), Q(null);
  }, className: "inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] hover:bg-accent", children: [n.jsx(yl, { className: "h-3 w-3" }), "复制"] }), n.jsxs("button", { type: "button", onClick: () => {
    Ge(`我在阅读《${e.title}》（${e.source_name} · ${e.url}）时选中了以下片段，请帮我深入解读其含义、背景与影响：

> ${C.text}`), Q(null);
  }, className: "inline-flex items-center gap-1 rounded bg-primary/15 px-2 py-1 text-[11px] font-medium text-primary hover:bg-primary hover:text-primary-foreground", children: [n.jsx(Ze, { className: "h-3 w-3" }), "AI 解读"] }), n.jsxs("button", { type: "button", onClick: () => {
    Ge(`请帮我对以下资讯片段做事实核查与多视角求证（出处：《${e.title}》 ${e.url}）：

> ${C.text}`), Q(null);
  }, className: "inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] hover:bg-accent", children: [n.jsx(f1, { className: "h-3 w-3" }), "求证"] }), n.jsxs("button", { type: "button", onClick: () => void J(C.text), className: "inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] text-amber-600 hover:bg-amber-500/15 dark:text-amber-400", children: [n.jsx(n0, { className: "h-3 w-3" }), "摘录"] })] }), n.jsx("div", { className: "h-[2px] w-full shrink-0 bg-muted/40", children: n.jsx("div", { className: "h-full bg-primary transition-[width] duration-150", style: { width: `${ue}%` } }) }), n.jsx("div", { ref: I, onScroll: fe, className: "flex-1 overflow-y-auto px-6 py-5", onMouseUp: ee, children: n.jsxs("article", { className: "mx-auto max-w-3xl", children: [n.jsxs("div", { className: "mb-2.5 flex flex-wrap items-center gap-2 text-xs text-muted-foreground", children: [n.jsx("span", { className: "inline-flex items-center rounded px-1.5 py-0.5 text-[11px] font-medium text-white", style: { backgroundColor: Wt(e.source_category) }, children: Qt(e.source_category) }), n.jsx("span", { className: "font-medium text-foreground", children: e.source_name }), e.source_tier && n.jsx("span", { className: "rounded bg-muted px-1.5 py-0.5 text-[10px] font-semibold text-muted-foreground", children: e.source_tier === 1 ? "T1 官方/机构" : e.source_tier === 3 ? "T3 社区" : "T2 主流媒体" }), e.author && n.jsxs("span", { children: ["· ", e.author] }), n.jsxs("span", { title: ou(e.published_at), children: ["· ", rt(e.published_at)] }), n.jsxs("span", { className: "inline-flex items-center gap-0.5 text-muted-foreground", title: "预估阅读时长", children: ["· ", n.jsx(Ra, { className: "h-3 w-3" }), " 约 ", re, " 分钟"] }), e.signal_score > 0 && n.jsxs("span", { className: "inline-flex items-center gap-1 rounded-full bg-amber-500/15 px-2 py-0.5 text-[11px] font-semibold text-amber-600 dark:text-amber-400", children: ["信号分 ", e.signal_score] }), e.full_text_fetched && n.jsx("span", { className: "rounded bg-primary/10 px-1.5 py-0.5 text-[10px] text-primary", children: "全文已缓存" })] }), n.jsx("h1", { className: "mb-2 text-xl font-bold leading-snug tracking-tight text-foreground", children: e.title }), e.title_zh && n.jsx("div", { className: "mb-3 text-sm font-medium text-primary/90", children: e.title_zh }), (e.matched_radars?.length > 0 || e.tags?.length > 0) && n.jsxs("div", { className: "mb-4 flex flex-wrap items-center gap-1.5", children: [e.matched_radars?.map((z) => n.jsxs("span", { className: "inline-flex items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-700 dark:text-amber-300", children: ["雷达命中: ", z.name, " (", z.hits.slice(0, 3).join(", "), ")"] }, z.id)), e.tags?.map((z) => n.jsxs("span", { className: "rounded-md bg-muted px-2 py-0.5 text-[11px] text-muted-foreground", children: ["#", z] }, z))] }), e.notes && n.jsxs("div", { className: "mb-4 rounded-lg border border-primary/30 bg-primary/5 p-3 text-xs", children: [n.jsxs("div", { className: "mb-1 flex items-center gap-1 font-medium text-primary", children: [n.jsx(l1, { className: "h-3.5 w-3.5" }), "我的批注"] }), n.jsx("div", { className: "whitespace-pre-wrap text-foreground/90", children: e.notes })] }), oe && n.jsx("div", { className: "mb-4 overflow-hidden rounded-lg border bg-muted/30", children: n.jsx("img", { src: oe, alt: e.title, className: "max-h-72 w-full object-cover" }) }), n.jsx("div", { ref: R, style: { fontSize: `${r}px` }, className: "signal-prose text-foreground/95", onClick: K, dangerouslySetInnerHTML: { __html: ut } }), !e.full_text_fetched && e.url && (e.content_text?.length || 0) < 500 && n.jsxs("div", { className: "mt-6 flex items-center justify-between rounded-lg border border-dashed bg-muted/40 px-4 py-3 text-xs", children: [n.jsx("span", { className: "text-muted-foreground", children: "当前条目仅包含简短摘要，可一键拉取去噪全文以便离线阅读、划词与全文搜索。" }), n.jsxs("button", { type: "button", disabled: j, onClick: () => void se(), className: "ml-3 inline-flex shrink-0 items-center gap-1 rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90", children: [j ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(Dt, { className: "h-3.5 w-3.5" }), "立即拉取全文"] })] }), e.snippets && e.snippets.length > 0 && n.jsxs("div", { className: "mt-6 border-t pt-4", children: [n.jsxs("div", { className: "mb-2 flex items-center gap-1.5 text-xs font-semibold text-foreground", children: [n.jsx(t0, { className: "h-3.5 w-3.5 text-amber-500" }), "本文摘录 (", e.snippets.length, ")"] }), n.jsx("div", { className: "space-y-2", children: e.snippets.map((z) => n.jsxs("div", { className: "rounded-lg border border-amber-500/25 bg-amber-500/5 p-3 text-xs", children: [n.jsxs("p", { className: "leading-relaxed text-foreground/90", children: ["“", z.quote, "”"] }), z.note && n.jsxs("p", { className: "mt-1 text-muted-foreground", children: ["批注：", z.note] })] }, z.id)) })] })] }) })] });
}
function k1({ mode: e, categories: t, onOpenArticle: r, onStatsChanged: u }) {
  const [a, s] = b.useState([]), [l, o] = b.useState(""), [i, m] = b.useState(!1), [F, v] = b.useState(!1), [g, j] = b.useState(24), [B, x] = b.useState(""), [$, p] = b.useState([]), [d, c] = b.useState([]), [k, S] = b.useState(!1), [w, _] = b.useState("starred"), [T, P] = b.useState(""), [H, C] = b.useState("idle"), [Q, oe] = b.useState(1.15), [ce, ue] = b.useState(!1), [E, G] = b.useState(""), [D, R] = b.useState(!1), O = b.useCallback(() => {
    try {
      window.speechSynthesis?.cancel();
    } catch {
    }
    C("idle");
  }, []);
  b.useEffect(() => {
    O(), ue(!1), G("");
  }, [O, l, e]);
  const I = async (A) => {
    if (ce) {
      ue(!1);
      return;
    }
    R(!0);
    try {
      const h = await Z.podcastScript({ brief_id: A.id });
      G(h.script), ue(!0);
    } catch (h) {
      M(h instanceof Error ? h.message : "生成口语播客稿失败", "error");
    } finally {
      R(!1);
    }
  }, te = async (A) => {
    if (typeof window > "u" || !("speechSynthesis" in window)) {
      M("当前运行环境暂不支持系统语音播报", "warning");
      return;
    }
    if (H === "playing") {
      window.speechSynthesis.pause(), C("paused");
      return;
    }
    if (H === "paused") {
      window.speechSynthesis.resume(), C("playing");
      return;
    }
    window.speechSynthesis.cancel();
    let h = E;
    if (!h) try {
      const J = await Z.podcastScript({ brief_id: A.id });
      h = J.script, G(J.script);
    } catch {
      h = `${A.title}。${A.summary_md.replace(/\[([^\]]+)\]\([^)]+\)/g, "$1").replace(/[#>*_`~|-]+/g, " ").replace(/https?:\/\/\S+/g, "").replace(/\s+/g, " ").trim()}`;
    }
    const K = h.slice(0, 6e3).trim();
    if (!K) return;
    const ee = new SpeechSynthesisUtterance(K);
    ee.lang = /[\u4e00-\u9fff]/.test(K) ? "zh-CN" : "en-US", ee.rate = Q, ee.onend = () => C("idle"), ee.onerror = () => C("idle"), window.speechSynthesis.speak(ee), C("playing");
  }, re = b.useCallback(async () => {
    m(!0);
    try {
      const A = await Z.listBriefs();
      s(A.briefs), A.briefs.length > 0 && !l && o(A.briefs[0].id);
    } catch (A) {
      M(A instanceof Error ? A.message : "加载简报失败", "error");
    } finally {
      m(!1);
    }
  }, [l]), fe = b.useCallback(async () => {
    S(!0);
    try {
      const [A, h] = await Promise.all([Z.listItems({ view: "starred", tag: T, limit: 120 }), Z.listSnippets()]);
      p(A.items), c(h.snippets);
    } catch (A) {
      M(A instanceof Error ? A.message : "加载收藏摘录失败", "error");
    } finally {
      S(!1);
    }
  }, [T]);
  b.useEffect(() => {
    e === "briefs" ? re() : fe();
  }, [e, re, fe]);
  const se = a.find((A) => A.id === l) || a[0] || null, ge = async () => {
    v(!0);
    try {
      const A = await Z.generateBrief({ hours: g, category: B });
      await re(), o(A.brief.id), u(), M(`简报已生成（扫描 ${A.scanned_items} 条，共振事件 ${A.clusters_count} 起）`, "success");
    } catch (A) {
      M(A instanceof Error ? A.message : "生成简报失败", "error");
    } finally {
      v(!1);
    }
  }, Ae = () => {
    const A = B ? `，聚焦「${Qt(B)}」领域` : "";
    Ge(`请阅读 news-studio 的 SKILL.md，依次调用 \`news_overview\` 与 \`news_list_items\`（hours: ${g}${B ? `, category: "${B}"` : ""}），为我深度撰写一份专业情报简报${A}：
1. 顶部给出 3~5 条「今日最值得记住的一句话结论」
2. 深度拆解跨源共振热点与高信号雷达预警（附上原始链接）
3. 给出对我研发/技术/业务决策的行动建议
完成后请调用 \`news_save_brief\` 持久化到情报台简报中心！`, "已派发 Astmora Agent 撰写深度简报");
  }, Oe = async (A) => {
    try {
      await Z.deleteBrief(A);
      const h = a.filter((K) => K.id !== A);
      s(h), o(h[0]?.id || ""), u(), M("简报已删除", "success");
    } catch (h) {
      M(h instanceof Error ? h.message : "删除失败", "error");
    }
  }, Ee = async (A) => {
    try {
      await Z.deleteSnippet(A), c((h) => h.filter((K) => K.id !== A)), u(), M("摘录已删除", "success");
    } catch (h) {
      M(h instanceof Error ? h.message : "删除失败", "error");
    }
  }, _e = () => {
    const A = d.slice(0, 12).map((K, ee) => `${ee + 1}. 【${K.source_name || "摘录"}】${K.item_title}
> ${K.quote}${K.note ? `
批注：${K.note}` : ""}`).join(`

`), h = $.slice(0, 10).map((K, ee) => `${ee + 1}. [${K.source_name}] ${K.title} (${K.url})${K.notes ? ` — 我的批注：${K.notes}` : ""}`).join(`
`);
    Ge(`请将我最近在情报资讯台沉淀的收藏与划词摘录，整合提炼成一份结构化《个人知识洞察与研究备忘》（提炼共性趋势、观点碰撞与可落地建议）：

### 精华摘录
${A || "（暂无）"}

### 收藏文章
${h || "（暂无）"}`, "已将收藏与摘录发给 AI 综合提炼");
  }, Se = (A) => {
    const h = A.target?.closest?.("a");
    if (!h) return;
    const K = h.getAttribute("data-external-href") || h.getAttribute("href") || "";
    K && /^https?:\/\//i.test(K) && (A.preventDefault(), tn(K));
  };
  if (e === "briefs") return n.jsxs("div", { className: "flex h-full overflow-hidden", children: [n.jsxs("aside", { className: "flex w-64 shrink-0 flex-col border-r bg-sidebar/60 lg:w-80", children: [n.jsxs("div", { className: "space-y-2.5 border-b bg-chrome/50 p-3", children: [n.jsxs("div", { className: "flex items-center justify-between", children: [n.jsxs("span", { className: "flex items-center gap-1.5 text-xs font-semibold", children: [n.jsx(Ze, { className: "h-4 w-4 text-primary" }), "AI 情报简报中心"] }), n.jsxs("span", { className: "text-[11px] text-muted-foreground", children: [a.length, " 份"] })] }), n.jsxs("div", { className: "grid grid-cols-2 gap-2 text-xs", children: [n.jsxs("select", { value: g, onChange: (A) => j(Number(A.target.value)), className: "rounded-md border bg-card px-2 py-1 text-xs", children: [n.jsx("option", { value: 12, children: "近 12 小时" }), n.jsx("option", { value: 24, children: "近 24 小时" }), n.jsx("option", { value: 48, children: "近 48 小时" }), n.jsx("option", { value: 168, children: "近 7 天周报" })] }), n.jsxs("select", { value: B, onChange: (A) => x(A.target.value), className: "rounded-md border bg-card px-2 py-1 text-xs", children: [n.jsx("option", { value: "", children: "全领域综合" }), t.map((A) => n.jsx("option", { value: A.id, children: A.label }, A.id))] })] }), n.jsxs("div", { className: "grid grid-cols-2 gap-1.5", children: [n.jsxs("button", { type: "button", disabled: F, onClick: () => void ge(), className: "inline-flex items-center justify-center gap-1 rounded-md border bg-card px-2 py-1.5 text-[11px] font-medium hover:bg-accent disabled:opacity-50", children: [F ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(wl, { className: "h-3.5 w-3.5 text-amber-500" }), "离线秒出简报"] }), n.jsxs("button", { type: "button", onClick: Ae, className: "inline-flex items-center justify-center gap-1 rounded-md bg-primary px-2 py-1.5 text-[11px] font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Yp, { className: "h-3.5 w-3.5" }), "AI 深度撰写"] })] })] }), n.jsx("div", { className: "flex-1 space-y-1.5 overflow-y-auto p-2.5", children: i && a.length === 0 ? n.jsx("div", { className: "py-10 text-center text-xs text-muted-foreground", children: "加载简报中..." }) : a.length === 0 ? n.jsx("div", { className: "rounded-lg border border-dashed p-5 text-center text-xs text-muted-foreground", children: "暂无历史简报。点击上方「离线秒出简报」或「AI 深度撰写」立刻生成第一份每日情报！" }) : a.map((A) => {
    const h = se?.id === A.id;
    return n.jsxs("button", { type: "button", onClick: () => o(A.id), className: `block w-full rounded-lg border p-2.5 text-left transition ${h ? "border-primary bg-primary/10" : "bg-card hover:border-primary/40"}`, children: [n.jsxs("div", { className: "flex items-center justify-between gap-1.5", children: [n.jsx("span", { className: "truncate text-xs font-semibold text-foreground", children: A.title }), n.jsx("span", { className: `shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium ${A.actor === "agent" ? "bg-violet-500/15 text-violet-600 dark:text-violet-400" : "bg-muted text-muted-foreground"}`, children: A.actor === "agent" ? "AI 撰稿" : "本地引擎" })] }), n.jsxs("div", { className: "mt-1 flex items-center justify-between text-[10px] text-muted-foreground", children: [n.jsx("span", { children: A.period_label || A.brief_type }), n.jsx("span", { children: rt(A.created_at) })] })] }, A.id);
  }) })] }), n.jsx("main", { className: "flex min-w-0 flex-1 flex-col bg-background", children: se ? n.jsxs(n.Fragment, { children: [n.jsxs("div", { className: "flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-chrome/50 px-5 py-2.5", children: [n.jsxs("div", { className: "min-w-0", children: [n.jsx("div", { className: "truncate text-sm font-semibold", children: se.title }), n.jsxs("div", { className: "text-[11px] text-muted-foreground", children: ["生成于 ", ou(se.created_at), " · 来源：", se.actor === "agent" ? "Astmora AI Agent" : "本地结构化简报引擎"] })] }), n.jsxs("div", { className: "flex flex-wrap items-center gap-1.5", children: [n.jsxs("div", { className: "inline-flex items-center rounded-md border bg-card", children: [n.jsxs("button", { type: "button", onClick: () => void te(se), className: `inline-flex items-center gap-1 rounded-l-md px-2.5 py-1 text-xs font-medium transition ${H === "playing" ? "bg-amber-500/15 text-amber-600 dark:text-amber-400" : "hover:bg-accent"}`, title: "以自然口语电台播客稿朗读每日早报", children: [H === "playing" ? n.jsx(o1, { className: "h-3.5 w-3.5" }) : H === "paused" ? n.jsx(i1, { className: "h-3.5 w-3.5" }) : n.jsx(b1, { className: "h-3.5 w-3.5 text-primary" }), n.jsx("span", { children: H === "playing" ? "暂停播报" : H === "paused" ? "继续听" : "听早报" })] }), H !== "idle" && n.jsx("button", { type: "button", onClick: O, className: "border-l px-1.5 py-1 text-muted-foreground hover:text-destructive", title: "停止语音播报", children: n.jsx(h1, { className: "h-3 w-3" }) }), n.jsxs("button", { type: "button", onClick: () => {
    oe(Q === 1 ? 1.15 : Q === 1.15 ? 1.35 : 1);
  }, className: "rounded-r-md border-l px-1.5 py-1 font-mono text-[10.5px] text-muted-foreground hover:bg-accent", title: "切换语速", children: [Q, "x"] })] }), n.jsxs("button", { type: "button", disabled: D, onClick: () => void I(se), className: `inline-flex items-center gap-1 rounded-md border px-2.5 py-1 text-xs font-medium transition ${ce ? "border-primary/40 bg-primary/15 text-primary" : "bg-card hover:bg-accent"}`, title: "将 Markdown 简报转为自然口语化的 3 分钟私人情报电台播报稿", children: [D ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(Na, { className: "h-3.5 w-3.5" }), n.jsx("span", { children: ce ? "返回图文" : "口语播客稿" })] }), n.jsxs("button", { type: "button", onClick: () => {
    Ge(`请帮我把下面这份本地情报简报润色升级为更精炼、有观点洞察的高管/技术负责人双语早报，并调用 \`news_save_brief\` 更新或新建一份 AI 精编简报：

${se.summary_md.slice(0, 6e3)}`, "已发送给 AI 进行深度润色");
  }, className: "inline-flex items-center gap-1 rounded-md bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ze, { className: "h-3.5 w-3.5" }), "AI 深度润色"] }), n.jsxs("button", { type: "button", onClick: () => {
    Xu(se.summary_md), M("已复制 Markdown 全文", "success");
  }, className: "inline-flex items-center gap-1 rounded-md border bg-card px-2.5 py-1 text-xs hover:bg-accent", children: [n.jsx(yl, { className: "h-3.5 w-3.5" }), "复制 MD"] }), n.jsxs("button", { type: "button", onClick: () => kl(`${se.period_label || "brief"}-${se.id}.md`, se.summary_md), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2.5 py-1 text-xs hover:bg-accent", children: [n.jsx(ja, { className: "h-3.5 w-3.5" }), "导出"] }), n.jsx("button", { type: "button", onClick: () => void Oe(se.id), className: "rounded-md border bg-card p-1 text-muted-foreground hover:border-destructive/40 hover:text-destructive", title: "删除该简报", children: n.jsx(lu, { className: "h-3.5 w-3.5" }) })] })] }), n.jsx("div", { className: "flex-1 overflow-y-auto px-6 pb-24 pt-5", children: ce && E ? n.jsxs("div", { className: "mx-auto max-w-3xl space-y-3", children: [n.jsxs("div", { className: "flex items-center justify-between rounded-xl border border-primary/30 bg-primary/5 px-4 py-2.5 text-xs", children: [n.jsxs("span", { className: "inline-flex items-center gap-1.5 font-semibold text-primary", children: [n.jsx(Na, { className: "h-4 w-4" }), "私人情报电台 · 口语化播报稿（点击上方「听早报」直接朗读）"] }), n.jsx("button", { type: "button", onClick: () => {
    Xu(E), M("已复制口语播客稿", "success");
  }, className: "rounded border bg-card px-2 py-0.5 text-[11px] hover:bg-accent", children: "复制播报稿" })] }), n.jsx("div", { className: "space-y-3 rounded-xl border bg-card p-5 text-[14.5px] leading-relaxed text-foreground", children: E.split(`
`).map((A, h) => n.jsx("p", { children: A }, h)) })] }) : n.jsx("div", { className: "signal-prose mx-auto max-w-3xl text-[14.5px]", onClick: Se, dangerouslySetInnerHTML: { __html: E1(se.summary_md) } }) })] }) : n.jsxs("div", { className: "flex h-full flex-col items-center justify-center gap-3 px-6 text-center text-muted-foreground", children: [n.jsx(xo, { className: "h-10 w-10 opacity-30" }), n.jsx("div", { className: "text-sm font-semibold text-foreground", children: "生成你的第一份每日情报简报" }), n.jsx("div", { className: "max-w-sm text-xs leading-relaxed", children: "支持本地 0.1 秒离线生成结构化简报（含跨源共振热点与高信号预警），也可派发 Astmora AI Agent 深度撰写双语研判版并自动回存此页。" }), n.jsxs("div", { className: "mt-1 flex flex-wrap items-center justify-center gap-2", children: [n.jsxs("button", { type: "button", disabled: F, onClick: () => void ge(), className: "inline-flex items-center gap-1.5 rounded-lg border bg-card px-3.5 py-2 text-xs font-medium text-foreground hover:bg-accent disabled:opacity-50", children: [F ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(wl, { className: "h-3.5 w-3.5 text-amber-500" }), "离线秒出今日简报"] }), n.jsxs("button", { type: "button", onClick: Ae, className: "inline-flex items-center gap-1.5 rounded-lg bg-primary px-4 py-2 text-xs font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ze, { className: "h-3.5 w-3.5" }), "AI 深度撰写双语早报"] })] })] }) })] });
  const be = Array.from(new Set($.flatMap((A) => A.tags || []))).slice(0, 20);
  return n.jsxs("div", { className: "flex h-full flex-col overflow-hidden", children: [n.jsxs("div", { className: "flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-chrome/50 px-5 py-2.5", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsxs("button", { type: "button", onClick: () => _("starred"), className: `inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition ${w === "starred" ? "bg-primary text-primary-foreground" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: [n.jsx(_r, { className: "h-3.5 w-3.5" }), "稍后阅读与收藏 (", $.length, ")"] }), n.jsxs("button", { type: "button", onClick: () => _("snippets"), className: `inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition ${w === "snippets" ? "bg-primary text-primary-foreground" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: [n.jsx(n0, { className: "h-3.5 w-3.5" }), "划词精华摘录 (", d.length, ")"] })] }), n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsxs("button", { type: "button", onClick: _e, disabled: $.length === 0 && d.length === 0, className: "inline-flex items-center gap-1 rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: [n.jsx(Ze, { className: "h-3.5 w-3.5" }), "AI 综合成研究笔记"] }), n.jsxs("button", { type: "button", onClick: async () => {
    try {
      const A = await Z.exportDossier({ tag: T });
      kl(A.filename, A.markdown), M(`已导出研究档案包（${A.starred_count} 篇收藏 · ${A.snippet_count} 条摘录，含 YAML 元数据）`, "success");
    } catch (A) {
      M(A instanceof Error ? A.message : "导出研究档案失败", "error");
    }
  }, className: "inline-flex items-center gap-1 rounded-md border bg-card px-2.5 py-1.5 text-xs hover:bg-accent", title: "导出带 YAML Frontmatter 的结构化 Markdown 研究档案（可直接导入 Obsidian / 知识库）", children: [n.jsx(ja, { className: "h-3.5 w-3.5" }), "导出研究档案 .md"] })] })] }), w === "starred" && be.length > 0 && n.jsxs("div", { className: "flex shrink-0 flex-wrap items-center gap-1.5 border-b bg-background px-5 py-2 text-xs", children: [n.jsx("span", { className: "text-[11px] text-muted-foreground", children: "按标签筛选：" }), n.jsx("button", { type: "button", onClick: () => P(""), className: `rounded px-2 py-0.5 text-[11px] ${T ? "bg-muted hover:bg-accent" : "bg-primary text-primary-foreground"}`, children: "全部" }), be.map((A) => n.jsxs("button", { type: "button", onClick: () => P(T === A ? "" : A), className: `rounded px-2 py-0.5 text-[11px] ${T === A ? "bg-primary text-primary-foreground" : "bg-muted hover:bg-accent"}`, children: ["#", A] }, A))] }), n.jsx("div", { className: "flex-1 overflow-y-auto px-5 pb-24 pt-4", children: k ? n.jsxs("div", { className: "flex h-40 items-center justify-center text-xs text-muted-foreground", children: [n.jsx(Pe, { className: "mr-2 h-4 w-4 animate-spin" }), "加载知识沉淀中..."] }) : w === "starred" ? $.length === 0 ? n.jsxs("div", { className: "mx-auto max-w-md rounded-xl border border-dashed py-12 text-center text-xs text-muted-foreground", children: ["暂无收藏文章。阅读时按 ", n.jsx("kbd", { className: "rounded border px-1 font-mono", children: "s" }), " 或点击星标即可永久保存（不会被自动清理）。"] }) : n.jsx("div", { className: "mx-auto grid max-w-5xl grid-cols-1 gap-3 md:grid-cols-2", children: $.map((A) => n.jsxs("div", { className: "flex flex-col justify-between rounded-xl border bg-card p-4 transition hover:border-primary/40", children: [n.jsxs("div", { children: [n.jsxs("div", { className: "mb-1.5 flex items-center justify-between text-[11px] text-muted-foreground", children: [n.jsxs("span", { className: "flex items-center gap-1.5", children: [n.jsx("span", { className: "h-2 w-2 rounded-full", style: { backgroundColor: Wt(A.source_category) } }), n.jsx("span", { className: "font-medium text-foreground", children: A.source_name })] }), n.jsx("span", { children: rt(A.published_at) })] }), n.jsx("button", { type: "button", onClick: () => r(A.id), className: "text-left text-sm font-semibold leading-snug hover:text-primary", children: A.title }), A.notes && n.jsxs("div", { className: "mt-2 rounded-md border border-primary/25 bg-primary/5 px-2.5 py-1.5 text-xs text-foreground/90", children: ["批注：", A.notes] }), A.summary && !A.notes && n.jsx("p", { className: "mt-1.5 line-clamp-2 text-xs text-muted-foreground", children: A.summary })] }), n.jsxs("div", { className: "mt-3 flex items-center justify-between border-t pt-2", children: [n.jsx("div", { className: "flex flex-wrap gap-1", children: A.tags.slice(0, 4).map((h) => n.jsxs("span", { className: "rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground", children: ["#", h] }, h)) }), n.jsx("button", { type: "button", onClick: () => r(A.id), className: "text-xs font-medium text-primary hover:underline", children: "打开阅读 →" })] })] }, A.id)) }) : d.length === 0 ? n.jsx("div", { className: "mx-auto max-w-md rounded-xl border border-dashed py-12 text-center text-xs text-muted-foreground", children: "暂无划词摘录。在阅读器正文中选中任意文字，点击浮动条的「摘录」即可沉淀到此。" }) : n.jsx("div", { className: "mx-auto grid max-w-5xl grid-cols-1 gap-3 md:grid-cols-2", children: d.map((A) => n.jsxs("div", { className: "rounded-xl border border-amber-500/25 bg-card p-4", children: [n.jsxs("div", { className: "mb-2 flex items-center justify-between gap-2 text-[11px] text-muted-foreground", children: [n.jsxs("span", { className: "inline-flex items-center gap-1 truncate font-medium text-foreground", children: [n.jsx(t0, { className: "h-3.5 w-3.5 shrink-0 text-amber-500" }), A.source_name || "原文摘录"] }), n.jsxs("div", { className: "flex shrink-0 items-center gap-1", children: [n.jsx("button", { type: "button", onClick: () => {
    Xu(A.quote), M("已复制摘录", "success");
  }, className: "rounded p-1 hover:bg-accent", children: n.jsx(yl, { className: "h-3 w-3" }) }), n.jsx("button", { type: "button", onClick: () => void Ee(A.id), className: "rounded p-1 hover:text-destructive", children: n.jsx(lu, { className: "h-3 w-3" }) })] })] }), n.jsxs("blockquote", { className: "border-l-2 border-amber-500/50 pl-3 text-xs leading-relaxed text-foreground", children: ["“", A.quote, "”"] }), A.note && n.jsxs("p", { className: "mt-2 text-xs text-muted-foreground", children: ["批注：", A.note] }), n.jsxs("div", { className: "mt-3 flex items-center justify-between border-t pt-2 text-[11px] text-muted-foreground", children: [n.jsxs("button", { type: "button", onClick: () => A.item_id && r(A.item_id), className: "truncate text-left hover:text-primary", children: ["出处：", A.item_title || A.item_url] }), n.jsx("span", { className: "ml-2 shrink-0", children: rt(A.created_at) })] })] }, A.id)) }) })] });
}
const Zt = { geo: { label: "地缘与国家", color: "#e11d48", bg: "bg-rose-500/15 text-rose-600 dark:text-rose-400", icon: fo }, asset: { label: "宏观与资产", color: "#eab308", bg: "bg-amber-500/15 text-amber-700 dark:text-amber-300", icon: Rr }, org: { label: "机构与科技巨头", color: "#8b5cf6", bg: "bg-violet-500/15 text-violet-600 dark:text-violet-400", icon: Zp }, tech: { label: "技术与安全", color: "#0ea5e9", bg: "bg-sky-500/15 text-sky-600 dark:text-sky-400", icon: Xp } };
function j1({ initialEntityId: e, bilingualMode: t = !1, onOpenArticle: r, onDataChanged: u }) {
  const [a, s] = b.useState(168), [l, o] = b.useState("all"), [i, m] = b.useState(""), [F, v] = b.useState(!0), [g, j] = b.useState([]), [B, x] = b.useState([]), [$, p] = b.useState(0), [d, c] = b.useState(e || ""), [k, S] = b.useState(""), [w, _] = b.useState(!1), T = b.useCallback(async () => {
    v(!0);
    try {
      const E = await Z.entities({ hours: a, type: l === "all" ? "" : l, query: i.trim() });
      j(E.entities || []), x(E.edges || []), p(E.total_scanned || 0), c((G) => e && E.entities.some((D) => D.id === e) ? e : G && E.entities.some((D) => D.id === G) ? G : E.entities[0]?.id || "");
    } catch (E) {
      M(E instanceof Error ? E.message : "加载实体情报图谱失败", "error");
    } finally {
      v(!1);
    }
  }, [a, l, i, e]);
  b.useEffect(() => {
    const E = window.setTimeout(() => void T(), 120);
    return () => window.clearTimeout(E);
  }, [T]), b.useEffect(() => {
    e && c(e);
  }, [e]);
  const P = g.find((E) => E.id === d) || g[0] || null, H = k || P?.id || "", C = b.useMemo(() => {
    const E = g.slice(0, 16), G = Math.max(1, ...E.map((re) => re.mentions_7d)), D = 340, R = 170, O = E.slice(0, Math.min(6, E.length)), I = E.slice(6), te = [];
    return O.forEach((re, fe) => {
      const se = fe / Math.max(1, O.length) * Math.PI * 2 - Math.PI / 2, ge = 128, Ae = 76, Oe = 13 + Math.round(re.mentions_7d / G * 11);
      te.push({ ...re, x: D + Math.cos(se) * ge, y: R + Math.sin(se) * Ae, r: Oe });
    }), I.forEach((re, fe) => {
      const se = fe / Math.max(1, I.length) * Math.PI * 2 - Math.PI / 3, ge = 258, Ae = 132, Oe = 9 + Math.round(re.mentions_7d / G * 8);
      te.push({ ...re, x: D + Math.cos(se) * ge, y: R + Math.sin(se) * Ae, r: Oe });
    }), te;
  }, [g]), Q = b.useMemo(() => new Map(C.map((E) => [E.id, E])), [C]), oe = b.useMemo(() => {
    const E = /* @__PURE__ */ new Set();
    if (!H) return E;
    E.add(H);
    for (const G of B) G.source === H && E.add(G.target), G.target === H && E.add(G.source);
    return E;
  }, [H, B]), ce = async (E) => {
    _(!0);
    try {
      await Z.upsertStoryline({ title: `${E.label} 专项追踪`, description: "由实体情报图谱一键建档，持续监测 7 日热度与情绪拐点", keywords: E.aliases.slice(0, 8), color: Zt[E.type]?.color || "#16774e" }), await u(), M(`已将「${E.label}」钉选至态势总览 7 日长期追踪专题`, "success");
    } catch (G) {
      M(G instanceof Error ? G.message : "建档失败", "error");
    } finally {
      _(!1);
    }
  }, ue = (E) => {
    const G = (E.items || []).slice(0, 10).map((O, I) => `${I + 1}. [${O.source_name} · 情绪:${O.sentiment}] ${O.title} (${O.url})`).join(`
`), D = E.related.map((O) => `${O.label}(共现${O.co_count}次)`).join("、"), R = E.linked_market ? `关联行情 ${E.linked_market.name}：现报 ${E.linked_market.price}${E.linked_market.suffix || ""} (${E.linked_market.change_pct >= 0 ? "+" : ""}${E.linked_market.change_pct.toFixed(2)}%)` : "";
    Ge(`请基于我本地情报库的实体图谱数据，为【${E.label}】撰写一份机构级《实体深度情报档案》：
- 近 ${a}h 提及：${E.mentions_7d} 次（近 24h 新增 ${E.mentions_24h} 次），覆盖 ${E.source_count} 个信源
- 情绪倾向：${E.sentiment.label}（得分 ${E.sentiment.score}，利多 ${E.sentiment.positive} / 中性 ${E.sentiment.neutral} / 偏空 ${E.sentiment.negative}）
- 高频共现关联实体：${D || "无"}
${R ? `- ${R}
` : ""}
请输出：1) 核心动向摘要 2) 关键风险与催化因子 3) 关联实体传导链分析 4) 未来一周观察清单。

近期证据链：
${G}`, `已派发 AI 生成【${E.label}】深度情报档案`);
  };
  return n.jsxs("div", { className: "flex h-full w-full flex-col overflow-hidden bg-background", children: [n.jsxs("div", { className: "flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-chrome/60 px-4 py-2", children: [n.jsxs("div", { className: "flex flex-wrap items-center gap-2", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-bold", children: [n.jsx(mr, { className: "h-4 w-4 text-primary" }), n.jsx("span", { children: "实体情报图谱 & 情绪档案" })] }), n.jsxs("span", { className: "rounded-full bg-muted px-2 py-0.5 text-[10.5px] text-muted-foreground", children: ["扫描 ", $, " 篇 · 命中 ", g.length, " 实体 · ", B.length, " 条关联边"] }), n.jsx("div", { className: "flex flex-wrap items-center gap-1", children: [{ id: "all", label: "全部" }, { id: "geo", label: "地缘国家" }, { id: "asset", label: "宏观资产" }, { id: "org", label: "机构巨头" }, { id: "tech", label: "技术安全" }].map((E) => n.jsx("button", { type: "button", onClick: () => o(E.id), className: `rounded-md border px-2 py-0.5 text-[11px] transition ${l === E.id ? "border-primary bg-primary text-primary-foreground" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: E.label }, E.id)) })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsxs("div", { className: "relative", children: [n.jsx(Tr, { className: "pointer-events-none absolute left-2 top-1.5 h-3.5 w-3.5 text-muted-foreground" }), n.jsx("input", { type: "text", value: i, onChange: (E) => m(E.target.value), placeholder: "筛选实体（如 美联储 / NVIDIA）", className: "w-44 rounded-md border bg-background py-1 pl-7 pr-2 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] }), n.jsxs("select", { value: a, onChange: (E) => s(Number(E.target.value)), className: "rounded-md border bg-card px-2 py-1 text-xs", children: [n.jsx("option", { value: 24, children: "近 24 小时" }), n.jsx("option", { value: 72, children: "近 3 天" }), n.jsx("option", { value: 168, children: "近 7 天" })] }), n.jsx("button", { type: "button", onClick: () => void T(), className: "rounded-md border bg-card p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground", title: "重新计算实体图谱", children: n.jsx(Dt, { className: `h-3.5 w-3.5 ${F ? "animate-spin" : ""}` }) })] })] }), n.jsxs("div", { className: "grid min-h-0 flex-1 grid-cols-1 overflow-y-auto lg:grid-cols-12 lg:overflow-hidden", children: [n.jsxs("div", { className: "flex flex-col gap-4 p-4 lg:col-span-7 lg:overflow-y-auto", children: [n.jsxs("div", { className: "rounded-xl border bg-card p-3.5", children: [n.jsxs("div", { className: "mb-2 flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground", children: [n.jsx("span", { className: "font-semibold text-foreground", children: "实体共现关系星座图（节点大小 = 热度，连线 = 同篇高频共现，点击节点切换档案）" }), n.jsx("div", { className: "flex items-center gap-2.5 text-[10px]", children: Object.entries(Zt).map(([E, G]) => n.jsxs("span", { className: "inline-flex items-center gap-1", children: [n.jsx("span", { className: "h-2 w-2 rounded-full", style: { backgroundColor: G.color } }), G.label.slice(0, 2)] }, E)) })] }), F && g.length === 0 ? n.jsxs("div", { className: "flex h-64 items-center justify-center text-xs text-muted-foreground", children: [n.jsx(Pe, { className: "mr-2 h-4 w-4 animate-spin" }), "正在构建实体关联图谱..."] }) : C.length === 0 ? n.jsx("div", { className: "flex h-56 items-center justify-center text-xs text-muted-foreground", children: "当前时间窗口下暂无匹配实体" }) : n.jsx("div", { className: "overflow-hidden rounded-lg border bg-background/80", children: n.jsxs("svg", { viewBox: "0 0 680 340", className: "h-auto w-full select-none", children: [n.jsx("ellipse", { cx: "340", cy: "170", rx: "128", ry: "76", fill: "none", stroke: "currentColor", strokeOpacity: "0.07", strokeDasharray: "4 4" }), n.jsx("ellipse", { cx: "340", cy: "170", rx: "258", ry: "132", fill: "none", stroke: "currentColor", strokeOpacity: "0.06", strokeDasharray: "4 4" }), B.map((E) => {
    const G = Q.get(E.source), D = Q.get(E.target);
    if (!G || !D) return null;
    const R = !H || E.source === H || E.target === H, O = Math.min(3.5, 0.9 + E.weight * 0.45);
    return n.jsx("line", { x1: G.x, y1: G.y, x2: D.x, y2: D.y, stroke: R ? "hsl(var(--primary))" : "currentColor", strokeOpacity: R ? Math.min(0.8, 0.25 + E.weight * 0.12) : 0.08, strokeWidth: O }, `${E.source}-${E.target}`);
  }), C.map((E) => {
    const G = Zt[E.type] || Zt.org, D = P?.id === E.id, R = !!H && !oe.has(E.id), O = E.sentiment.score >= 15 ? "#10b981" : E.sentiment.score <= -15 ? "#ef4444" : "transparent";
    return n.jsxs("g", { transform: `translate(${E.x}, ${E.y})`, onClick: () => c(E.id), onMouseEnter: () => S(E.id), onMouseLeave: () => S(""), className: "cursor-pointer transition-opacity", opacity: R ? 0.28 : 1, children: [D && n.jsx("circle", { r: E.r + 5, fill: "none", stroke: G.color, strokeOpacity: "0.45", strokeWidth: "2.5" }), n.jsx("circle", { r: E.r, fill: G.color, fillOpacity: D ? 0.95 : 0.78, stroke: O !== "transparent" ? O : "hsl(var(--background))", strokeWidth: O !== "transparent" ? 2 : 1.5 }), n.jsx("text", { textAnchor: "middle", dy: "0.35em", fill: "#ffffff", fontSize: E.r >= 17 ? "10" : "8.5", fontWeight: "700", children: E.mentions_7d }), n.jsx("text", { y: E.r + 12, textAnchor: "middle", fill: "currentColor", fontSize: "10", fontWeight: D ? "700" : "500", children: E.label.split(" / ")[0] })] }, E.id);
  })] }) })] }), n.jsx("div", { className: "grid grid-cols-1 gap-2.5 sm:grid-cols-2 xl:grid-cols-3", children: g.map((E) => {
    const G = Zt[E.type] || Zt.org, D = P?.id === E.id, R = Math.max(1, ...E.sparkline_7d);
    return n.jsxs("button", { type: "button", onClick: () => c(E.id), className: `rounded-xl border p-3 text-left transition ${D ? "border-primary bg-primary/10 ring-1 ring-primary/30" : "bg-card hover:border-primary/40"}`, children: [n.jsxs("div", { className: "flex items-center justify-between gap-1.5", children: [n.jsx("span", { className: "truncate text-xs font-bold text-foreground", children: E.label }), n.jsx("span", { className: `shrink-0 rounded px-1.5 py-0.5 text-[9.5px] font-semibold ${G.bg}`, children: G.label.slice(0, 2) })] }), n.jsxs("div", { className: "mt-2 flex items-end justify-between gap-2", children: [n.jsxs("div", { className: "space-y-0.5 text-[10.5px] text-muted-foreground", children: [n.jsxs("div", { children: [n.jsx("strong", { className: "font-mono text-foreground", children: E.mentions_7d }), " 提及 · ", E.source_count, " 源"] }), n.jsx("span", { className: `inline-block rounded px-1.5 py-0.2 text-[9.5px] font-medium ${E.sentiment.score >= 15 ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" : E.sentiment.score <= -15 ? "bg-rose-500/15 text-rose-600 dark:text-rose-400" : "bg-muted text-muted-foreground"}`, children: E.sentiment.label })] }), n.jsx("div", { className: "flex h-6 items-end gap-[2px]", children: E.sparkline_7d.map((O, I) => n.jsx("span", { className: "w-1.5 rounded-t", style: { height: `${Math.max(14, Math.round(O / R * 100))}%`, backgroundColor: G.color, opacity: I === 6 ? 1 : 0.45 } }, I)) })] })] }, E.id);
  }) })] }), n.jsx("aside", { className: "flex flex-col border-t bg-sidebar/40 lg:col-span-5 lg:border-l lg:border-t-0 lg:overflow-hidden", children: P ? n.jsxs("div", { className: "flex h-full flex-col overflow-y-auto p-4 pb-24", children: [n.jsxs("div", { className: "rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "flex flex-wrap items-start justify-between gap-2", children: [n.jsxs("div", { children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx("span", { className: "h-2.5 w-2.5 rounded-full", style: { backgroundColor: Zt[P.type]?.color || "#16774e" } }), n.jsx("h2", { className: "text-base font-bold text-foreground", children: P.label })] }), n.jsxs("div", { className: "mt-1 text-[11px] text-muted-foreground", children: ["匹配锚词：", P.aliases.join(" / ")] })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsxs("button", { type: "button", disabled: w, onClick: () => void ce(P), className: "inline-flex items-center gap-1 rounded-md border bg-background px-2.5 py-1 text-[11px] font-medium hover:bg-accent disabled:opacity-50", title: "钉选到首页长期追踪专题", children: [n.jsx(a0, { className: "h-3 w-3 text-primary" }), "追踪专题"] }), n.jsxs("button", { type: "button", onClick: () => ue(P), className: "inline-flex items-center gap-1 rounded-md bg-primary px-2.5 py-1 text-[11px] font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ze, { className: "h-3 w-3" }), "AI 实体研报"] })] })] }), P.linked_market && n.jsxs("div", { className: "mt-3 flex items-center justify-between rounded-lg border bg-background/70 px-3 py-2 text-xs", children: [n.jsxs("span", { className: "text-muted-foreground", children: ["联动基准行情：", n.jsx("strong", { className: "text-foreground", children: P.linked_market.name })] }), n.jsxs("div", { className: "flex items-center gap-2 font-mono", children: [n.jsxs("span", { className: "font-bold text-foreground", children: [P.linked_market.price, P.linked_market.suffix || ""] }), n.jsxs("span", { className: `inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[11px] font-semibold ${P.linked_market.change_pct >= 0 ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" : "bg-rose-500/15 text-rose-600 dark:text-rose-400"}`, children: [P.linked_market.change_pct >= 0 ? n.jsx(Rr, { className: "h-3 w-3" }) : n.jsx(go, { className: "h-3 w-3" }), P.linked_market.change_pct >= 0 ? "+" : "", P.linked_market.change_pct.toFixed(2), "%"] })] })] }), n.jsxs("div", { className: "mt-3 grid grid-cols-3 gap-2 text-center", children: [n.jsxs("div", { className: "rounded-lg bg-muted/50 py-2", children: [n.jsx("div", { className: "font-mono text-base font-bold text-foreground", children: P.mentions_7d }), n.jsx("div", { className: "text-[10px] text-muted-foreground", children: "窗口总提及" })] }), n.jsxs("div", { className: "rounded-lg bg-muted/50 py-2", children: [n.jsxs("div", { className: "font-mono text-base font-bold text-primary", children: ["+", P.mentions_24h] }), n.jsx("div", { className: "text-[10px] text-muted-foreground", children: "近 24h 新增" })] }), n.jsxs("div", { className: "rounded-lg bg-muted/50 py-2", children: [n.jsx("div", { className: "font-mono text-base font-bold text-foreground", children: P.source_count }), n.jsx("div", { className: "text-[10px] text-muted-foreground", children: "覆盖独立信源" })] })] }), n.jsxs("div", { className: "mt-3", children: [n.jsxs("div", { className: "mb-1 flex items-center justify-between text-[11px]", children: [n.jsxs("span", { className: "inline-flex items-center gap-1 font-medium text-foreground", children: [n.jsx(Ia, { className: "h-3.5 w-3.5 text-primary" }), "舆情情绪光谱：", P.sentiment.label, " (", P.sentiment.score > 0 ? "+" : "", P.sentiment.score, ")"] }), n.jsxs("span", { className: "font-mono text-[10px] text-muted-foreground", children: ["利多 ", P.sentiment.positive, " · 中性 ", P.sentiment.neutral, " · 风险 ", P.sentiment.negative] })] }), n.jsxs("div", { className: "flex h-2 w-full overflow-hidden rounded-full bg-muted", children: [P.sentiment.positive > 0 && n.jsx("div", { className: "h-full bg-emerald-500", style: { width: `${P.sentiment.positive / Math.max(1, P.mentions_7d) * 100}%` } }), P.sentiment.neutral > 0 && n.jsx("div", { className: "h-full bg-slate-400/70", style: { width: `${P.sentiment.neutral / Math.max(1, P.mentions_7d) * 100}%` } }), P.sentiment.negative > 0 && n.jsx("div", { className: "h-full bg-rose-500", style: { width: `${P.sentiment.negative / Math.max(1, P.mentions_7d) * 100}%` } })] })] }), P.related.length > 0 && n.jsxs("div", { className: "mt-3 border-t pt-2.5", children: [n.jsx("div", { className: "mb-1.5 text-[10.5px] font-semibold text-muted-foreground", children: "高频共现关联实体（点击直接穿透跳转）" }), n.jsx("div", { className: "flex flex-wrap gap-1.5", children: P.related.map((E) => n.jsxs("button", { type: "button", onClick: () => c(E.id), className: "inline-flex items-center gap-1 rounded-full border bg-background px-2.5 py-0.5 text-[11px] hover:border-primary hover:text-primary", children: [n.jsx("span", { className: "h-1.5 w-1.5 rounded-full", style: { backgroundColor: Zt[E.type]?.color || "#64748b" } }), n.jsx("span", { children: E.label.split(" / ")[0] }), n.jsxs("span", { className: "font-mono text-[9.5px] text-muted-foreground", children: ["×", E.co_count] })] }, E.id)) })] })] }), n.jsxs("div", { className: "mt-3 rounded-xl border bg-card p-3.5", children: [n.jsxs("div", { className: "mb-2 flex items-center justify-between text-xs font-semibold", children: [n.jsxs("span", { children: ["实体关联情报证据链 (", P.items?.length || 0, ")"] }), n.jsx("span", { className: "text-[10.5px] font-normal text-muted-foreground", children: "点击阅读原文" })] }), n.jsx("div", { className: "divide-y divide-border/60", children: (P.items || []).map((E) => n.jsxs("button", { type: "button", onClick: () => r(E.id, (P.items || []).map((G) => G.id)), className: "flex w-full items-start justify-between gap-2 py-2 text-left transition hover:bg-accent/50", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-[10px] text-muted-foreground", children: [n.jsx("span", { className: `h-1.5 w-1.5 shrink-0 rounded-full ${E.sentiment === "positive" ? "bg-emerald-500" : E.sentiment === "negative" ? "bg-rose-500" : "bg-slate-400"}` }), n.jsx("span", { className: "truncate font-medium text-foreground/85", children: E.source_name }), n.jsxs("span", { children: ["· ", rt(E.published_at)] }), E.signal_score >= 45 && n.jsx("span", { className: "rounded bg-amber-500/15 px-1 font-mono font-semibold text-amber-600 dark:text-amber-400", children: E.signal_score })] }), n.jsx("div", { className: "mt-0.5 line-clamp-2 text-xs font-medium text-foreground", children: t && E.title_zh ? `${E.title_zh}（${E.title}）` : E.title })] }), n.jsx(fu, { className: "mt-1 h-3.5 w-3.5 shrink-0 text-muted-foreground" })] }, E.id)) })] })] }) : n.jsx("div", { className: "flex h-64 items-center justify-center text-xs text-muted-foreground", children: "点击左侧图谱节点查看实体全景情报档案" }) })] })] });
}
function p0({ quotes: e, breaking: t, bilingualMode: r = !1, refreshingMarkets: u, onRefreshMarkets: a, onSearchQuery: s, onOpenBreaking: l }) {
  const [o, i] = b.useState(0), [m, F] = b.useState(!1), v = b.useRef(null);
  b.useEffect(() => {
    if (m || t.length <= 1) return;
    const j = window.setInterval(() => {
      i((B) => (B + 1) % t.length);
    }, 6e3);
    return () => window.clearInterval(j);
  }, [m, t.length]), b.useEffect(() => {
    o >= t.length && i(0);
  }, [t.length, o]);
  const g = t[o] || null;
  return n.jsxs("div", { className: "space-y-2", children: [e.length > 0 && n.jsxs("div", { className: "flex items-center gap-2 overflow-hidden rounded-xl border bg-card px-2.5 py-1.5", children: [n.jsxs("div", { className: "flex shrink-0 items-center gap-1.5 border-r pr-2.5 text-[11px] font-semibold text-foreground", children: [n.jsx("span", { className: "h-2 w-2 animate-pulse rounded-full bg-emerald-500" }), n.jsx("span", { className: "hidden sm:inline", children: "全球市场" })] }), n.jsx("div", { ref: v, onWheel: (j) => {
    v.current && Math.abs(j.deltaY) > Math.abs(j.deltaX) && (v.current.scrollLeft += j.deltaY);
  }, className: "flex min-w-0 flex-1 items-center gap-1 overflow-x-auto py-0.5 [scrollbar-width:none]", children: e.map((j) => {
    const B = j.change_pct > 0, x = j.change_pct < 0, $ = B ? "text-emerald-600 dark:text-emerald-400" : x ? "text-rose-600 dark:text-rose-400" : "text-muted-foreground";
    return n.jsxs("button", { type: "button", onClick: () => s(j.search_query), title: `点击检索与「${j.name}」相关的最新情报`, className: "inline-flex shrink-0 items-center gap-1 rounded-md border border-transparent bg-muted/50 px-1.5 py-0.5 text-[11px] transition hover:border-primary/40 hover:bg-accent", children: [n.jsx("span", { className: "font-medium text-foreground/90", children: j.name }), n.jsxs("span", { className: "font-mono font-semibold tabular-nums text-foreground", children: [j.price, j.suffix || ""] }), n.jsxs("span", { className: `inline-flex items-center font-mono text-[10px] font-semibold tabular-nums ${$}`, children: [B ? n.jsx(Rr, { className: "mr-0.5 h-2.5 w-2.5" }) : x ? n.jsx(go, { className: "mr-0.5 h-2.5 w-2.5" }) : null, B ? "+" : "", j.change_pct.toFixed(2), "%"] })] }, j.symbol);
  }) }), n.jsxs("div", { className: "flex shrink-0 items-center gap-0.5 border-l pl-1", children: [n.jsx("button", { type: "button", onClick: () => v.current?.scrollBy({ left: -240, behavior: "smooth" }), title: "向左查看更多行情", className: "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground", children: n.jsx(gl, { className: "h-3 w-3" }) }), n.jsx("button", { type: "button", onClick: () => v.current?.scrollBy({ left: 240, behavior: "smooth" }), title: "向右查看更多行情", className: "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground", children: n.jsx(bl, { className: "h-3 w-3" }) }), n.jsx("button", { type: "button", disabled: u, onClick: a, title: "刷新实时市场行情", className: "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground", children: n.jsx(Dt, { className: `h-3.5 w-3.5 ${u ? "animate-spin" : ""}` }) })] })] }), g && n.jsxs("div", { onMouseEnter: () => F(!0), onMouseLeave: () => F(!1), className: "flex items-center justify-between gap-2 rounded-xl border border-rose-500/30 bg-rose-500/5 px-3 py-1.5", children: [n.jsxs("div", { className: "flex min-w-0 flex-1 items-center gap-2", children: [n.jsxs("span", { className: "inline-flex shrink-0 items-center gap-1 rounded bg-rose-600 px-1.5 py-0.5 text-[10px] font-bold tracking-wide text-white", children: [n.jsx(Na, { className: "h-3 w-3 animate-pulse" }), "7x24 突发"] }), n.jsxs("span", { className: "hidden shrink-0 rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300 sm:inline", children: [g.source_name, " · ", Qt(g.source_category)] }), n.jsx("button", { type: "button", onClick: () => l(g.id, t.map((j) => j.id)), className: "min-w-0 flex-1 truncate text-left text-xs font-medium text-foreground hover:text-primary", children: r && g.title_zh ? `${g.title_zh}（${g.title}）` : g.title }), n.jsx("span", { className: "hidden shrink-0 text-[10px] text-muted-foreground md:inline", children: rt(g.published_at) })] }), t.length > 1 && n.jsxs("div", { className: "flex shrink-0 items-center gap-1 text-[10px] text-muted-foreground", children: [n.jsxs("span", { className: "font-mono", children: [o + 1, "/", t.length] }), n.jsx("button", { type: "button", onClick: () => i((j) => (j - 1 + t.length) % t.length), className: "rounded p-0.5 hover:bg-rose-500/15 hover:text-foreground", title: "上一条突发", children: n.jsx(gl, { className: "h-3.5 w-3.5" }) }), n.jsx("button", { type: "button", onClick: () => i((j) => (j + 1) % t.length), className: "rounded p-0.5 hover:bg-rose-500/15 hover:text-foreground", title: "下一条突发", children: n.jsx(bl, { className: "h-3.5 w-3.5" }) })] })] })] });
}
function C1(e) {
  return e.status === "pressured" || e.sentiment_score <= -20 ? { card: "border-rose-500/30 bg-rose-500/[0.06] hover:border-rose-500/60", badge: "bg-rose-500/15 text-rose-600 dark:text-rose-400", label: "承压警示" } : e.status === "surging" ? { card: "border-amber-500/30 bg-amber-500/[0.06] hover:border-amber-500/60", badge: "bg-amber-500/15 text-amber-700 dark:text-amber-300", label: "热度爆发" } : e.sentiment_score >= 16 ? { card: "border-emerald-500/30 bg-emerald-500/[0.06] hover:border-emerald-500/60", badge: "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300", label: "偏多上行" } : e.status === "heating" ? { card: "border-primary/25 bg-primary/[0.04] hover:border-primary/50", badge: "bg-primary/15 text-primary", label: "升温关注" } : { card: "border-border bg-background/60 hover:border-primary/40", badge: "bg-muted text-muted-foreground", label: "平稳观察" };
}
function f0({ sectors: e, bilingualMode: t = !1, compact: r = !1, onOpenArticle: u, onDrillQuery: a }) {
  if (!e || e.length === 0) return null;
  const s = (l) => {
    const o = l.linked_market ? `联动行情 ${l.linked_market.name}：现报 ${l.linked_market.price}${l.linked_market.suffix || ""} (${l.linked_market.change_pct >= 0 ? "+" : ""}${l.linked_market.change_pct.toFixed(2)}%)` : "无单一对应标的", i = l.top_item ? `核心驱动头条：[${l.top_item.source_name}] ${l.top_item.title} (信号分 ${l.top_item.signal_score})` : "";
    Ge(`请针对战略板块【${l.name}】做一次《72 小时态势推演与资产传导分析》：
- 近 24h 声量：${l.count_24h} 条（环比 ${l.delta_pct >= 0 ? "+" : ""}${l.delta_pct}%）
- 舆情情绪：${l.sentiment_label}（情绪分 ${l.sentiment_score}）
- ${o}
${i ? `- ${i}
` : ""}
请结合本地 news-studio 近期报道输出：1) 板块核心催化/风险来源 2) 上下游产业链与跨资产传导路径 3) 未来 72 小时关键观察指标与应对建议。`, `已派发 AI 推演【${l.name}】72h 板块走势`);
  };
  return n.jsxs("div", { className: "rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "mb-3 flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(n1, { className: "h-4 w-4 text-primary" }), n.jsx("h2", { className: "text-sm font-semibold", children: "8 大战略板块情绪热力矩阵" }), n.jsx("span", { className: "rounded-full bg-muted px-2 py-0.5 text-[10.5px] text-muted-foreground", children: "声量环比 × 情绪温度 × 实时行情联动" })] }), n.jsxs("div", { className: "flex items-center gap-2 text-[10px] text-muted-foreground", children: [n.jsxs("span", { className: "inline-flex items-center gap-1", children: [n.jsx("span", { className: "h-2 w-2 rounded-full bg-rose-500" }), "承压/风险"] }), n.jsxs("span", { className: "inline-flex items-center gap-1", children: [n.jsx("span", { className: "h-2 w-2 rounded-full bg-amber-500" }), "爆发/升温"] }), n.jsxs("span", { className: "inline-flex items-center gap-1", children: [n.jsx("span", { className: "h-2 w-2 rounded-full bg-emerald-500" }), "偏多/积极"] })] })] }), n.jsx("div", { className: `grid grid-cols-1 gap-2.5 sm:grid-cols-2 ${r ? "xl:grid-cols-2 2xl:grid-cols-4" : "xl:grid-cols-4"}`, children: e.map((l) => {
    const o = C1(l);
    return n.jsxs("div", { className: `flex flex-col justify-between rounded-xl border p-3 transition ${o.card}`, children: [n.jsxs("div", { children: [n.jsxs("div", { className: "flex items-start justify-between gap-1.5", children: [n.jsx("button", { type: "button", onClick: () => a(l.query), className: "truncate text-left text-xs font-bold text-foreground hover:text-primary", title: `点击检索「${l.name}」相关全部资讯`, children: l.name }), n.jsxs("span", { className: `inline-flex shrink-0 items-center gap-0.5 rounded px-1.5 py-0.5 text-[9.5px] font-semibold ${o.badge}`, children: [l.status === "surging" && n.jsx(ho, { className: "h-2.5 w-2.5" }), o.label] })] }), n.jsxs("div", { className: "mt-2 flex flex-wrap items-center justify-between gap-1.5 text-[10.5px]", children: [n.jsxs("div", { className: "flex items-center gap-1.5 font-mono", children: [n.jsxs("span", { className: "font-bold text-foreground", children: [l.count_24h, " 条"] }), n.jsxs("span", { className: "text-muted-foreground", children: ["情绪 ", l.sentiment_score > 0 ? `+${l.sentiment_score}` : l.sentiment_score] })] }), l.linked_market && n.jsxs("span", { className: `inline-flex items-center gap-0.5 rounded px-1.5 py-0.2 font-mono text-[10px] font-semibold ${l.linked_market.change_pct >= 0 ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" : "bg-rose-500/15 text-rose-600 dark:text-rose-400"}`, children: [l.linked_market.name, l.linked_market.change_pct >= 0 ? n.jsx(Rr, { className: "h-2.5 w-2.5" }) : n.jsx(go, { className: "h-2.5 w-2.5" }), l.linked_market.change_pct >= 0 ? "+" : "", l.linked_market.change_pct.toFixed(2), "%"] })] }), l.top_item ? n.jsx("button", { type: "button", onClick: () => u(l.top_item.id), className: "mt-2 line-clamp-2 w-full border-t border-border/50 pt-1.5 text-left text-[11px] leading-snug text-foreground/90 hover:text-primary", children: t && l.top_item.title_zh ? l.top_item.title_zh : l.top_item.title }) : n.jsx("div", { className: "mt-2 border-t border-border/50 pt-1.5 text-[11px] text-muted-foreground", children: "近 24h 暂无显著异动" })] }), !r && n.jsxs("div", { className: "mt-2 flex items-center justify-between border-t border-border/40 pt-1.5 text-[10.5px]", children: [n.jsxs("button", { type: "button", onClick: () => a(l.query), className: "inline-flex items-center gap-0.5 text-muted-foreground hover:text-foreground", children: ["看资讯", n.jsx(fu, { className: "h-3 w-3" })] }), n.jsxs("button", { type: "button", onClick: () => s(l), className: "inline-flex items-center gap-1 rounded bg-primary/10 px-1.5 py-0.5 font-medium text-primary hover:bg-primary hover:text-primary-foreground", children: [n.jsx(Ze, { className: "h-2.5 w-2.5" }), "AI 72h 推演"] })] })] }, l.id);
  }) })] });
}
function N1({ storylines: e, pulse24h: t, categories: r, bilingualMode: u = !1, onOpenArticle: a, onSelectCategory: s, onStorylinesChanged: l }) {
  const [o, i] = b.useState(""), [m, F] = b.useState(!1), [v, g] = b.useState(""), [j, B] = b.useState(""), [x, $] = b.useState("#8b5cf6"), [p, d] = b.useState(!1), c = e.find((C) => C.id === o) || null, k = async (C) => {
    if (C.preventDefault(), !v.trim() || !j.trim()) {
      M("请填写专题名称与追踪关键词", "warning");
      return;
    }
    d(!0);
    try {
      const Q = await Z.upsertStoryline({ title: v.trim(), keywords: j.trim(), color: x });
      await l(), i(Q.storyline.id), g(""), B(""), F(!1), M(`已创建长期追踪专题《${Q.storyline.title}》`, "success");
    } catch (Q) {
      M(Q instanceof Error ? Q.message : "创建专题失败", "error");
    } finally {
      d(!1);
    }
  }, S = async (C) => {
    try {
      await Z.deleteStoryline(C), o === C && i(""), await l(), M("已移除追踪专题", "success");
    } catch (Q) {
      M(Q instanceof Error ? Q.message : "删除失败", "error");
    }
  }, w = (C) => {
    const Q = C.latest_items.slice(0, 10).map((oe, ce) => `${ce + 1}. [${ou(oe.published_at)} · ${oe.source_name}] ${oe.title} (${oe.url})`).join(`
`);
    Ge(`请针对我长期追踪的专题【${C.title}】（近 7 日共监测 ${C.total_7d} 条，24h 新增 ${C.today_count} 条，覆盖 ${C.source_count} 个信源，当前趋势：${C.trend}），为我撰写一份《7 日专题全景复盘与后续推演》：
1. 核心事件演进阶段总结
2. 关键拐点与各方博弈变化
3. 未来一周值得重点关注的潜在催化剂或风险

近期关键报道：
${Q}`, `已派发 AI 生成《${C.title}》7 日深度复盘`);
  }, _ = t?.hourly || [], T = Math.max(1, ..._.map((C) => C.total)), P = Object.entries(t?.by_category || {}).sort((C, Q) => Q[1] - C[1]), H = Math.max(1, t?.total_24h || 1);
  return n.jsxs("div", { className: "grid grid-cols-1 items-start gap-4 xl:grid-cols-12", children: [n.jsxs("div", { className: "rounded-xl border bg-card p-4 xl:col-span-8", children: [n.jsxs("div", { className: "mb-3 flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(Rr, { className: "h-4 w-4 text-primary" }), n.jsx("h2", { className: "text-sm font-semibold", children: "长期追踪专题（7 日热度演进）" }), n.jsx("span", { className: "rounded-full bg-muted px-2 py-0.5 text-[10.5px] text-muted-foreground", children: "点卡片展开 7 天全景时间线" })] }), n.jsxs("button", { type: "button", onClick: () => F((C) => !C), className: "inline-flex items-center gap-1 rounded-md border bg-background px-2.5 py-1 text-xs font-medium hover:bg-accent", children: [m ? n.jsx(pr, { className: "h-3.5 w-3.5" }) : n.jsx(Ca, { className: "h-3.5 w-3.5 text-primary" }), n.jsx("span", { children: m ? "取消" : "新建专题" })] })] }), m && n.jsxs("form", { onSubmit: (C) => void k(C), className: "mb-3 grid grid-cols-1 gap-2 rounded-lg border bg-background/80 p-3 sm:grid-cols-12", children: [n.jsx("input", { type: "text", value: v, onChange: (C) => g(C.target.value), placeholder: "专题名，如：黄金与美元走势", className: "rounded-md border bg-card px-2.5 py-1.5 text-xs sm:col-span-4" }), n.jsx("input", { type: "text", value: j, onChange: (C) => B(C.target.value), placeholder: "追踪关键词（逗号分隔），如：黄金, 美元, 美联储, gold, Fed", className: "rounded-md border bg-card px-2.5 py-1.5 text-xs sm:col-span-5" }), n.jsxs("div", { className: "flex items-center justify-end gap-1.5 sm:col-span-3", children: [n.jsx("div", { className: "flex items-center gap-1", children: ["#e11d48", "#eab308", "#8b5cf6", "#0ea5e9", "#10b981"].map((C) => n.jsx("button", { type: "button", onClick: () => $(C), className: `h-4 w-4 rounded-full ${x === C ? "ring-2 ring-foreground ring-offset-1 ring-offset-background" : ""}`, style: { backgroundColor: C } }, C)) }), n.jsx("button", { type: "submit", disabled: p, className: "rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: "追踪" })] })] }), n.jsx("div", { className: "grid grid-cols-1 gap-2.5 sm:grid-cols-2", children: e.map((C) => {
    const Q = c?.id === C.id, oe = Math.max(1, ...C.sparkline), ce = C.trend === "surging" ? { text: "升温", cls: "bg-rose-500/15 text-rose-600 dark:text-rose-400" } : C.trend === "active" ? { text: "活跃", cls: "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300" } : { text: "趋缓", cls: "bg-muted text-muted-foreground" };
    return n.jsxs("div", { onClick: () => i(Q ? "" : C.id), className: `cursor-pointer rounded-xl border p-3 transition ${Q ? "border-primary bg-primary/5 ring-1 ring-primary/25" : "bg-background/60 hover:border-primary/40"}`, children: [n.jsxs("div", { className: "flex items-start justify-between gap-2", children: [n.jsxs("div", { className: "min-w-0", children: [n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsx("span", { className: "h-2.5 w-2.5 shrink-0 rounded-full", style: { backgroundColor: C.color } }), n.jsx("span", { className: "truncate text-xs font-bold text-foreground", children: C.title })] }), n.jsxs("div", { className: "mt-1 flex items-center gap-2 text-[10.5px] text-muted-foreground", children: [n.jsxs("span", { children: ["7日 ", C.total_7d, " 条"] }), n.jsxs("span", { children: ["· 今日 ", C.today_count] }), n.jsxs("span", { children: ["· ", C.source_count, " 信源"] })] })] }), n.jsxs("div", { className: "flex shrink-0 flex-col items-end gap-1", children: [n.jsxs("span", { className: `inline-flex items-center gap-0.5 rounded px-1.5 py-0.2 text-[10px] font-semibold ${ce.cls}`, children: [C.trend === "surging" && n.jsx(ho, { className: "h-2.5 w-2.5" }), ce.text] }), n.jsx("svg", { width: "68", height: "22", viewBox: "0 0 68 22", className: "overflow-visible", children: C.sparkline.map((ue, E) => {
      const G = ue > 0 ? Math.max(3, Math.round(ue / oe * 18)) : 2, D = E === 6;
      return n.jsx("rect", { x: E * 10, y: 20 - G, width: 7, height: G, rx: 1.5, fill: C.color, fillOpacity: ue === 0 ? 0.15 : D ? 1 : 0.48 }, E);
    }) })] })] }), C.latest_items[0] && n.jsxs("div", { className: "mt-2 truncate border-t pt-1.5 text-[11px] text-muted-foreground", children: ["最新：", u && C.latest_items[0].title_zh ? C.latest_items[0].title_zh : C.latest_items[0].title] })] }, C.id);
  }) }), c && n.jsxs("div", { className: "mt-3 rounded-xl border bg-background/80 p-3.5", children: [n.jsxs("div", { className: "mb-2.5 flex flex-wrap items-center justify-between gap-2 border-b pb-2", children: [n.jsxs("div", { children: [n.jsxs("div", { className: "text-xs font-bold text-foreground", children: ["《", c.title, "》7 日演进脉络（最新 ", c.latest_items.length, " 条）"] }), n.jsxs("div", { className: "mt-0.5 text-[10.5px] text-muted-foreground", children: ["关键词：", c.keywords.slice(0, 8).join(" / ")] })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsxs("button", { type: "button", onClick: () => w(c), className: "inline-flex items-center gap-1 rounded-md bg-primary px-2.5 py-1 text-[11px] font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ze, { className: "h-3 w-3" }), "AI 7日复盘"] }), n.jsx("button", { type: "button", onClick: () => void S(c.id), className: "rounded-md border p-1 text-muted-foreground hover:border-destructive/40 hover:text-destructive", title: "删除该专题", children: n.jsx(lu, { className: "h-3.5 w-3.5" }) })] })] }), c.latest_items.length === 0 ? n.jsx("div", { className: "py-5 text-center text-xs text-muted-foreground", children: "近 7 天暂无命中该专题的报道" }) : n.jsx("ol", { className: "relative ml-2 max-h-64 space-y-1.5 overflow-y-auto border-l border-primary/35 pl-3.5", children: c.latest_items.map((C) => n.jsxs("li", { className: "relative", children: [n.jsx("span", { className: "absolute -left-[18px] top-1.5 h-2 w-2 rounded-full ring-2 ring-background", style: { backgroundColor: c.color } }), n.jsxs("button", { type: "button", onClick: () => a(C.id, c.latest_items.map((Q) => Q.id)), className: "flex w-full items-start justify-between gap-2 rounded px-1.5 py-1 text-left text-xs hover:bg-accent", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-[10px] text-muted-foreground", children: [n.jsx("span", { className: "font-mono", children: ou(C.published_at) }), n.jsx("span", { className: "font-semibold text-primary", children: C.source_name })] }), n.jsx("div", { className: "mt-0.5 line-clamp-1 text-foreground", children: u && C.title_zh ? `${C.title_zh}（${C.title}）` : C.title })] }), n.jsx(fu, { className: "mt-1 h-3 w-3 shrink-0 text-muted-foreground" })] })] }, C.id)) })] })] }), n.jsxs("div", { className: "rounded-xl border bg-card p-4 xl:col-span-4", children: [n.jsxs("div", { className: "mb-3 flex items-center justify-between", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(Gp, { className: "h-4 w-4 text-primary" }), n.jsx("h2", { className: "text-sm font-semibold", children: "24h 情报脉搏与构成" })] }), n.jsxs("span", { className: "font-mono text-[11px] text-muted-foreground", children: [t?.total_24h || 0, " 条/24h"] })] }), n.jsxs("div", { className: "rounded-lg border bg-background/60 p-2.5", children: [n.jsxs("div", { className: "mb-1 flex items-center justify-between text-[10px] text-muted-foreground", children: [n.jsxs("span", { className: "inline-flex items-center gap-1", children: [n.jsx(Ia, { className: "h-3 w-3 text-primary" }), "每小时入库节奏"] }), n.jsxs("span", { className: "flex items-center gap-2", children: [n.jsxs("span", { className: "inline-flex items-center gap-1", children: [n.jsx("span", { className: "h-2 w-2 rounded-sm bg-primary/30" }), "全部"] }), n.jsxs("span", { className: "inline-flex items-center gap-1", children: [n.jsx("span", { className: "h-2 w-2 rounded-sm bg-amber-500" }), "高信号"] })] })] }), n.jsxs("svg", { viewBox: "0 0 240 66", className: "block h-16 w-full", children: [_.map((C, Q) => {
    const oe = C.total > 0 ? Math.max(3, Math.round(C.total / T * 52)) : 1.5, ce = C.high_signal > 0 ? Math.max(3, Math.round(C.high_signal / T * 52)) : 0;
    return n.jsxs("g", { children: [n.jsxs("title", { children: [C.hour, ": 共 ", C.total, " 条（高信号 ", C.high_signal, " 条）"] }), n.jsx("rect", { x: Q * 10 + 1, y: 56 - oe, width: 7.5, height: oe, rx: 1.5, className: "fill-primary/30" }), ce > 0 && n.jsx("rect", { x: Q * 10 + 1, y: 56 - ce, width: 7.5, height: ce, rx: 1.5, fill: "#f59e0b" })] }, C.hour);
  }), n.jsx("text", { x: "2", y: "65", fontSize: "7.5", className: "fill-muted-foreground", children: _[0]?.hour || "-24h" }), n.jsx("text", { x: "112", y: "65", fontSize: "7.5", className: "fill-muted-foreground", children: _[12]?.hour || "-12h" }), n.jsx("text", { x: "216", y: "65", fontSize: "7.5", className: "fill-muted-foreground", children: "现在" })] })] }), n.jsx("div", { className: "mt-3 space-y-1.5", children: P.slice(0, 6).map(([C, Q]) => {
    const oe = Math.max(4, Math.round(Q / H * 100)), ce = r.find((ue) => ue.id === C)?.label || Qt(C);
    return n.jsxs("button", { type: "button", onClick: () => s(C), className: "group block w-full text-left", children: [n.jsxs("div", { className: "mb-0.5 flex items-center justify-between text-[11px]", children: [n.jsxs("span", { className: "flex items-center gap-1.5 text-foreground/90 group-hover:text-primary", children: [n.jsx("span", { className: "h-2 w-2 rounded-full", style: { backgroundColor: Wt(C) } }), ce] }), n.jsxs("span", { className: "font-mono text-[10.5px] text-muted-foreground", children: [Q, " (", oe, "%)"] })] }), n.jsx("div", { className: "h-1.5 w-full overflow-hidden rounded-full bg-muted", children: n.jsx("div", { className: "h-full rounded-full transition-all", style: { width: `${oe}%`, backgroundColor: Wt(C) } }) })] }, C);
  }) })] })] });
}
const B1 = ["M 42 104 L 78 80 L 116 74 L 154 62 L 198 54 L 240 60 L 272 72 L 296 86 L 282 102 L 314 114 L 304 134 L 278 156 L 266 176 L 252 192 L 240 198 L 222 194 L 214 206 L 226 226 L 242 238 L 256 244 L 246 250 L 226 244 L 204 226 L 184 210 L 166 198 L 150 176 L 138 150 L 122 132 L 98 118 L 62 118 Z", "M 326 36 L 368 24 L 414 34 L 420 62 L 392 84 L 360 98 L 336 82 L 324 58 Z", "M 250 218 L 274 218 L 280 225 L 256 226 Z", "M 258 254 L 292 252 L 324 264 L 358 282 L 372 308 L 356 346 L 332 378 L 310 412 L 292 426 L 282 414 L 284 378 L 274 340 L 258 308 L 250 278 Z", "M 464 116 L 478 110 L 486 124 L 482 138 L 466 138 Z", "M 508 98 L 524 68 L 552 54 L 570 64 L 564 96 L 548 112 L 534 104 L 522 114 Z", "M 462 162 L 474 146 L 494 134 L 518 124 L 546 126 L 568 134 L 580 152 L 566 168 L 550 166 L 544 178 L 532 174 L 526 160 L 514 162 L 510 174 L 498 166 L 482 174 L 462 174 Z", "M 462 186 L 504 182 L 548 188 L 578 196 L 594 224 L 614 246 L 604 268 L 582 296 L 574 334 L 550 374 L 526 382 L 510 356 L 498 314 L 486 278 L 456 266 L 444 238 L 448 208 Z", "M 594 316 L 604 312 L 604 344 L 592 348 Z", "M 578 186 L 612 184 L 642 200 L 656 222 L 634 246 L 604 248 L 588 224 Z", "M 568 128 L 586 86 L 638 66 L 714 56 L 802 60 L 882 74 L 932 94 L 910 118 L 876 122 L 856 146 L 844 168 L 838 184 L 826 178 L 822 198 L 808 220 L 792 232 L 774 234 L 768 258 L 756 262 L 746 238 L 732 224 L 712 256 L 696 254 L 682 222 L 660 212 L 638 196 L 606 182 L 578 172 Z", "M 824 220 L 830 220 L 828 232 L 822 232 Z M 824 242 L 836 248 L 834 268 L 822 260 Z", "M 862 146 L 874 150 L 870 168 L 856 184 L 846 182 L 854 166 Z", "M 754 270 L 778 282 L 814 288 L 842 288 L 836 296 L 796 296 L 766 286 Z", "M 786 318 L 826 308 L 866 314 L 896 340 L 892 374 L 862 394 L 820 388 L 786 370 L 778 342 Z M 916 382 L 932 374 L 936 396 L 918 408 Z"];
function vs(e) {
  switch (e) {
    case "critical":
      return { fill: "#e11d48", ring: "rgba(225, 29, 72, 0.32)", badge: "bg-rose-500/15 text-rose-600 dark:text-rose-400 border-rose-500/30", label: "高危冲突" };
    case "elevated":
      return { fill: "#f59e0b", ring: "rgba(245, 158, 11, 0.32)", badge: "bg-amber-500/15 text-amber-700 dark:text-amber-300 border-amber-500/30", label: "宏观/地缘" };
    case "tech":
      return { fill: "#8b5cf6", ring: "rgba(139, 92, 246, 0.30)", badge: "bg-violet-500/15 text-violet-600 dark:text-violet-400 border-violet-500/30", label: "AI/科技" };
    default:
      return { fill: "#10b981", ring: "rgba(16, 185, 129, 0.28)", badge: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400 border-emerald-500/30", label: "常规关注" };
  }
}
function x0({ hotspots: e, arcs: t = [], indices: r, bilingualMode: u = !1, onOpenArticle: a, onSearchRegion: s }) {
  const [l, o] = b.useState("all"), i = e.filter((x) => x.count > 0), m = l === "all" ? e : e.filter((x) => x.count === 0 || x.severity === l), [F, v] = b.useState("");
  b.useEffect(() => {
    !F && i.length > 0 && v(i[0].id);
  }, [i, F]);
  const g = e.find((x) => x.id === F) || i[0] || e[0] || null, j = b.useMemo(() => new Map(e.map((x) => [x.id, x])), [e]), B = (x) => {
    const $ = x.items.slice(0, 6).map((p, d) => `${d + 1}. [${p.source_name}] ${p.title} (${p.url})`).join(`
`);
    Ge(`请针对全球态势热点地区【${x.name}（${x.region}）】，结合以下最新多源情报（共 ${x.count} 条，高信号 ${x.high_signal_count} 条，冲突信号 ${x.conflict_count} 条）输出一份精炼的态势研判：
1. 当前最核心事态进展
2. 背后的地缘/经济/技术逻辑
3. 未来 24-72 小时值得盯紧的风向标

近期关键报道：
${$}`, `已派发 AI 研判「${x.name}」地区局势`);
  };
  return n.jsxs("div", { className: "rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "mb-3 flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(fo, { className: "h-4 w-4 text-primary" }), n.jsx("h2", { className: "text-sm font-semibold", children: "全球地理态势与风险温度计" }), n.jsxs("span", { className: "rounded-full bg-muted px-2 py-0.5 text-[10.5px] text-muted-foreground", children: [i.length, " 个热点区 · ", t.length, " 条联动弧线"] })] }), n.jsx("div", { className: "flex flex-wrap items-center gap-1 text-[10.5px]", children: [{ id: "all", label: "全部图层", dot: "" }, { id: "critical", label: "冲突/高危", dot: "bg-rose-500" }, { id: "elevated", label: "宏观/地缘", dot: "bg-amber-500" }, { id: "tech", label: "AI/科技", dot: "bg-violet-500" }].map((x) => n.jsxs("button", { type: "button", onClick: () => o(x.id), className: `inline-flex items-center gap-1 rounded-md px-2 py-0.5 transition ${l === x.id ? "bg-primary font-medium text-primary-foreground" : "bg-muted/70 text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: [x.dot && n.jsx("span", { className: `h-1.5 w-1.5 rounded-full ${x.dot}` }), x.label] }, x.id)) })] }), n.jsxs("div", { className: "grid grid-cols-1 gap-4 xl:grid-cols-12", children: [n.jsxs("div", { className: "space-y-3 xl:col-span-7", children: [n.jsx("div", { className: "relative overflow-hidden rounded-xl border bg-sidebar/70", children: n.jsxs("svg", { viewBox: "0 0 1000 450", className: "block h-auto w-full select-none", role: "img", "aria-label": "全球热点地理态势图", children: [n.jsxs("g", { stroke: "currentColor", strokeOpacity: "0.065", strokeWidth: "1", children: [[75, 150, 225, 300, 375].map((x) => n.jsx("line", { x1: "0", y1: x, x2: "1000", y2: x, strokeDasharray: x === 225 ? "2 3" : "4 6", strokeOpacity: x === 225 ? "0.14" : "0.065" }, `h-${x}`)), [125, 250, 375, 500, 625, 750, 875].map((x) => n.jsx("line", { x1: x, y1: "0", x2: x, y2: "450", strokeDasharray: "4 6" }, `v-${x}`))] }), n.jsx("g", { className: "fill-muted-foreground/15 stroke-muted-foreground/30", strokeWidth: "1.1", children: B1.map((x, $) => n.jsx("path", { d: x, strokeLinejoin: "round" }, $)) }), t.map((x) => {
    const $ = j.get(x.from), p = j.get(x.to);
    if (!$ || !p || l !== "all" && $.severity !== l && p.severity !== l) return null;
    const d = ($.x + p.x) / 2, c = Math.hypot(p.x - $.x, p.y - $.y), k = Math.max(18, ($.y + p.y) / 2 - Math.min(72, c * 0.22)), S = x.conflict > 0, w = g?.id === $.id || g?.id === p.id;
    return n.jsx("path", { d: `M ${$.x} ${$.y} Q ${d} ${k} ${p.x} ${p.y}`, fill: "none", stroke: S ? "#e11d48" : "#0ea5e9", strokeOpacity: w ? 0.72 : 0.34, strokeWidth: w ? 1.8 : 1.15, strokeDasharray: "4 4" }, `${x.from}-${x.to}`);
  }), m.map((x) => {
    if (x.count === 0) return n.jsx("circle", { cx: x.x, cy: x.y, r: 2.5, className: "fill-muted-foreground/25" }, x.id);
    const $ = vs(x.severity), p = g?.id === x.id, d = Math.max(5.5, Math.min(12.5, 4.5 + Math.sqrt(x.count) * 1.4));
    return n.jsxs("g", { onClick: () => v(x.id), className: "cursor-pointer", children: [(x.severity === "critical" || p) && n.jsx("circle", { cx: x.x, cy: x.y, r: d + 7.5, fill: $.ring, className: x.severity === "critical" ? "animate-pulse" : "" }), n.jsx("circle", { cx: x.x, cy: x.y, r: d, fill: $.fill, stroke: p ? "#ffffff" : "rgba(255,255,255,0.7)", strokeWidth: p ? 2.4 : 1.2 }), n.jsx("text", { x: x.x, y: x.y + 3.2, textAnchor: "middle", fontSize: "8.8", fontWeight: "700", fill: "#ffffff", children: x.count > 99 ? "99" : x.count }), n.jsx("text", { x: x.x, y: x.y - d - 5, textAnchor: "middle", fontSize: "10.2", fontWeight: p ? "700" : "500", className: "fill-foreground", children: x.name.split(" / ")[0] })] }, x.id);
  })] }) }), r && n.jsx("div", { className: "grid grid-cols-1 gap-2.5 sm:grid-cols-3", children: [{ key: "geo", data: r.geopolitical, bar: "bg-rose-500", text: "text-rose-600 dark:text-rose-400" }, { key: "mkt", data: r.market, bar: "bg-amber-500", text: "text-amber-600 dark:text-amber-400" }, { key: "tech", data: r.tech, bar: "bg-violet-500", text: "text-violet-600 dark:text-violet-400" }].map(({ key: x, data: $, bar: p, text: d }) => n.jsxs("div", { className: "rounded-lg border bg-background/60 p-2.5", children: [n.jsxs("div", { className: "flex items-center justify-between text-[11px]", children: [n.jsx("span", { className: "font-medium text-foreground", children: $.label }), n.jsx("span", { className: `font-mono font-bold ${d}`, children: $.score })] }), n.jsx("div", { className: "mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-muted", children: n.jsx("div", { className: `h-full rounded-full transition-all ${p}`, style: { width: `${$.score}%` } }) }), n.jsxs("div", { className: "mt-1 flex items-center justify-between text-[10px] text-muted-foreground", children: [n.jsx("span", { className: "truncate", children: $.detail }), n.jsx("span", { className: "ml-1 shrink-0 font-medium", children: $.level })] })] }, x)) })] }), n.jsx("div", { className: "flex flex-col rounded-xl border bg-background/60 p-3.5 xl:col-span-5", children: g ? n.jsxs(n.Fragment, { children: [n.jsxs("div", { className: "mb-2.5 flex flex-wrap items-center justify-between gap-2 border-b pb-2.5", children: [n.jsxs("div", { className: "min-w-0", children: [n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsx("span", { className: "truncate text-sm font-bold text-foreground", children: g.name }), n.jsx("span", { className: `rounded-full border px-1.5 py-0.2 text-[10px] font-medium ${vs(g.severity).badge}`, children: vs(g.severity).label })] }), n.jsxs("div", { className: "mt-0.5 text-[11px] text-muted-foreground", children: ["48h 去重 ", g.count, " 条 · 高信号 ", g.high_signal_count, " · 冲突信号", " ", g.conflict_count] })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsxs("button", { type: "button", onClick: () => s(g.query), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-[11px] hover:bg-accent", children: [n.jsx(Tr, { className: "h-3 w-3" }), "检索全库"] }), n.jsxs("button", { type: "button", onClick: () => B(g), className: "inline-flex items-center gap-1 rounded-md bg-primary px-2 py-1 text-[11px] font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ze, { className: "h-3 w-3" }), "AI 研判"] })] })] }), n.jsx("div", { className: "mb-2.5 flex flex-wrap gap-1", children: i.slice(0, 8).map((x) => n.jsxs("button", { type: "button", onClick: () => v(x.id), className: `rounded-md px-2 py-0.5 text-[10.5px] transition ${g.id === x.id ? "bg-primary font-medium text-primary-foreground" : "bg-muted text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: [x.name.split(" / ")[0], " (", x.count, ")"] }, x.id)) }), n.jsx("div", { className: "flex-1 space-y-1.5 overflow-y-auto pr-0.5", style: { maxHeight: 270 }, children: g.items.length === 0 ? n.jsx("div", { className: "py-10 text-center text-xs text-muted-foreground", children: "该地区暂无最新报道" }) : g.items.map((x) => n.jsxs("button", { type: "button", onClick: () => a(x.id, g.items.map(($) => $.id)), className: "group flex w-full items-start justify-between gap-2 rounded-lg border bg-card/80 p-2 text-left transition hover:border-primary/40", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsx("div", { className: "line-clamp-2 text-xs font-medium leading-snug text-foreground group-hover:text-primary", children: x.title }), u && x.title_zh && n.jsx("div", { className: "mt-0.5 line-clamp-1 text-[11px] text-primary/85", children: x.title_zh }), n.jsxs("div", { className: "mt-1 flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground", children: [n.jsx("span", { className: "h-1.5 w-1.5 rounded-full", style: { backgroundColor: Wt(x.source_category) } }), n.jsx("span", { children: x.source_name }), x.dup_count && x.dup_count > 1 && n.jsxs("span", { className: "rounded bg-primary/10 px-1 text-[9.5px] font-medium text-primary", children: ["+", x.dup_count - 1, " 源同报"] }), n.jsxs("span", { children: ["· ", Qt(x.source_category)] }), n.jsxs("span", { children: ["· ", rt(x.published_at)] })] })] }), n.jsx(fu, { className: "mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground group-hover:text-primary" })] }, x.id)) })] }) : n.jsx("div", { className: "flex flex-1 items-center justify-center text-xs text-muted-foreground", children: "暂无地理情报节点" }) })] })] });
}
function Oi(e) {
  return e === 1 ? { text: "T1 权威", cls: "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300" } : e === 3 ? { text: "T3 社区", cls: "bg-muted text-muted-foreground" } : { text: "T2 主流", cls: "bg-sky-500/15 text-sky-700 dark:text-sky-300" };
}
function A1({ overview: e, refreshingAll: t, refreshingMarkets: r, maxTier: u, bilingualMode: a, onChangeMaxTier: s, onRefreshAll: l, onRefreshMarkets: o, onRefreshSource: i, onOpenArticle: m, onJumpToView: F, onOpenSourceStudio: v, onRemoveMutedTerm: g, onOverviewChanged: j, onOpenEntity: B }) {
  const [x, $] = b.useState("all"), [p, d] = b.useState({}), [c, k] = b.useState(""), [S, w] = b.useState(!1);
  if (!e) return n.jsxs("div", { className: "flex h-full items-center justify-center text-muted-foreground", children: [n.jsx(Pe, { className: "mr-2 h-4 w-4 animate-spin" }), n.jsx("span", { className: "text-sm", children: "正在加载实时情报态势…" })] });
  const { stats: _, clusters: T, high_signal: P, breaking: H = [], executive_bullets: C = [], markets: Q, geo_hotspots: oe = [], geo_arcs: ce = [], indices: ue, storylines: E = [], pulse_24h: G, top_entities: D = [], sector_matrix: R = [], boards: O, sources_health: I, radars: te, categories: re, muted_terms: fe = [] } = e, se = x === "all" ? O : O.filter((h) => h.source.category === x), ge = te.filter((h) => h.enabled), Ae = Math.max(1, ...ge.map((h) => h.hit_count || 0)), Oe = async (h) => {
    d((K) => ({ ...K, [h]: !0 }));
    try {
      await i(h);
    } finally {
      d((K) => ({ ...K, [h]: !1 }));
    }
  }, Ee = async (h) => {
    const K = h.title.replace(/[^\p{L}\p{N}\u4e00-\u9fff\s]+/gu, " ").split(/\s+/).filter((ee) => ee.length >= 2).slice(0, 6);
    try {
      await Z.upsertStoryline({ title: h.title.slice(0, 28), description: `从跨源共振热点钉选（覆盖 ${h.sources.join("、")}）`, keywords: K.length > 0 ? K : [h.title.slice(0, 12)], color: Wt(h.category) }), await j(), M("已钉选为长期 7 日追踪专题", "success");
    } catch (ee) {
      M(ee instanceof Error ? ee.message : "钉选失败", "error");
    }
  }, _e = (h) => {
    const K = h.items.map((J, ut) => `${ut + 1}. [${J.source_name}${J.perspective ? ` · ${J.perspective}` : ""}] ${J.title} (${J.url})`).join(`
`), ee = h.perspectives?.length ? `视角构成：${h.perspectives.map((J) => `${J.label} ${J.pct}%`).join(" / ")}（${h.blindspot?.text || ""}）` : "";
    Ge(`全网共有 ${h.source_count} 个信源正在共振报道同一热点事件《${h.title}》（热度分 ${h.heat_score}）。${ee}
请帮我做 Ground News 风格的多视角立场比对与事实核查，输出：
1. 核心事实还原与时间线
2. 各阵营/信源立场对比矩阵（表格式呈现关注点与叙事差异）
3. 报道盲区、潜在偏见与核查结论
4. 背后行业/市场/地缘连锁影响判断

关联报道列表：
${K}`, "已将多视角共振热点发送给 AI 做立场矩阵与事实核查");
  }, Se = async () => {
    w(!0);
    try {
      await Z.generateBrief({ hours: 24 }), M("今日结构化简报已生成", "success"), F("briefs");
    } catch (h) {
      M(h instanceof Error ? h.message : "生成简报失败", "error");
    } finally {
      w(!1);
    }
  }, be = () => {
    Ge('请先阅读 news-studio 的 SKILL.md，调用 `news_overview` 与 `news_list_items`（重点覆盖 `category: "world"` 全球与地缘大事、`category: "finance"` 宏观经济与金融市场，以及高信号战争/地缘与宏观雷达命中），为我撰写一份《全球重大局势、冲突与宏观经济深度专报》（1. 重大地缘/冲突突发进展 2. 全球央行、美债、原油黄金与金融市场异动 3. 连锁影响与风控提示，附原始链接），完成后务必调用 `news_save_brief` 写入简报中心！', "已派发 AI 撰写全球局势与宏观经济专报");
  }, A = () => {
    Ge("请先阅读 news-studio 的 SKILL.md，调用 `news_overview` 和 `news_list_items`（近 24 小时高信号与重点条目），为我撰写一份高信噪比的《今日中英双语情报每日简报》（按跨源共振大事、AI 与技术突破、安全与市场异动分组，附原文链接与关键洞察），完成后务必调用 `news_save_brief` 写入简报中心！", "已派发 AI 智能体撰写今日深度简报");
  };
  return n.jsx("div", { className: "h-full w-full overflow-y-auto px-4 pb-24 pt-3", children: n.jsxs("div", { className: "w-full space-y-4", children: [n.jsx(p0, { quotes: Q?.quotes || [], breaking: H, bilingualMode: a, refreshingMarkets: r, onRefreshMarkets: o, onSearchQuery: (h) => F("reader", { view: "all", query: h }), onOpenBreaking: (h, K) => m(h, K) }), n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex flex-wrap items-center gap-1.5 text-xs", children: [n.jsxs("span", { className: "inline-flex items-center gap-1 text-[11px] text-muted-foreground", children: [n.jsx(s0, { className: "h-3.5 w-3.5 text-primary" }), "信源权威分级："] }), [{ tier: 0, label: "全部信源 (T1-T3)" }, { tier: 2, label: "仅看权威与主流 (T1+T2)" }, { tier: 1, label: "仅看 T1 官方/机构" }].map((h) => n.jsx("button", { type: "button", onClick: () => s(h.tier), className: `rounded-md border px-2 py-0.5 text-[11px] transition ${u === h.tier ? "border-primary bg-primary font-medium text-primary-foreground" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: h.label }, h.tier))] }), fe.length > 0 && n.jsxs("div", { className: "flex flex-wrap items-center gap-1 text-[11px]", children: [n.jsxs("span", { className: "inline-flex items-center gap-1 text-muted-foreground", children: [n.jsx(Fl, { className: "h-3 w-3" }), "已静音："] }), fe.map((h) => n.jsxs("button", { type: "button", onClick: () => g(h), title: "点击解除静音", className: "inline-flex items-center gap-1 rounded-full border bg-muted px-2 py-0.2 text-[10.5px] text-muted-foreground hover:border-destructive/40 hover:text-destructive", children: [h, n.jsx(pr, { className: "h-2.5 w-2.5" })] }, h))] })] }), _.total_items === 0 && n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-3 rounded-xl border border-primary/30 bg-primary/5 p-4", children: [n.jsxs("div", { children: [n.jsx("div", { className: "text-sm font-semibold text-foreground", children: "欢迎来到 Astmora 情报资讯台（Signal Studio）" }), n.jsxs("div", { className: "mt-0.5 text-xs text-muted-foreground", children: ["已预装 ", _.enabled_sources, " 个精选全球与中文信源及 4 套默认主题雷达。点击右侧按钮立即抓取首批实时热榜与资讯，或打开信源工坊自定义订阅包/代理/Mesh 出口。"] })] }), n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx("button", { type: "button", onClick: v, className: "rounded-lg border bg-card px-3 py-1.5 text-xs font-medium hover:bg-accent", children: "配置信源/代理" }), n.jsxs("button", { type: "button", disabled: t, onClick: l, className: "inline-flex items-center gap-1.5 rounded-lg bg-primary px-3.5 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-60", children: [n.jsx(Dt, { className: `h-3.5 w-3.5 ${t ? "animate-spin" : ""}` }), t ? "正在并发抓取..." : "立即抓取全部信源"] })] })] }), n.jsxs("div", { className: "grid grid-cols-2 gap-3 lg:grid-cols-5", children: [n.jsxs("button", { type: "button", onClick: () => F("reader", { view: "today" }), className: "rounded-xl border bg-card p-3.5 text-left transition hover:border-primary/40", children: [n.jsxs("div", { className: "flex items-center justify-between text-xs text-muted-foreground", children: [n.jsx("span", { children: "24h 新增资讯" }), n.jsx(Ia, { className: "h-4 w-4 text-primary" })] }), n.jsxs("div", { className: "mt-1.5 flex items-baseline gap-2", children: [n.jsx("span", { className: "text-2xl font-bold tracking-tight", children: _.today_items }), n.jsxs("span", { className: "text-[11px] text-muted-foreground", children: ["未读 ", _.unread_items] })] })] }), n.jsxs("button", { type: "button", onClick: () => F("reader", { view: "high_signal" }), className: "rounded-xl border bg-card p-3.5 text-left transition hover:border-amber-500/40", children: [n.jsxs("div", { className: "flex items-center justify-between text-xs text-muted-foreground", children: [n.jsx("span", { children: "高信号雷达命中" }), n.jsx(cn, { className: "h-4 w-4 text-amber-500" })] }), n.jsxs("div", { className: "mt-1.5 flex items-baseline gap-2", children: [n.jsx("span", { className: "text-2xl font-bold tracking-tight text-amber-600 dark:text-amber-400", children: _.high_signal_items }), n.jsxs("span", { className: "text-[11px] text-muted-foreground", children: ["未读 ", _.unread_high_signal] })] })] }), n.jsxs("div", { className: "rounded-xl border bg-card p-3.5", children: [n.jsxs("div", { className: "flex items-center justify-between text-xs text-muted-foreground", children: [n.jsx("span", { children: "跨源共振事件" }), n.jsx(su, { className: "h-4 w-4 text-violet-500" })] }), n.jsxs("div", { className: "mt-1.5 flex items-baseline gap-2", children: [n.jsx("span", { className: "text-2xl font-bold tracking-tight text-violet-600 dark:text-violet-400", children: T.length }), n.jsx("span", { className: "text-[11px] text-muted-foreground", children: "48h 自动去重聚类" })] })] }), n.jsxs("button", { type: "button", onClick: () => F("library"), className: "rounded-xl border bg-card p-3.5 text-left transition hover:border-primary/40", children: [n.jsxs("div", { className: "flex items-center justify-between text-xs text-muted-foreground", children: [n.jsx("span", { children: "收藏与精华摘录" }), n.jsx(_r, { className: "h-4 w-4 text-amber-500" })] }), n.jsxs("div", { className: "mt-1.5 flex items-baseline gap-2", children: [n.jsx("span", { className: "text-2xl font-bold tracking-tight", children: _.starred_items }), n.jsxs("span", { className: "text-[11px] text-muted-foreground", children: ["摘录 ", _.snippet_count, " · 简报 ", _.brief_count] })] })] }), n.jsxs("button", { type: "button", onClick: v, className: "col-span-2 rounded-xl border bg-card p-3.5 text-left transition hover:border-primary/40 lg:col-span-1", children: [n.jsxs("div", { className: "flex items-center justify-between text-xs text-muted-foreground", children: [n.jsx("span", { children: "信源采集健康度" }), I.error > 0 ? n.jsx(Li, { className: "h-4 w-4 text-destructive" }) : n.jsx(Rr, { className: "h-4 w-4 text-emerald-500" })] }), n.jsxs("div", { className: "mt-1.5 flex items-baseline gap-2", children: [n.jsxs("span", { className: "text-2xl font-bold tracking-tight", children: [I.healthy, "/", I.enabled] }), n.jsx("span", { className: "text-[11px] text-muted-foreground", children: I.error > 0 ? `${I.error} 异常` : "运行正常" })] })] })] }), oe.length > 0 && n.jsx(x0, { hotspots: oe, arcs: ce, indices: ue, bilingualMode: a, onOpenArticle: (h, K) => m(h, K), onSearchRegion: (h) => F("reader", { view: "all", query: h }) }), n.jsxs("div", { className: "rounded-xl border bg-card px-4 py-3", children: [n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-3", children: [n.jsxs("div", { className: "flex items-center gap-2.5", children: [n.jsx("div", { className: "flex h-8 w-8 items-center justify-center rounded-lg bg-primary/15 text-primary", children: n.jsx(Ze, { className: "h-4 w-4" }) }), n.jsxs("div", { children: [n.jsx("div", { className: "text-xs font-semibold text-foreground", children: "今日 30 秒情报速览 & 每日简报（Signal → Brief → Action）" }), n.jsx("div", { className: "text-[11px] text-muted-foreground", children: e.latest_brief ? `最新简报：《${e.latest_brief.title}》（${rt(e.latest_brief.created_at)}）` : "自动提炼全网最高共振与高信号焦点，支持离线秒出、语音早报与 AI 双语深撰" })] })] }), n.jsxs("div", { className: "flex flex-wrap items-center gap-2", children: [e.latest_brief && n.jsx("button", { type: "button", onClick: () => F("briefs"), className: "rounded-lg border px-2.5 py-1.5 text-xs hover:bg-accent", children: "查看最新简报" }), n.jsxs("button", { type: "button", disabled: S, onClick: () => void Se(), className: "inline-flex items-center gap-1 rounded-lg border bg-background px-3 py-1.5 text-xs font-medium hover:bg-accent disabled:opacity-50", children: [S && n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }), "离线秒出今日简报"] }), n.jsx("button", { type: "button", onClick: be, className: "inline-flex items-center gap-1 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-1.5 text-xs font-medium text-rose-600 hover:bg-rose-500 hover:text-white dark:text-rose-400 dark:hover:text-white", children: "全球大事 & 经济专报" }), n.jsxs("button", { type: "button", onClick: A, className: "inline-flex items-center gap-1 rounded-lg bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ze, { className: "h-3.5 w-3.5" }), "AI 全领域双语早报"] })] })] }), C.length > 0 && n.jsx("div", { className: "mt-2.5 grid grid-cols-1 gap-2 border-t pt-2.5 lg:grid-cols-3", children: C.map((h, K) => n.jsxs("button", { type: "button", onClick: () => m(h.id, C.map((ee) => ee.id)), className: "group flex items-start gap-2 rounded-lg bg-muted/45 px-2.5 py-2 text-left transition hover:bg-accent", children: [n.jsx("span", { className: "mt-0.5 inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-primary/15 font-mono text-[10px] font-bold text-primary", children: K + 1 }), n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsx("div", { className: "line-clamp-1 text-xs font-medium text-foreground group-hover:text-primary", children: h.title }), n.jsxs("div", { className: "mt-0.5 flex items-center gap-1.5 text-[10px] text-muted-foreground", children: [n.jsx("span", { className: "rounded bg-primary/10 px-1 text-primary", children: h.tag }), n.jsx("span", { className: "truncate", children: h.source })] })] })] }, h.id)) })] }), D.length > 0 && B && n.jsxs("div", { className: "flex flex-wrap items-center gap-1.5 rounded-xl border bg-card/80 px-3.5 py-2", children: [n.jsxs("span", { className: "inline-flex items-center gap-1 text-[11px] font-semibold text-foreground", children: [n.jsx(mr, { className: "h-3.5 w-3.5 text-primary" }), "热议实体图谱:"] }), D.slice(0, 9).map((h) => n.jsxs("button", { type: "button", onClick: () => B(h.id), className: "inline-flex items-center gap-1.5 rounded-full border bg-background px-2.5 py-0.5 text-[11px] transition hover:border-primary hover:text-primary", title: `${h.label} · 提及 ${h.mentions_7d} 次 · ${h.sentiment.label}`, children: [n.jsx("span", { className: `h-1.5 w-1.5 rounded-full ${h.sentiment.score >= 15 ? "bg-emerald-500" : h.sentiment.score <= -15 ? "bg-rose-500" : "bg-slate-400"}` }), n.jsx("span", { className: "font-medium", children: h.label.split(" / ")[0] }), n.jsx("span", { className: "font-mono text-[10px] text-muted-foreground", children: h.mentions_7d })] }, h.id)), n.jsx("button", { type: "button", onClick: () => B(D[0].id), className: "ml-auto text-[11px] font-medium text-primary hover:underline", children: "进入完整关系图谱 →" })] }), n.jsx(N1, { storylines: E, pulse24h: G, categories: re, bilingualMode: a, onOpenArticle: (h, K) => m(h, K), onSelectCategory: (h) => F("reader", { view: "all", category: h }), onStorylinesChanged: j }), n.jsx(f0, { sectors: R, bilingualMode: a, onOpenArticle: (h) => m(h), onDrillQuery: (h) => F("reader", { view: "all", query: h }) }), n.jsxs("div", { className: "grid grid-cols-1 items-start gap-4 xl:grid-cols-12", children: [n.jsxs("div", { className: "space-y-4 xl:col-span-6 2xl:col-span-5", children: [n.jsxs("div", { className: "rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "mb-3 flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(su, { className: "h-4 w-4 text-violet-500" }), n.jsx("h2", { className: "text-sm font-semibold", children: "全网跨源共振热点" }), n.jsx("span", { className: "rounded-full bg-muted px-2 py-0.5 text-[11px] text-muted-foreground", children: "SimHash 聚类" })] }), n.jsx("span", { className: "text-[11px] text-muted-foreground", children: "≥2 独立信源共报自动汇聚" })] }), T.length === 0 ? n.jsx("div", { className: "rounded-lg border border-dashed py-6 text-center text-xs text-muted-foreground", children: "暂无跨源共振事件。抓取更多信源后，多平台共同关注的热点会自动聚合于此。" }) : n.jsx("div", { className: "space-y-2.5", children: T.slice(0, 6).map((h) => {
    const K = c === h.id;
    return n.jsxs("div", { className: "rounded-lg border bg-background/60 p-3 transition hover:border-primary/40", children: [n.jsxs("div", { className: "flex items-start justify-between gap-2", children: [n.jsx("button", { type: "button", onClick: () => m(h.primary_item_id), className: "text-left text-[13px] font-semibold leading-snug text-foreground hover:text-primary", children: h.title }), n.jsxs("div", { className: "flex shrink-0 items-center gap-1.5", children: [n.jsxs("span", { className: "rounded-full bg-violet-500/15 px-2 py-0.5 text-[11px] font-semibold text-violet-600 dark:text-violet-400", children: [h.source_count, " 源共振"] }), n.jsxs("span", { className: "rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground", children: ["热度 ", h.heat_score] })] })] }), h.summary && n.jsx("p", { className: "mt-1 line-clamp-2 text-xs text-muted-foreground", children: h.summary }), h.perspectives && h.perspectives.length > 0 && n.jsxs("div", { className: "mt-2 space-y-1", children: [n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-1.5 text-[10px]", children: [n.jsx("div", { className: "flex flex-wrap items-center gap-1.5", children: h.perspectives.map((ee) => n.jsxs("span", { className: "inline-flex items-center gap-1 text-muted-foreground", children: [n.jsx("span", { className: "h-1.5 w-1.5 rounded-full", style: { backgroundColor: ee.color } }), ee.short, " ", ee.pct, "%"] }, ee.id)) }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [h.sentiment && n.jsx("span", { className: `rounded px-1.5 py-0.2 font-medium ${h.sentiment.score >= 18 ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" : h.sentiment.score <= -18 ? "bg-rose-500/15 text-rose-600 dark:text-rose-400" : "bg-muted text-muted-foreground"}`, children: h.sentiment.label }), h.blindspot && n.jsx("span", { className: `rounded px-1.5 py-0.2 font-medium ${h.blindspot.level === "blindspot" ? "bg-amber-500/15 text-amber-700 dark:text-amber-300" : h.blindspot.level === "notice" ? "bg-sky-500/15 text-sky-700 dark:text-sky-300" : "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"}`, children: h.blindspot.text })] })] }), n.jsx("div", { className: "flex h-1.5 w-full overflow-hidden rounded-full bg-muted/60", children: h.perspectives.map((ee) => n.jsx("div", { title: `${ee.label}: ${ee.count} 篇 (${ee.pct}%)`, style: { width: `${ee.pct}%`, backgroundColor: ee.color } }, ee.id)) })] }), n.jsxs("div", { className: "mt-2 flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex flex-wrap items-center gap-1", children: [h.sources.map((ee) => n.jsx("span", { className: "rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground", children: ee }, ee)), n.jsxs("span", { className: "text-[10px] text-muted-foreground", children: ["· ", rt(h.latest_at)] })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsxs("button", { type: "button", onClick: () => void Ee(h), className: "inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground", title: "将该热点钉选为 7 日长期追踪专题", children: [n.jsx(a0, { className: "h-3 w-3" }), "追踪"] }), n.jsxs("button", { type: "button", onClick: () => k(K ? "" : h.id), className: "inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground", children: [n.jsx(Ra, { className: "h-3 w-3" }), K ? "收起时间线" : `演进时间线 (${h.items.length})`] }), n.jsxs("button", { type: "button", onClick: () => _e(h), className: "inline-flex items-center gap-1 rounded bg-primary/10 px-2 py-0.5 text-[11px] font-medium text-primary hover:bg-primary hover:text-primary-foreground", children: [n.jsx(Ze, { className: "h-3 w-3" }), "立场矩阵 & 核查"] })] })] }), K && n.jsxs("div", { className: "mt-2.5 border-t pt-2.5", children: [n.jsx("div", { className: "mb-1.5 text-[10.5px] font-semibold text-muted-foreground", children: "事件演进时间线（按报道时间由早到晚）" }), n.jsx("ol", { className: "relative ml-2 space-y-2 border-l border-primary/35 pl-3.5", children: [...h.items].sort((ee, J) => (ee.published_at || 0) - (J.published_at || 0)).map((ee) => n.jsxs("li", { className: "relative", children: [n.jsx("span", { className: "absolute -left-[18px] top-1.5 h-2 w-2 rounded-full bg-primary ring-2 ring-background" }), n.jsxs("button", { type: "button", onClick: () => m(ee.id, h.items.map((J) => J.id)), className: "flex w-full items-start justify-between gap-2 rounded px-1.5 py-1 text-left text-xs hover:bg-accent", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-[10px] text-muted-foreground", children: [n.jsx("span", { className: "font-mono", children: ou(ee.published_at) }), n.jsx("span", { className: "font-semibold text-primary", children: ee.source_name })] }), n.jsx("div", { className: "mt-0.5 line-clamp-2 text-foreground", children: ee.title })] }), n.jsx(fu, { className: "mt-1 h-3 w-3 shrink-0 text-muted-foreground" })] })] }, ee.id)) })] })] }, h.id);
  }) })] }), n.jsxs("div", { className: "rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "mb-3 flex items-center justify-between", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(cn, { className: "h-4 w-4 text-primary" }), n.jsx("h2", { className: "text-sm font-semibold", children: "情报雷达命中分布" })] }), n.jsx("button", { type: "button", onClick: () => F("radars"), className: "text-xs text-primary hover:underline", children: "管理雷达 →" })] }), n.jsx("div", { className: "space-y-2.5", children: ge.map((h) => {
    const K = Math.max(6, Math.round((h.hit_count || 0) / Ae * 100));
    return n.jsxs("button", { type: "button", onClick: () => F("reader", { view: "all", radar_id: h.id }), className: "group block w-full text-left", children: [n.jsxs("div", { className: "mb-1 flex items-center justify-between text-xs", children: [n.jsx("span", { className: "truncate font-medium text-foreground group-hover:text-primary", children: h.name }), n.jsxs("span", { className: "ml-2 shrink-0 font-mono text-[11px] text-muted-foreground", children: [h.hit_count, " 条"] })] }), n.jsx("div", { className: "h-1.5 w-full overflow-hidden rounded-full bg-muted", children: n.jsx("div", { className: "h-full rounded-full bg-primary/80 transition-all group-hover:bg-primary", style: { width: `${h.hit_count > 0 ? K : 0}%` } }) })] }, h.id);
  }) }), re.length > 0 && n.jsx("div", { className: "mt-3.5 flex flex-wrap gap-1.5 border-t pt-3", children: re.filter((h) => h.id !== "custom").map((h) => n.jsxs("button", { type: "button", onClick: () => F("reader", { view: "all", category: h.id }), className: "inline-flex items-center gap-1.5 rounded-md border bg-background/70 px-2 py-1 text-[11px] hover:border-primary/40 hover:bg-accent", children: [n.jsx("span", { className: "h-2 w-2 rounded-full", style: { backgroundColor: h.color } }), n.jsx("span", { children: h.label })] }, h.id)) })] })] }), n.jsxs("div", { className: "rounded-xl border bg-card p-4 xl:col-span-6 2xl:col-span-7", children: [n.jsxs("div", { className: "mb-3 flex items-center justify-between", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(cn, { className: "h-4 w-4 text-amber-500" }), n.jsx("h2", { className: "text-sm font-semibold", children: "高信号雷达速报" }), n.jsxs("span", { className: "rounded-full bg-amber-500/15 px-2 py-0.5 font-mono text-[10px] font-semibold text-amber-600 dark:text-amber-400", children: ["Top ", Math.min(P.length, 8)] })] }), n.jsx("button", { type: "button", onClick: () => F("reader", { view: "high_signal" }), className: "text-xs text-primary hover:underline", children: "查看全部高信号 →" })] }), P.length === 0 ? n.jsx("div", { className: "rounded-lg border border-dashed py-8 text-center text-xs text-muted-foreground", children: "暂无高信号雷达命中。抓取资讯或在「主题雷达」页添加你关心的关键词规则。" }) : n.jsx("div", { className: "grid grid-cols-1 gap-2 2xl:grid-cols-2", children: P.slice(0, 8).map((h) => n.jsxs("button", { type: "button", onClick: () => m(h.id, P.slice(0, 20).map((K) => K.id)), className: "flex w-full flex-col justify-between rounded-lg border bg-background/60 p-2.5 text-left transition hover:border-amber-500/40", children: [n.jsxs("div", { className: "flex items-start justify-between gap-2", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsx("span", { className: `line-clamp-2 text-xs font-medium leading-snug ${h.is_read ? "text-muted-foreground" : "text-foreground"}`, children: h.title }), a && h.title_zh && n.jsx("div", { className: "mt-0.5 line-clamp-1 text-[11px] text-primary/85", children: h.title_zh })] }), n.jsx("span", { className: "shrink-0 rounded-full bg-amber-500/15 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-amber-600 dark:text-amber-400", children: h.signal_score })] }), n.jsxs("div", { className: "mt-1.5 flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground", children: [n.jsx("span", { className: "font-medium text-foreground/80", children: h.source_name }), h.dup_count && h.dup_count > 1 && n.jsxs("span", { className: "rounded bg-primary/10 px-1 text-primary", children: ["+", h.dup_count - 1, " 源同报"] }), n.jsxs("span", { children: ["· ", rt(h.published_at)] }), h.matched_radars.slice(0, 2).map((K) => n.jsx("span", { className: "rounded bg-amber-500/10 px-1.5 py-0.5 text-amber-700 dark:text-amber-300", children: K.name }, K.id))] })] }, h.id)) })] })] }), n.jsxs("div", { children: [n.jsxs("div", { className: "mb-3 flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(ho, { className: "h-4 w-4 text-orange-500" }), n.jsx("h2", { className: "text-sm font-semibold", children: "多源实时热榜看板" }), n.jsxs("span", { className: "text-xs text-muted-foreground", children: ["(", se.length, " 个实时面板，点击条目直达沉浸阅读)"] })] }), n.jsx("div", { className: "flex flex-wrap items-center gap-1", children: [{ id: "all", label: "全部" }, { id: "world", label: "全球大事" }, { id: "finance", label: "宏观财经" }, { id: "hot", label: "热榜" }, { id: "ai", label: "AI" }, { id: "dev", label: "研发" }, { id: "tech", label: "科技" }].map((h) => n.jsx("button", { type: "button", onClick: () => $(h.id), className: `rounded-md px-2.5 py-1 text-xs transition ${x === h.id ? "bg-primary font-medium text-primary-foreground" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: h.label }, h.id)) })] }), n.jsx("div", { className: "grid grid-cols-1 gap-3.5 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4", children: se.map(({ source: h, items: K }) => {
    const ee = !!p[h.id];
    return n.jsxs("div", { className: "flex h-[340px] flex-col overflow-hidden rounded-xl border bg-card", children: [n.jsxs("div", { className: "flex shrink-0 items-center justify-between border-b bg-chrome/50 px-3.5 py-2.5", children: [n.jsxs("div", { className: "flex min-w-0 items-center gap-2", children: [n.jsx("span", { className: "h-2.5 w-2.5 shrink-0 rounded-full", style: { backgroundColor: Wt(h.category) } }), n.jsx("span", { className: "truncate text-xs font-semibold text-foreground", children: h.name }), n.jsx("span", { className: "rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground", children: Qt(h.category) }), n.jsx("span", { className: `rounded px-1 py-0.5 text-[9.5px] font-semibold ${Oi(h.tier).cls}`, children: Oi(h.tier).text })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsx("span", { className: "text-[10px] text-muted-foreground", children: h.last_fetched_at ? rt(h.last_fetched_at) : "未抓取" }), n.jsx("button", { type: "button", disabled: ee, onClick: () => void Oe(h.id), className: "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground", title: "刷新该面板", children: n.jsx(Dt, { className: `h-3.5 w-3.5 ${ee ? "animate-spin" : ""}` }) })] })] }), n.jsx("div", { className: "flex-1 overflow-y-auto px-2 py-1.5", children: h.last_status === "error" && K.length === 0 ? n.jsxs("div", { className: "flex h-full flex-col items-center justify-center gap-1.5 px-4 text-center text-xs text-muted-foreground", children: [n.jsx(Li, { className: "h-5 w-5 text-destructive/70" }), n.jsxs("span", { children: ["拉取失败：", h.last_error || "网络超时"] }), n.jsx("span", { className: "text-[11px]", children: "可在「信源工坊 → 网络出口」配置代理或 Mesh 节点" })] }) : K.length === 0 ? n.jsx("div", { className: "flex h-full items-center justify-center text-xs text-muted-foreground", children: "暂无数据，点击右上角刷新" }) : n.jsx("ul", { className: "space-y-0.5", children: K.slice(0, 12).map((J, ut) => {
      const z = J.extra || {}, Y = typeof z.points == "number" && z.points > 0 ? `${z.points}分` : typeof z.prog_lang == "string" && z.prog_lang ? z.prog_lang : typeof z.hot_rank == "number" && z.hot_rank > 0 ? `${z.hot_rank}热` : "";
      return n.jsx("li", { children: n.jsxs("button", { type: "button", onClick: () => m(J.id, K.slice(0, 12).map((de) => de.id)), className: "group flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left transition hover:bg-accent/70", children: [n.jsx("span", { className: `mt-0.5 inline-flex h-4 w-4 shrink-0 items-center justify-center rounded text-[10px] font-bold ${ut < 3 ? "bg-orange-500/15 text-orange-600 dark:text-orange-400" : "bg-muted text-muted-foreground"}`, children: ut + 1 }), n.jsxs("span", { className: "min-w-0 flex-1", children: [n.jsx("span", { className: `line-clamp-2 block text-xs leading-snug group-hover:text-primary ${J.is_read ? "text-muted-foreground" : "text-foreground"}`, children: J.title }), a && J.title_zh && n.jsx("span", { className: "mt-0.5 line-clamp-1 block text-[10.5px] text-primary/85", children: J.title_zh })] }), Y && n.jsx("span", { className: "mt-0.5 shrink-0 rounded bg-muted px-1 py-0.2 font-mono text-[10px] text-muted-foreground", children: Y }), J.signal_score >= 45 && n.jsx("span", { className: "mt-0.5 shrink-0 rounded bg-amber-500/15 px-1 font-mono text-[10px] font-semibold text-amber-600 dark:text-amber-400", children: J.signal_score })] }) }, J.id);
    }) }) })] }, h.id);
  }) })] })] }) });
}
function An(e) {
  return e ? { id: e.id, name: e.name, description: e.description || "", include_keywords: (e.include_keywords || []).join(", "), boost_keywords: (e.boost_keywords || []).join(", "), exclude_keywords: (e.exclude_keywords || []).join(", "), categories: e.categories || [], min_score: e.min_score ?? 45, alert_enabled: !!e.alert_enabled, enabled: !!e.enabled } : { id: "", name: "", description: "", include_keywords: "", boost_keywords: "", exclude_keywords: "", categories: [], min_score: 45, alert_enabled: !0, enabled: !0 };
}
function D1({ radars: e, categories: t, onRadarsChanged: r, onViewRadarItems: u }) {
  const [a, s] = b.useState(e[0]?.id || ""), [l, o] = b.useState(() => An(e[0])), [i, m] = b.useState(!1), [F, v] = b.useState(!1);
  b.useEffect(() => {
    !a && e[0] && (s(e[0].id), o(An(e[0])));
  }, [e, a]);
  const g = (c) => {
    s(c.id), o(An(c));
  }, j = () => {
    s("__new__"), o(An(null));
  }, B = async (c) => {
    if (c.preventDefault(), !l.name.trim()) {
      M("请输入雷达名称", "warning");
      return;
    }
    m(!0);
    try {
      const k = await Z.upsertRadar({ id: l.id || void 0, name: l.name.trim(), description: l.description.trim(), include_keywords: l.include_keywords, boost_keywords: l.boost_keywords, exclude_keywords: l.exclude_keywords, categories: l.categories, min_score: l.min_score, alert_enabled: l.alert_enabled, enabled: l.enabled, rescore: !0 });
      await r(), s(k.radar.id), o(An(k.radar)), M(`雷达已保存，已重算 ${k.rescore?.rescored ?? 0} 条资讯（高信号 ${k.rescore?.high_signal_count ?? 0} 条）`, "success");
    } catch (k) {
      M(k instanceof Error ? k.message : "保存雷达失败", "error");
    } finally {
      m(!1);
    }
  }, x = async (c) => {
    if (c) try {
      await Z.deleteRadar(c), await r(), s(""), M("雷达规则已删除并重新计分", "success");
    } catch (k) {
      M(k instanceof Error ? k.message : "删除失败", "error");
    }
  }, $ = async () => {
    v(!0);
    try {
      const c = await Z.rescoreRadars();
      await r(), M(`全库重算完成：扫描 ${c.rescored} 条，命中 ${c.high_signal_count} 条高信号`, "success");
    } catch (c) {
      M(c instanceof Error ? c.message : "重算失败", "error");
    } finally {
      v(!1);
    }
  }, p = (c) => {
    Ge(`请调用 news-studio 的 \`news_list_items\`（传参 \`radar_id: "${c.id}", sort: "signal", limit: 25\`），针对情报雷达《${c.name}》近期命中的高信号资讯，为我输出一份深度趋势专题简报（含事件脉络、关键信号变化、建议采取的动作），并调用 \`news_save_brief\`（brief_type: "topic"）保存到简报中心。`, `已派发 AI 生成《${c.name}》专题研报`);
  }, d = (c) => {
    o((k) => ({ ...k, categories: k.categories.includes(c) ? k.categories.filter((S) => S !== c) : [...k.categories, c] }));
  };
  return n.jsxs("div", { className: "flex h-full overflow-hidden", children: [n.jsxs("aside", { className: "flex w-64 shrink-0 flex-col border-r bg-sidebar/60 lg:w-80", children: [n.jsxs("div", { className: "flex items-center justify-between border-b bg-chrome/50 px-3.5 py-2.5", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-semibold", children: [n.jsx(cn, { className: "h-4 w-4 text-amber-500" }), n.jsxs("span", { children: ["情报主题雷达 (", e.length, ")"] })] }), n.jsxs("div", { className: "flex items-center gap-1", children: [n.jsx("button", { type: "button", disabled: F, onClick: () => void $(), className: "rounded-md border bg-card p-1 text-muted-foreground hover:bg-accent hover:text-foreground", title: "立即全库重新打分", children: n.jsx(Dt, { className: `h-3.5 w-3.5 ${F ? "animate-spin" : ""}` }) }), n.jsxs("button", { type: "button", onClick: j, className: "inline-flex items-center gap-1 rounded-md bg-primary px-2 py-1 text-[11px] font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ca, { className: "h-3.5 w-3.5" }), "新建"] })] })] }), n.jsx("div", { className: "flex-1 space-y-2 overflow-y-auto p-3", children: e.map((c) => {
    const k = a === c.id;
    return n.jsxs("div", { onClick: () => g(c), className: `cursor-pointer rounded-xl border p-3 transition ${k ? "border-primary bg-primary/10" : "bg-card hover:border-primary/40"}`, children: [n.jsxs("div", { className: "flex items-start justify-between gap-2", children: [n.jsxs("div", { className: "min-w-0", children: [n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsx("span", { className: `h-2 w-2 rounded-full ${c.enabled ? "bg-emerald-500" : "bg-muted-foreground/40"}` }), n.jsx("span", { className: "truncate text-xs font-semibold text-foreground", children: c.name })] }), c.description && n.jsx("p", { className: "mt-1 line-clamp-2 text-[11px] text-muted-foreground", children: c.description })] }), n.jsxs("span", { className: "shrink-0 rounded-full bg-amber-500/15 px-2 py-0.5 font-mono text-[11px] font-semibold text-amber-600 dark:text-amber-400", children: [c.hit_count, " 命中"] })] }), n.jsxs("div", { className: "mt-2 flex flex-wrap gap-1", children: [c.include_keywords.slice(0, 5).map((S) => n.jsx("span", { className: "rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground", children: S }, S)), c.include_keywords.length > 5 && n.jsxs("span", { className: "text-[10px] text-muted-foreground", children: ["+", c.include_keywords.length - 5] })] }), n.jsxs("div", { className: "mt-2.5 flex items-center justify-between border-t pt-2 text-[11px]", children: [n.jsx("span", { className: "inline-flex items-center gap-1 text-muted-foreground", children: c.alert_enabled ? n.jsxs(n.Fragment, { children: [n.jsx(Nr, { className: "h-3 w-3 text-amber-500" }), "高优告警"] }) : n.jsxs(n.Fragment, { children: [n.jsx(Qp, { className: "h-3 w-3" }), "静默归集"] }) }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsxs("button", { type: "button", onClick: (S) => {
      S.stopPropagation(), p(c);
    }, className: "inline-flex items-center gap-0.5 text-primary hover:underline", children: [n.jsx(Ze, { className: "h-3 w-3" }), "AI 研报"] }), n.jsxs("button", { type: "button", onClick: (S) => {
      S.stopPropagation(), u(c.id);
    }, className: "inline-flex items-center gap-0.5 text-muted-foreground hover:text-foreground", children: ["查看命中", n.jsx(Wp, { className: "h-3 w-3" })] })] })] })] }, c.id);
  }) })] }), n.jsx("main", { className: "min-w-0 flex-1 overflow-y-auto px-5 pb-24 pt-5", children: n.jsxs("form", { onSubmit: (c) => void B(c), className: "mx-auto max-w-2xl space-y-4", children: [n.jsxs("div", { className: "flex items-center justify-between", children: [n.jsxs("div", { children: [n.jsx("h2", { className: "text-base font-bold text-foreground", children: l.id ? "编辑情报雷达规则" : "新建情报雷达规则" }), n.jsx("p", { className: "mt-0.5 text-xs text-muted-foreground", children: "用关键词、加权词、屏蔽词和正则表达式自动过滤全网噪音，命中即高亮并联动 Astmora 状态栏与事件总线。" })] }), l.id && n.jsxs("button", { type: "button", onClick: () => void x(l.id), className: "inline-flex items-center gap-1 rounded-md border border-destructive/40 px-2.5 py-1.5 text-xs text-destructive hover:bg-destructive/10", children: [n.jsx(lu, { className: "h-3.5 w-3.5" }), "删除"] })] }), n.jsxs("div", { className: "grid grid-cols-1 gap-3 sm:grid-cols-2", children: [n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-xs font-medium", children: "雷达名称 *" }), n.jsx("input", { type: "text", value: l.name, onChange: (c) => o({ ...l, name: c.target.value }), placeholder: "例如：竞品动态 / Rust 生态 / CVE 安全", className: "w-full rounded-lg border bg-card px-3 py-2 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] }), n.jsxs("div", { children: [n.jsxs("label", { className: "mb-1 block text-xs font-medium", children: ["信号命中阈值（当前 ", l.min_score, " 分）"] }), n.jsx("input", { type: "range", min: 20, max: 90, step: 5, value: l.min_score, onChange: (c) => o({ ...l, min_score: Number(c.target.value) }), className: "mt-2 w-full accent-primary" })] })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-xs font-medium", children: "监控意图描述" }), n.jsx("input", { type: "text", value: l.description, onChange: (c) => o({ ...l, description: c.target.value }), placeholder: "简述这个雷达盯紧什么信号，AI 生成专题研报时也会参考这段说明", className: "w-full rounded-lg border bg-card px-3 py-2 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] }), n.jsxs("div", { children: [n.jsxs("label", { className: "mb-1 block text-xs font-medium", children: ["核心关键词（逗号或换行分隔，支持 ", n.jsx("code", { className: "rounded bg-muted px-1", children: "/regex/i" }), "，标题命中 +36 / 正文命中 +18）"] }), n.jsx("textarea", { rows: 3, value: l.include_keywords, onChange: (c) => o({ ...l, include_keywords: c.target.value }), placeholder: "OpenAI, Claude, DeepSeek, MCP, Agent, /CVE-202\\d-\\d+/i", className: "w-full rounded-lg border bg-card px-3 py-2 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] }), n.jsxs("div", { className: "grid grid-cols-1 gap-3 sm:grid-cols-2", children: [n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-xs font-medium", children: "加权爆发词（标题命中 +22 / 正文 +10）" }), n.jsx("textarea", { rows: 2, value: l.boost_keywords, onChange: (c) => o({ ...l, boost_keywords: c.target.value }), placeholder: "发布, 开源, 突破, SOTA, 高危, 突发", className: "w-full rounded-lg border bg-card px-3 py-2 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-xs font-medium", children: "屏蔽词（一票否决，过滤软文/噪音）" }), n.jsx("textarea", { rows: 2, value: l.exclude_keywords, onChange: (c) => o({ ...l, exclude_keywords: c.target.value }), placeholder: "培训班, 卖课, 招聘, 广告, 推广", className: "w-full rounded-lg border bg-card px-3 py-2 text-xs focus:outline-none focus:ring-1 focus:ring-primary" })] })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1.5 block text-xs font-medium", children: "限定监控分类（留空表示扫描全部分类）" }), n.jsx("div", { className: "flex flex-wrap gap-1.5", children: t.map((c) => {
    const k = l.categories.includes(c.id);
    return n.jsx("button", { type: "button", onClick: () => d(c.id), className: `rounded-md border px-2.5 py-1 text-xs transition ${k ? "border-primary bg-primary text-primary-foreground" : "bg-card hover:bg-accent"}`, children: c.label }, c.id);
  }) })] }), n.jsxs("div", { className: "flex flex-wrap items-center gap-6 rounded-xl border bg-card px-4 py-3 text-xs", children: [n.jsxs("label", { className: "flex cursor-pointer items-center gap-2", children: [n.jsx("input", { type: "checkbox", checked: l.enabled, onChange: (c) => o({ ...l, enabled: c.target.checked }), className: "accent-primary" }), n.jsx("span", { children: "启用该雷达" })] }), n.jsxs("label", { className: "flex cursor-pointer items-center gap-2", children: [n.jsx("input", { type: "checkbox", checked: l.alert_enabled, onChange: (c) => o({ ...l, alert_enabled: c.target.checked }), className: "accent-primary" }), n.jsx("span", { children: "新命中时推送高优告警（亮底部状态栏 & 投递 Astmora 事件总线）" })] })] }), n.jsx("div", { className: "flex items-center justify-end gap-2 pt-2", children: n.jsxs("button", { type: "submit", disabled: i, className: "inline-flex items-center gap-1.5 rounded-lg bg-primary px-4 py-2 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: [i ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(c1, { className: "h-3.5 w-3.5" }), "保存并重算全库信号分"] }) })] }) })] });
}
function _1({ sources: e, radars: t, categories: r, stats: u, initialFilter: a, initialItemId: s, fontSize: l, imageProxyEnabled: o, bilingualMode: i = !1, onChangeFontSize: m, onRefreshSource: F, onStatsChanged: v, onActiveArticleChanged: g }) {
  const [j, B] = b.useState(a?.view || "all"), [x, $] = b.useState(a?.source_id || ""), [p, d] = b.useState(a?.radar_id || ""), [c, k] = b.useState(a?.category || ""), [S, w] = b.useState("published"), [_, T] = b.useState(!0), [P, H] = b.useState(!1), [C, Q] = b.useState(""), [oe, ce] = b.useState(""), [ue, E] = b.useState([]), [G, D] = b.useState(0), [R, O] = b.useState(!1), [I, te] = b.useState(s || ""), [re, fe] = b.useState(null), [se, ge] = b.useState(!1), [Ae, Oe] = b.useState(!0), [Ee, _e] = b.useState(!1), [Se, be] = b.useState({}), [A, h] = b.useState(!1), [K, ee] = b.useState(() => typeof window < "u" ? window.innerWidth : 1280), [J, ut] = b.useState(!1), [z, Y] = b.useState(!1), de = b.useRef(null), He = b.useRef(null);
  b.useEffect(() => {
    const y = de.current;
    if (!y || typeof ResizeObserver > "u") return;
    const U = new ResizeObserver((xe) => {
      const Ue = xe[0]?.contentRect?.width;
      Ue && Ue > 0 && (ee(Ue), Ue < 1060 && Oe(!1));
    });
    return U.observe(y), () => U.disconnect();
  }, []);
  const f = K < 760;
  b.useEffect(() => {
    a && (a.view !== void 0 && B(a.view || "all"), a.source_id !== void 0 && $(a.source_id || ""), a.radar_id !== void 0 && d(a.radar_id || ""), a.category !== void 0 && k(a.category || ""), a.query !== void 0 && (Q(a.query || ""), ce((a.query || "").trim())));
  }, [a]), b.useEffect(() => {
    s && te(s);
  }, [s]), b.useEffect(() => {
    const y = window.setTimeout(() => ce(C.trim()), 260);
    return () => window.clearTimeout(y);
  }, [C]);
  const V = b.useCallback(async () => {
    O(!0);
    try {
      const y = await Z.listItems({ view: j, source_id: x, radar_id: p, category: c, query: oe, sort: S, dedupe: _, max_tier: P ? 2 : 0, limit: 80 });
      E(y.items), D(y.total);
    } catch (y) {
      M(y instanceof Error ? y.message : "加载资讯流失败", "error");
    } finally {
      O(!1);
    }
  }, [j, x, p, c, oe, S, _, P]);
  b.useEffect(() => {
    V();
  }, [V]);
  const le = b.useCallback(async (y) => {
    if (!y) {
      fe(null), g(null);
      return;
    }
    te(y), ut(!0), ge(!0);
    try {
      let U = (await Z.getItem(y)).item;
      U.is_read || (U = (await Z.markItem(y, { is_read: !0 })).item, E((xe) => xe.map((Ue) => Ue.id === y ? { ...Ue, is_read: !0 } : Ue)), v()), fe(U), g(U);
    } catch (U) {
      M(U instanceof Error ? U.message : "读取文章详情失败", "error");
    } finally {
      ge(!1);
    }
  }, [g, v]);
  b.useEffect(() => {
    I && re?.id !== I && le(I);
  }, [I, re?.id, le]);
  const pe = (y) => {
    fe(y), g(y), E((U) => U.map((xe) => xe.id === y.id ? { ...xe, is_read: y.is_read, is_starred: y.is_starred, is_archived: y.is_archived, full_text_fetched: y.full_text_fetched, tags: y.tags, notes: y.notes } : xe)), v();
  };
  b.useEffect(() => {
    const y = (U) => {
      const xe = U.composedPath?.()[0] ?? U.target, Ue = xe && (xe.tagName === "INPUT" || xe.tagName === "TEXTAREA" || xe.isContentEditable);
      if (U.key === "/" && !Ue) {
        U.preventDefault(), He.current?.focus();
        return;
      }
      if (!Ue) if (U.key === "j" || U.key === "ArrowDown") {
        if (ue.length === 0) return;
        U.preventDefault();
        const _t = ue.findIndex((Oa) => Oa.id === I), vn = ue[Math.min(ue.length - 1, _t + 1)];
        vn && le(vn.id);
      } else if (U.key === "k" || U.key === "ArrowUp") {
        if (ue.length === 0) return;
        U.preventDefault();
        const _t = ue.findIndex((Oa) => Oa.id === I), vn = ue[Math.max(0, _t <= 0 ? 0 : _t - 1)];
        vn && le(vn.id);
      } else U.key === "s" && re ? (U.preventDefault(), Z.markItem(re.id, { is_starred: !re.is_starred }).then((_t) => pe(_t.item))) : U.key === "m" && re ? (U.preventDefault(), Z.markItem(re.id, { is_read: !re.is_read }).then((_t) => pe(_t.item))) : U.key === "o" && re?.url ? (U.preventDefault(), tn(re.url)) : U.key === "z" && re && !f ? (U.preventDefault(), _e((_t) => !_t)) : U.key === "Escape" && Ee ? (U.preventDefault(), _e(!1)) : U.key === "r" && (U.preventDefault(), V());
    };
    return window.addEventListener("keydown", y), () => window.removeEventListener("keydown", y);
  }, [ue, I, re, le, V, f, Ee]);
  const ye = b.useMemo(() => Object.values(Se), [Se]), yr = (y) => {
    be((U) => {
      const xe = { ...U };
      return xe[y.id] ? delete xe[y.id] : xe[y.id] = y, xe;
    });
  }, vr = () => {
    if (ye.length === 0) return;
    const y = ye.map((U, xe) => `${xe + 1}. 【${U.source_name}】${U.title}${U.title_zh ? `（${U.title_zh}）` : ""}
   摘要：${(U.summary || "无").slice(0, 220)}
   链接：${U.url} (id: ${U.id})`).join(`

`);
    Ge(`我将以下 ${ye.length} 篇情报放进了「多篇情报对比篮子」，请你做深度横向交叉研判：
1) 核心事实共识与关键分歧/冲突点；
2) 各信源立场与信息增量差异；
3) 综合趋势判断与可执行建议（必要时可调 news_get_item 查完整正文）：

${y}`, `已将 ${ye.length} 篇情报发送给 AI 交叉对比`);
  }, xu = async () => {
    if (!(ye.length === 0 || A)) {
      h(!0);
      try {
        await Promise.all(ye.map((U) => Z.markItem(U.id, { is_starred: !0 })));
        const y = new Set(ye.map((U) => U.id));
        E((U) => U.map((xe) => y.has(xe.id) ? { ...xe, is_starred: !0 } : xe)), re && y.has(re.id) && fe({ ...re, is_starred: !0 }), M(`已批量收藏 ${ye.length} 篇情报`, "success"), be({}), v();
      } catch (y) {
        M(y instanceof Error ? y.message : "批量收藏失败", "error");
      } finally {
        h(!1);
      }
    }
  }, hu = async () => {
    try {
      const y = await Z.markAllRead({ source_id: x, category: c });
      M(`已将 ${y.updated} 条资讯标为已读`, "success"), V(), v();
    } catch (y) {
      M(y instanceof Error ? y.message : "操作失败", "error");
    }
  }, N = (y) => {
    B(y), $(""), d(""), k(""), Y(!1);
  }, X = e.filter((y) => y.enabled), ae = () => n.jsxs("div", { className: "flex-1 space-y-4 overflow-y-auto px-2.5 py-3", children: [n.jsxs("div", { children: [n.jsx("div", { className: "mb-1 px-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground", children: "智能视图" }), n.jsx("div", { className: "space-y-0.5", children: [{ id: "all", label: "全部资讯", icon: u1, count: u?.total_items }, { id: "today", label: "今日精选 (24h)", icon: Ra, count: u?.today_items }, { id: "high_signal", label: "高信号雷达", icon: cn, count: u?.high_signal_items }, { id: "unread", label: "全部未读", icon: gn, count: u?.unread_items }, { id: "starred", label: "收藏 / 稍后读", icon: _r, count: u?.starred_items }, { id: "archived", label: "已归档", icon: e0, count: void 0 }].map((y) => {
    const U = y.icon, xe = !x && !p && !c && j === y.id;
    return n.jsxs("button", { type: "button", onClick: () => N(y.id), className: `flex w-full items-center justify-between rounded-md px-2 py-1.5 text-xs transition ${xe ? "bg-primary/15 font-medium text-primary" : "text-foreground/85 hover:bg-accent"}`, children: [n.jsxs("span", { className: "flex items-center gap-2 truncate", children: [n.jsx(U, { className: "h-3.5 w-3.5 shrink-0" }), n.jsx("span", { className: "truncate", children: y.label })] }), y.count !== void 0 && y.count > 0 && n.jsx("span", { className: "rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground", children: y.count })] }, y.id);
  }) })] }), n.jsxs("div", { children: [n.jsx("div", { className: "mb-1 px-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground", children: "主题雷达" }), n.jsx("div", { className: "space-y-0.5", children: t.filter((y) => y.enabled).map((y) => {
    const U = p === y.id;
    return n.jsxs("button", { type: "button", onClick: () => {
      B("all"), $(""), k(""), d(U ? "" : y.id);
    }, className: `flex w-full items-center justify-between rounded-md px-2 py-1.5 text-xs transition ${U ? "bg-amber-500/15 font-medium text-amber-600 dark:text-amber-400" : "text-foreground/85 hover:bg-accent"}`, children: [n.jsx("span", { className: "truncate", children: y.name }), y.hit_count > 0 && n.jsx("span", { className: "rounded bg-amber-500/15 px-1.5 py-0.5 font-mono text-[10px] text-amber-600 dark:text-amber-400", children: y.hit_count })] }, y.id);
  }) })] }), n.jsxs("div", { children: [n.jsx("div", { className: "mb-1 px-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground", children: "领域分类" }), n.jsx("div", { className: "flex flex-wrap gap-1 px-1", children: r.map((y) => {
    const U = c === y.id;
    return n.jsxs("button", { type: "button", onClick: () => {
      B("all"), $(""), d(""), k(U ? "" : y.id);
    }, className: `inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] transition ${U ? "border-primary bg-primary text-primary-foreground" : "bg-card hover:bg-accent"}`, children: [n.jsx("span", { className: "h-1.5 w-1.5 rounded-full", style: { backgroundColor: U ? "#fff" : y.color } }), y.label.split(" ")[0]] }, y.id);
  }) })] }), n.jsxs("div", { children: [n.jsxs("div", { className: "mb-1 px-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground", children: ["已启用信源 (", X.length, ")"] }), n.jsx("div", { className: "space-y-0.5", children: X.map((y) => {
    const U = x === y.id;
    return n.jsxs("div", { className: `group flex items-center justify-between rounded-md px-2 py-1 text-xs transition ${U ? "bg-primary/15 font-medium text-primary" : "hover:bg-accent"}`, children: [n.jsxs("button", { type: "button", onClick: () => {
      B("all"), d(""), k(""), $(U ? "" : y.id), Y(!1);
    }, className: "flex min-w-0 flex-1 items-center gap-1.5 text-left", children: [n.jsx("span", { className: `h-1.5 w-1.5 shrink-0 rounded-full ${y.last_status === "error" ? "bg-destructive" : y.last_status === "ok" ? "bg-emerald-500" : "bg-muted-foreground/40"}` }), n.jsx("span", { className: "truncate", children: y.name })] }), n.jsxs("div", { className: "flex shrink-0 items-center gap-1", children: [y.unread_count > 0 && n.jsx("span", { className: "font-mono text-[10px] text-muted-foreground", children: y.unread_count }), n.jsx("button", { type: "button", onClick: () => void F(y.id).then(() => V()), className: "hidden rounded p-0.5 text-muted-foreground hover:text-foreground group-hover:inline-flex", title: "刷新该信源", children: n.jsx(Dt, { className: "h-3 w-3" }) })] })] }, y.id);
  }) })] })] }), ke = Ee && !!re && !f;
  return n.jsxs("div", { ref: de, className: "relative flex h-full w-full overflow-hidden", children: [Ae && !f && !ke && n.jsx("aside", { className: "flex w-56 shrink-0 flex-col border-r bg-sidebar/70", children: ae() }), f && z && n.jsxs("div", { className: "absolute inset-0 z-30 flex bg-black/35", children: [n.jsxs("aside", { className: "flex h-full w-64 flex-col border-r bg-sidebar shadow-xl", children: [n.jsxs("div", { className: "flex items-center justify-between border-b bg-chrome/60 px-3 py-2 text-xs font-semibold", children: [n.jsx("span", { children: "视图与订阅源筛选" }), n.jsx("button", { type: "button", onClick: () => Y(!1), className: "rounded p-1 hover:bg-accent", children: n.jsx(pr, { className: "h-3.5 w-3.5" }) })] }), ae()] }), n.jsx("div", { className: "flex-1", onClick: () => Y(!1) })] }), (!f || !J) && !ke && n.jsxs("section", { className: `relative flex shrink-0 flex-col border-r bg-card/40 ${f ? "w-full" : "w-[320px] lg:w-[360px]"}`, children: [n.jsxs("div", { className: "shrink-0 space-y-2 border-b bg-chrome/40 p-2.5", children: [n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsx("button", { type: "button", onClick: () => f ? Y((y) => !y) : Oe((y) => !y), className: "rounded-md border bg-card p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground", title: "切换视图与订阅筛选栏", children: n.jsx(x1, { className: "h-3.5 w-3.5" }) }), n.jsxs("div", { className: "relative flex-1", children: [n.jsx(Tr, { className: "pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-muted-foreground" }), n.jsx("input", { ref: He, type: "text", value: C, onChange: (y) => Q(y.target.value), placeholder: "FTS5 全文检索标题/正文/批注 (/)", className: "w-full rounded-md border bg-background py-1.5 pl-8 pr-7 text-xs focus:outline-none focus:ring-1 focus:ring-primary" }), C && n.jsx("button", { type: "button", onClick: () => Q(""), className: "absolute right-2 top-2 text-muted-foreground hover:text-foreground", children: n.jsx(pr, { className: "h-3.5 w-3.5" }) })] })] }), n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-1.5 text-[11px] text-muted-foreground", children: [n.jsxs("span", { children: ["共 ", G, " 条"] }), n.jsxs("div", { className: "flex flex-wrap items-center gap-1", children: [n.jsxs("button", { type: "button", onClick: () => T((y) => !y), className: `inline-flex items-center gap-0.5 rounded border px-1.5 py-0.5 text-[10px] transition ${_ ? "border-primary/40 bg-primary/15 text-primary" : "bg-background text-muted-foreground hover:bg-accent"}`, title: "自动合并不同信源的相似重复报道", children: [n.jsx(su, { className: "h-2.5 w-2.5" }), "去重"] }), n.jsxs("button", { type: "button", onClick: () => H((y) => !y), className: `inline-flex items-center gap-0.5 rounded border px-1.5 py-0.5 text-[10px] transition ${P ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-700 dark:text-emerald-300" : "bg-background text-muted-foreground hover:bg-accent"}`, title: "仅显示 T1 官方机构与 T2 主流权威媒体", children: [n.jsx(s0, { className: "h-2.5 w-2.5" }), "T1·T2"] }), n.jsxs("div", { className: "flex rounded border bg-background p-0.5 text-[10px]", children: [n.jsx("button", { type: "button", onClick: () => w("published"), className: `rounded px-1.5 py-0.5 ${S === "published" ? "bg-primary text-primary-foreground" : "hover:bg-accent"}`, children: "最新" }), n.jsx("button", { type: "button", onClick: () => w("signal"), className: `rounded px-1.5 py-0.5 ${S === "signal" ? "bg-primary text-primary-foreground" : "hover:bg-accent"}`, children: "高信号" })] }), n.jsxs("button", { type: "button", onClick: () => void hu(), className: "inline-flex items-center gap-1 rounded border bg-background px-1.5 py-0.5 text-[10px] hover:bg-accent", title: "将当前范围全部标为已读", children: [n.jsx(r0, { className: "h-3 w-3" }), "全已读"] })] })] })] }), n.jsx("div", { className: "flex-1 overflow-y-auto divide-y divide-border/60", children: R && ue.length === 0 ? n.jsxs("div", { className: "flex h-40 items-center justify-center text-xs text-muted-foreground", children: [n.jsx(Pe, { className: "mr-2 h-4 w-4 animate-spin" }), "检索中..."] }) : ue.length === 0 ? n.jsxs("div", { className: "flex h-48 flex-col items-center justify-center gap-1.5 px-6 text-center text-xs text-muted-foreground", children: [n.jsx("span", { children: "当前筛选下没有资讯" }), (oe || x || p || c) && n.jsx("button", { type: "button", onClick: () => {
    Q(""), N("all");
  }, className: "text-primary hover:underline", children: "清除所有筛选" })] }) : ue.map((y) => {
    const U = y.id === I, xe = !!Se[y.id];
    return n.jsxs("div", { role: "button", tabIndex: 0, onClick: () => void le(y.id), onKeyDown: (Ue) => {
      (Ue.key === "Enter" || Ue.key === " ") && (Ue.preventDefault(), le(y.id));
    }, className: `group/row flex cursor-pointer items-start gap-2 px-3 py-3 text-left transition ${U ? "bg-primary/10 ring-1 ring-inset ring-primary/30" : "hover:bg-accent/50"}`, children: [n.jsx("button", { type: "button", onClick: (Ue) => {
      Ue.stopPropagation(), yr(y);
    }, title: xe ? "移出多篇对比篮子" : "加入多篇 AI 对比篮子", className: `mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded border transition ${xe ? "border-primary bg-primary text-primary-foreground" : "border-border/80 bg-background opacity-55 hover:border-primary hover:opacity-100 group-hover/row:opacity-100"}`, children: xe && n.jsx(po, { className: "h-2.5 w-2.5" }) }), n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsxs("div", { className: "mb-1 flex items-center justify-between gap-2 text-[10px] text-muted-foreground", children: [n.jsxs("div", { className: "flex min-w-0 items-center gap-1.5", children: [!y.is_read && n.jsx("span", { className: "h-1.5 w-1.5 shrink-0 rounded-full bg-primary" }), n.jsx("span", { className: "h-1.5 w-1.5 shrink-0 rounded-full", style: { backgroundColor: Wt(y.source_category) } }), n.jsx("span", { className: "truncate font-medium text-foreground/80", children: y.source_name }), y.source_tier === 1 && n.jsx("span", { className: "shrink-0 rounded bg-emerald-500/15 px-1 text-[9px] font-semibold text-emerald-700 dark:text-emerald-300", children: "T1" }), (y.dup_count || 1) > 1 && n.jsxs("span", { className: "shrink-0 rounded bg-primary/15 px-1 font-mono text-[9px] font-semibold text-primary", title: `已智能去重合并 ${y.dup_count} 条相似报道：${(y.dup_sources || []).join("、")}`, children: ["+", y.dup_count, " 源"] }), n.jsx("span", { className: "shrink-0 opacity-75", children: Qt(y.source_category) })] }), n.jsxs("div", { className: "flex shrink-0 items-center gap-1", children: [y.signal_score >= 40 && n.jsx("span", { className: "rounded bg-amber-500/15 px-1 font-mono font-semibold text-amber-600 dark:text-amber-400", children: y.signal_score }), y.is_starred && n.jsx(_r, { className: "h-3 w-3 fill-amber-500 text-amber-500" }), n.jsx("span", { children: rt(y.published_at) })] })] }), n.jsx("div", { className: `line-clamp-2 text-[13px] leading-snug ${y.is_read ? "font-normal text-muted-foreground" : "font-semibold text-foreground"}`, children: y.title }), i && y.title_zh && n.jsx("div", { className: "mt-0.5 line-clamp-1 text-[11px] font-medium text-primary/90", children: y.title_zh }), y.summary && n.jsx("p", { className: "mt-1 line-clamp-2 text-[11px] leading-relaxed text-muted-foreground", children: y.summary })] })] }, y.id);
  }) }), ye.length > 0 && n.jsx("div", { className: "shrink-0 border-t bg-primary/10 px-3 py-2 backdrop-blur", children: n.jsxs("div", { className: "flex items-center justify-between gap-2 text-xs", children: [n.jsxs("span", { className: "font-semibold text-primary", children: ["情报篮子 · 已选 ", ye.length, " 篇"] }), n.jsxs("div", { className: "flex items-center gap-1", children: [n.jsxs("button", { type: "button", onClick: vr, className: "inline-flex items-center gap-1 rounded-md bg-primary px-2 py-1 text-[11px] font-medium text-primary-foreground hover:opacity-90", children: [n.jsx(Ze, { className: "h-3 w-3" }), "AI 交叉对比"] }), n.jsxs("button", { type: "button", disabled: A, onClick: () => void xu(), className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-[11px] hover:bg-accent disabled:opacity-50", children: [n.jsx(_r, { className: "h-3 w-3 text-amber-500" }), "收藏"] }), n.jsx("button", { type: "button", onClick: () => be({}), className: "rounded-md border bg-card p-1 text-muted-foreground hover:bg-accent hover:text-foreground", title: "清空已选", children: n.jsx(pr, { className: "h-3 w-3" }) })] })] }) })] }), (!f || J) && n.jsx("main", { className: "min-w-0 flex-1", children: n.jsx(m0, { item: re, loading: se, fontSize: l, imageProxyEnabled: o, zenMode: ke, onToggleZenMode: f ? void 0 : () => _e((y) => !y), onChangeFontSize: m, onItemUpdated: pe, onMutedChanged: () => {
    V(), v();
  }, onClose: f ? () => ut(!1) : void 0 }) })] });
}
function S1({ open: e, sources: t, categories: r, packs: u, rsshubTemplates: a, settings: s, onClose: l, onDataChanged: o, onSettingsSaved: i }) {
  const [m, F] = b.useState("packs"), [v, g] = b.useState(""), [j, B] = b.useState(""), [x, $] = b.useState("rss"), [p, d] = b.useState(""), [c, k] = b.useState(""), [S, w] = b.useState("tech"), [_, T] = b.useState(!1), [P, H] = b.useState(!1), [C, Q] = b.useState(""), [oe, ce] = b.useState(!1), [ue, E] = b.useState(null), [G, D] = b.useState(""), [R, O] = b.useState(!1), [I, te] = b.useState(s), [re, fe] = b.useState((s.scheduled_brief_times || ["08:30", "20:00"]).join(", ")), [se, ge] = b.useState([]), [Ae, Oe] = b.useState(!1), [Ee, _e] = b.useState(!1);
  if (b.useEffect(() => {
    te(s), fe((s.scheduled_brief_times || ["08:30", "20:00"]).join(", "));
  }, [s]), b.useEffect(() => {
    e && m === "network" && v1().then(ge);
  }, [e, m]), !e) return null;
  const Se = async (f, V) => {
    g(f.id);
    try {
      await Z.applyPack(f.id, V, V), await o(), M(`主题包《${f.name}》已${V ? "启用并拉取" : "关闭"}`, "success");
    } catch (le) {
      M(le instanceof Error ? le.message : "操作失败", "error");
    } finally {
      g("");
    }
  }, be = async (f, V) => {
    g(f.id);
    try {
      await Z.upsertSource({ ...f, ...V }), await o();
    } catch (le) {
      M(le instanceof Error ? le.message : "更新信源失败", "error");
    } finally {
      g("");
    }
  }, A = async (f) => {
    g(f.id);
    try {
      await Z.deleteSource(f.id), await o(), M(`已删除信源：${f.name}`, "success");
    } catch (V) {
      M(V instanceof Error ? V.message : "删除失败", "error");
    } finally {
      g("");
    }
  }, h = async (f) => {
    if (f.preventDefault(), !p.trim() || !c.trim()) {
      M("请填写信源名称与完整 URL", "warning");
      return;
    }
    H(!0);
    try {
      const V = await Z.upsertSource({ name: p.trim(), kind: x, url: c.trim(), category: S, board: _, enabled: !0, fetch_now: !0 });
      await o();
      const le = V.fetch_result;
      le?.status === "error" ? M(`已添加但首次拉取报错：${le.error || "请检查网络/代理"}`, "warning") : M(`订阅成功，首次入库 ${le?.inserted ?? 0} 条`, "success"), d(""), k(""), F("sources");
    } catch (V) {
      M(V instanceof Error ? V.message : "添加失败", "error");
    } finally {
      H(!1);
    }
  }, K = (f) => {
    const V = (I.rsshub_base_url || "https://rsshub.app").replace(/\/+$/, "");
    $("rss"), d(f.name), k(`${V}${f.example}`), w(f.category);
  }, ee = async (f) => {
    f.preventDefault();
    const V = C.trim();
    if (V) {
      ce(!0), E(null);
      try {
        const le = /^https?:\/\//i.test(V) ? V : `https://${V}`, pe = await Z.discoverFeed(le);
        E(pe), pe.candidates.length > 0 ? M(`成功嗅探到 ${pe.candidates.length} 个可订阅源`, "success") : M("未发现标准 RSS，已提供「网页变更监控」兜底方案", "info");
      } catch (le) {
        M(le instanceof Error ? le.message : "网址嗅探失败", "error");
      } finally {
        ce(!1);
      }
    }
  }, J = async (f) => {
    H(!0);
    try {
      const V = await Z.upsertSource({ name: f.title, kind: f.kind, url: f.url, category: f.category || "tech", enabled: !0, fetch_now: !0 });
      await o();
      const le = V.fetch_result;
      le?.status === "error" ? M(`已订阅但首次抓取报错：${le.error || "请检查网络"}`, "warning") : M(`一键订阅《${f.title}》成功，入库 ${le?.inserted ?? 0} 条`, "success"), F("sources");
    } catch (V) {
      M(V instanceof Error ? V.message : "订阅失败", "error");
    } finally {
      H(!1);
    }
  }, ut = async () => {
    if (!I.webhook_url?.trim()) {
      M("请先填写 Webhook 推送地址", "warning");
      return;
    }
    _e(!0);
    try {
      const f = await Z.testWebhook({ webhook_type: I.webhook_type || "generic", webhook_url: I.webhook_url.trim() });
      M(`测试推送成功 (HTTP ${f.status || 200})`, "success");
    } catch (f) {
      M(f instanceof Error ? f.message : "测试推送失败", "error");
    } finally {
      _e(!1);
    }
  }, z = async () => {
    if (!G.trim()) {
      M("请先粘贴或选择 OPML 文件内容", "warning");
      return;
    }
    O(!0);
    try {
      const f = await Z.importOpml(G);
      await o(), M(`OPML 导入完成：解析 ${f.parsed} 个，新增 ${f.added} 个，跳过 ${f.skipped} 个`, "success"), D("");
    } catch (f) {
      M(f instanceof Error ? f.message : "OPML 导入失败", "error");
    } finally {
      O(!1);
    }
  }, Y = async () => {
    try {
      const f = await Z.exportOpml();
      kl(`astmora-signal-studio-${(/* @__PURE__ */ new Date()).toISOString().slice(0, 10)}.opml`, f.opml, "text/xml;charset=utf-8"), M(`已导出 ${f.count} 个订阅源为 OPML`, "success");
    } catch (f) {
      M(f instanceof Error ? f.message : "导出失败", "error");
    }
  }, de = async (f) => {
    f.preventDefault(), Oe(!0);
    try {
      const V = re.split(/[,，\s]+/).map((ye) => ye.trim()).filter((ye) => /^([01]?\d|2[0-3]):[0-5]\d$/.test(ye)).map((ye) => ye.length === 4 ? `0${ye}` : ye), le = { ...I, scheduled_brief_times: V.length > 0 ? V : ["08:30", "20:00"] }, pe = await Z.saveSettings(le);
      i(pe.settings), M("网络出口、采集与定时简报设置已保存", "success");
    } catch (V) {
      M(V instanceof Error ? V.message : "保存失败", "error");
    } finally {
      Oe(!1);
    }
  }, He = t.filter((f) => !j.trim() || f.name.toLowerCase().includes(j.toLowerCase()) || f.url.toLowerCase().includes(j.toLowerCase()));
  return n.jsx("div", { className: "fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-sm", children: n.jsxs("div", { className: "flex h-[82vh] w-full max-w-4xl flex-col overflow-hidden rounded-2xl border bg-background shadow-2xl", children: [n.jsxs("div", { className: "flex shrink-0 items-center justify-between border-b bg-chrome/70 px-5 py-3.5", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(gn, { className: "h-4 w-4 text-primary" }), n.jsx("h2", { className: "text-sm font-bold", children: "信源工坊 · RSSHub · OPML · 出海网络出口" })] }), n.jsx("button", { type: "button", onClick: l, className: "rounded-md p-1 text-muted-foreground hover:bg-accent hover:text-foreground", children: n.jsx(pr, { className: "h-4 w-4" }) })] }), n.jsx("div", { className: "flex shrink-0 flex-wrap gap-1 border-b bg-sidebar/50 px-4 py-2 text-xs", children: [{ id: "packs", label: "精选主题包", icon: su }, { id: "sources", label: `全部信源 (${t.length})`, icon: gn }, { id: "add", label: "添加 RSS / RSSHub / 网页监控", icon: Ca }, { id: "opml", label: "OPML 导入导出", icon: zi }, { id: "network", label: "网络 · 定时 · 推送", icon: mr }].map((f) => {
    const V = f.icon;
    return n.jsxs("button", { type: "button", onClick: () => F(f.id), className: `inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 font-medium transition ${m === f.id ? "bg-primary text-primary-foreground" : "text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: [n.jsx(V, { className: "h-3.5 w-3.5" }), f.label] }, f.id);
  }) }), n.jsxs("div", { className: "flex-1 overflow-y-auto p-5", children: [m === "packs" && n.jsx("div", { className: "grid grid-cols-1 gap-3 md:grid-cols-2", children: u.map((f) => {
    const V = t.filter((ye) => f.sourceIds.includes(ye.id)).filter((ye) => ye.enabled).length, le = V === f.sourceIds.length && f.sourceIds.length > 0, pe = v === f.id;
    return n.jsxs("div", { className: "flex flex-col justify-between rounded-xl border bg-card p-4", children: [n.jsxs("div", { children: [n.jsxs("div", { className: "flex items-center justify-between gap-2", children: [n.jsx("span", { className: "text-sm font-semibold", children: f.name }), n.jsxs("span", { className: "rounded-full bg-primary/15 px-2 py-0.5 text-[10px] font-semibold text-primary", children: [f.badge, " · ", V, "/", f.sourceIds.length] })] }), n.jsx("p", { className: "mt-1.5 text-xs leading-relaxed text-muted-foreground", children: f.description })] }), n.jsxs("div", { className: "mt-4 flex items-center justify-end gap-2", children: [V > 0 && n.jsx("button", { type: "button", disabled: pe, onClick: () => void Se(f, !1), className: "rounded-md border px-2.5 py-1 text-xs hover:bg-accent disabled:opacity-50", children: "全部停用" }), n.jsxs("button", { type: "button", disabled: pe, onClick: () => void Se(f, !0), className: "inline-flex items-center gap-1 rounded-md bg-primary px-3 py-1 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: [pe ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(po, { className: "h-3.5 w-3.5" }), le ? "重新抓取包内信源" : "一键启用并抓取"] })] })] }, f.id);
  }) }), m === "sources" && n.jsxs("div", { className: "space-y-3", children: [n.jsx("input", { type: "text", value: j, onChange: (f) => B(f.target.value), placeholder: "筛选信源名称或 URL...", className: "w-full rounded-lg border bg-card px-3 py-2 text-xs focus:outline-none focus:ring-1 focus:ring-primary" }), n.jsx("div", { className: "divide-y rounded-xl border bg-card", children: He.map((f) => n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-xs", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx("span", { className: "h-2 w-2 shrink-0 rounded-full", style: { backgroundColor: Wt(f.category) } }), n.jsx("span", { className: "font-semibold text-foreground", children: f.name }), n.jsxs("span", { className: "rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground", children: [f.kind, " · ", Qt(f.category)] }), f.last_status === "error" && n.jsxs("span", { className: "truncate rounded bg-destructive/15 px-1.5 py-0.5 text-[10px] text-destructive", title: f.last_error, children: ["失败: ", f.last_error.slice(0, 42)] })] }), n.jsxs("div", { className: "mt-0.5 truncate text-[11px] text-muted-foreground", children: [f.url, " · 已存 ", f.item_count, " 条 · ", f.last_fetched_at ? rt(f.last_fetched_at) : "未抓取"] })] }), n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsxs("label", { className: "flex cursor-pointer items-center gap-1 text-[11px] text-muted-foreground", children: [n.jsx("input", { type: "checkbox", checked: f.board, onChange: (V) => void be(f, { board: V.target.checked }), className: "accent-primary" }), "热榜卡片"] }), n.jsxs("label", { className: "flex cursor-pointer items-center gap-1 text-[11px]", children: [n.jsx("input", { type: "checkbox", checked: f.enabled, onChange: (V) => void be(f, { enabled: V.target.checked }), className: "accent-primary" }), "启用"] }), n.jsx("button", { type: "button", disabled: v === f.id, onClick: async () => {
    g(f.id);
    try {
      const V = await Z.fetchSource(f.id, !0);
      await o(), M(V.status === "error" ? `${f.name} 抓取失败：${V.error}` : `${f.name} 新增 ${V.inserted} 条`, V.status === "error" ? "error" : "success");
    } finally {
      g("");
    }
  }, className: "rounded border p-1 hover:bg-accent", title: "立即抓取", children: n.jsx(Dt, { className: `h-3.5 w-3.5 ${v === f.id ? "animate-spin" : ""}` }) }), n.jsx("button", { type: "button", onClick: () => void A(f), className: "rounded border p-1 text-muted-foreground hover:border-destructive/40 hover:text-destructive", title: "删除信源", children: n.jsx(lu, { className: "h-3.5 w-3.5" }) })] })] }, f.id)) })] }), m === "add" && n.jsxs("div", { className: "space-y-5", children: [n.jsxs("form", { onSubmit: (f) => void ee(f), className: "space-y-2.5 rounded-xl border border-primary/30 bg-primary/5 p-4", children: [n.jsx("div", { className: "flex items-center justify-between gap-2", children: n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-semibold text-primary", children: [n.jsx(Tr, { className: "h-3.5 w-3.5" }), "任意网址一键智能嗅探（贴入官网首页 / 博客 / GitHub 仓库 / B站 / Telegram）"] }) }), n.jsxs("div", { className: "flex gap-2", children: [n.jsx("input", { type: "text", value: C, onChange: (f) => Q(f.target.value), placeholder: "例如：https://blog.rust-lang.org 或 https://github.com/openai/codex", className: "flex-1 rounded-md border bg-background px-3 py-1.5 text-xs focus:outline-none focus:ring-1 focus:ring-primary" }), n.jsxs("button", { type: "submit", disabled: oe, className: "inline-flex shrink-0 items-center gap-1.5 rounded-md bg-primary px-3.5 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: [oe ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(Tr, { className: "h-3.5 w-3.5" }), "自动嗅探"] })] }), ue && n.jsxs("div", { className: "space-y-1.5 pt-1", children: [ue.candidates.map((f) => n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-card px-3 py-2 text-xs", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsx("span", { className: "rounded bg-primary/15 px-1.5 py-0.5 text-[10px] font-semibold text-primary", children: f.kind.toUpperCase() }), n.jsx("span", { className: "truncate font-semibold text-foreground", children: f.title })] }), n.jsx("div", { className: "mt-0.5 truncate font-mono text-[10.5px] text-muted-foreground", children: f.url })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [n.jsx("button", { type: "button", onClick: () => {
    $(f.kind), d(f.title), k(f.url), w(f.category || "tech");
  }, className: "rounded border px-2 py-1 text-[11px] hover:bg-accent", children: "填入下方" }), n.jsx("button", { type: "button", disabled: P, onClick: () => void J(f), className: "rounded bg-primary px-2.5 py-1 text-[11px] font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: "一键订阅" })] })] }, f.url)), n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed bg-card/70 px-3 py-2 text-xs", children: [n.jsxs("div", { className: "min-w-0 flex-1", children: [n.jsxs("span", { className: "font-medium text-foreground", children: ["兜底监控：", ue.web_watch_fallback.title] }), n.jsx("span", { className: "ml-2 text-[11px] text-muted-foreground", children: "（无 RSS 时自动以网页内容哈希追踪更新）" })] }), n.jsx("button", { type: "button", disabled: P, onClick: () => void J(ue.web_watch_fallback), className: "rounded border bg-background px-2.5 py-1 text-[11px] hover:bg-accent", children: "设为网页监控" })] })] })] }), n.jsxs("form", { onSubmit: (f) => void h(f), className: "space-y-3 rounded-xl border bg-card p-4", children: [n.jsx("div", { className: "text-xs font-semibold", children: "自定义订阅源（RSS / Atom / JSON Feed / 网页变更监控）" }), n.jsxs("div", { className: "grid grid-cols-1 gap-3 sm:grid-cols-3", children: [n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "采集类型" }), n.jsxs("select", { value: x, onChange: (f) => $(f.target.value), className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs", children: [n.jsx("option", { value: "rss", children: "RSS / Atom 订阅" }), n.jsx("option", { value: "json_feed", children: "JSON Feed 1.1" }), n.jsx("option", { value: "web_watch", children: "通用网页变更监控 (无 RSS)" })] })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "显示名称 *" }), n.jsx("input", { type: "text", value: p, onChange: (f) => d(f.target.value), placeholder: "例如：Anthropic Changelog", className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "分类" }), n.jsx("select", { value: S, onChange: (f) => w(f.target.value), className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs", children: r.map((f) => n.jsx("option", { value: f.id, children: f.label }, f.id)) })] })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "订阅地址 URL *（支持任意公开 HTTP/HTTPS 源或 RSSHub 路由）" }), n.jsx("input", { type: "url", value: c, onChange: (f) => k(f.target.value), placeholder: "https://example.com/feed.xml", className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] }), n.jsxs("div", { className: "flex items-center justify-between pt-1", children: [n.jsxs("label", { className: "flex cursor-pointer items-center gap-1.5 text-xs", children: [n.jsx("input", { type: "checkbox", checked: _, onChange: (f) => T(f.target.checked), className: "accent-primary" }), n.jsx("span", { children: "同时在「态势总览 → 多源实时热榜看板」展示为卡片" })] }), n.jsxs("button", { type: "submit", disabled: P, className: "inline-flex items-center gap-1 rounded-md bg-primary px-3.5 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: [P ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(Ca, { className: "h-3.5 w-3.5" }), "添加并立即抓取"] })] })] }), n.jsxs("div", { className: "rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "mb-2 flex items-center justify-between", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-semibold", children: [n.jsx(t1, { className: "h-4 w-4 text-primary" }), "RSSHub 万能路由快捷构造器"] }), n.jsxs("span", { className: "text-[11px] text-muted-foreground", children: ["当前实例：", I.rsshub_base_url || "https://rsshub.app", "（可在网络页修改为自建实例）"] })] }), n.jsx("div", { className: "grid grid-cols-1 gap-2 sm:grid-cols-2", children: a.map((f) => n.jsxs("button", { type: "button", onClick: () => K(f), className: "rounded-lg border bg-background/60 p-2.5 text-left transition hover:border-primary/40", children: [n.jsx("div", { className: "text-xs font-semibold text-foreground", children: f.name }), n.jsx("div", { className: "mt-0.5 font-mono text-[10px] text-primary", children: f.pathTemplate }), n.jsx("div", { className: "mt-0.5 text-[11px] text-muted-foreground", children: f.hint })] }, f.id)) })] })] }), m === "opml" && n.jsxs("div", { className: "space-y-4", children: [n.jsxs("div", { className: "flex items-center justify-between rounded-xl border bg-card p-4", children: [n.jsxs("div", { children: [n.jsx("div", { className: "text-xs font-semibold", children: "导出当前全部订阅为标准 OPML 2.0" }), n.jsx("div", { className: "mt-0.5 text-[11px] text-muted-foreground", children: "可无缝备份或迁移到 Folo、Miniflux、Feedly、NetNewsWire。" })] }), n.jsxs("button", { type: "button", onClick: () => void Y(), className: "inline-flex items-center gap-1.5 rounded-lg border bg-background px-3 py-1.5 text-xs font-medium hover:bg-accent", children: [n.jsx(ja, { className: "h-3.5 w-3.5" }), "导出 .opml"] })] }), n.jsxs("div", { className: "space-y-2.5 rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "flex items-center justify-between", children: [n.jsx("div", { className: "text-xs font-semibold", children: "批量导入 OPML（从其他阅读器零摩擦迁移）" }), n.jsxs("label", { className: "cursor-pointer rounded-md border bg-background px-2.5 py-1 text-[11px] hover:bg-accent", children: ["选择本地 .opml 文件", n.jsx("input", { type: "file", accept: ".opml,.xml,text/xml", className: "hidden", onChange: (f) => {
    const V = f.target.files?.[0];
    V && V.text().then((le) => D(le));
  } })] })] }), n.jsx("textarea", { rows: 8, value: G, onChange: (f) => D(f.target.value), placeholder: '粘贴 OPML XML 内容（包含 <outline xmlUrl="..." />）...', className: "w-full rounded-lg border bg-background p-2.5 font-mono text-[11px] focus:outline-none focus:ring-1 focus:ring-primary" }), n.jsx("div", { className: "flex justify-end", children: n.jsxs("button", { type: "button", disabled: R, onClick: () => void z(), className: "inline-flex items-center gap-1.5 rounded-lg bg-primary px-4 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: [R ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(zi, { className: "h-3.5 w-3.5" }), "解析并导入订阅源"] }) })] })] }), m === "network" && n.jsxs("form", { onSubmit: (f) => void de(f), className: "space-y-4", children: [n.jsxs("div", { className: "space-y-3 rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-semibold", children: [n.jsx(mr, { className: "h-4 w-4 text-primary" }), "海外信源出海通道（Astmora Mesh / SOCKS5 / HTTP 代理）"] }), n.jsxs("div", { className: "grid grid-cols-1 gap-3 sm:grid-cols-2", children: [n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "HTTP / SOCKS5 代理地址（留空则直连或沿用系统代理）" }), n.jsx("input", { type: "text", value: I.proxy_url, onChange: (f) => te({ ...I, proxy_url: f.target.value }), placeholder: "例如 socks5://127.0.0.1:1080 或 http://127.0.0.1:7890", className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "Astmora Mesh 透明出口节点（优先级高于代理）" }), n.jsxs("select", { value: I.mesh_node_id, onChange: (f) => te({ ...I, mesh_node_id: f.target.value }), className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs", children: [n.jsx("option", { value: "", children: "不使用 Mesh 转发（本机直连/代理）" }), se.map((f) => n.jsxs("option", { value: f.node_id, children: [f.name || f.node_id, " ", f.online ? "(在线)" : "(离线)"] }, f.node_id))] })] })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "RSSHub 实例根地址（支持自建内网或公网 RSSHub）" }), n.jsx("input", { type: "url", value: I.rsshub_base_url, onChange: (f) => te({ ...I, rsshub_base_url: f.target.value }), placeholder: "https://rsshub.app", className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] })] }), n.jsxs("div", { className: "space-y-3 rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-semibold", children: [n.jsx(p1, { className: "h-4 w-4 text-primary" }), "后台自动采集与隐私策略"] }), n.jsxs("div", { className: "grid grid-cols-1 gap-3 sm:grid-cols-2", children: [n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "后台自动巡检间隔（分钟）" }), n.jsx("input", { type: "number", min: 5, max: 360, value: I.auto_refresh_mins, onChange: (f) => te({ ...I, auto_refresh_mins: Number(f.target.value) }), className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] }), n.jsxs("div", { children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "未收藏旧文章保留天数（收藏与摘录永久保留）" }), n.jsx("input", { type: "number", min: 3, max: 365, value: I.retention_days, onChange: (f) => te({ ...I, retention_days: Number(f.target.value) }), className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] })] }), n.jsxs("div", { className: "flex flex-wrap gap-6 text-xs", children: [n.jsxs("label", { className: "flex cursor-pointer items-center gap-2", children: [n.jsx("input", { type: "checkbox", checked: I.auto_refresh_enabled, onChange: (f) => te({ ...I, auto_refresh_enabled: f.target.checked }), className: "accent-primary" }), n.jsx("span", { children: "开启后台定时增量拉取（自动遵循 ETag / Last-Modified）" })] }), n.jsxs("label", { className: "flex cursor-pointer items-center gap-2", children: [n.jsx("input", { type: "checkbox", checked: I.image_proxy_enabled, onChange: (f) => te({ ...I, image_proxy_enabled: f.target.checked }), className: "accent-primary" }), n.jsx("span", { children: "开启零追踪隐私图片代理（本地缓存并拦截跟踪像素）" })] })] }), n.jsxs("div", { className: "mt-2 space-y-2 border-t pt-3", children: [n.jsxs("label", { className: "flex cursor-pointer items-center gap-2 text-xs font-medium", children: [n.jsx("input", { type: "checkbox", checked: !!I.scheduled_brief_enabled, onChange: (f) => te({ ...I, scheduled_brief_enabled: f.target.checked }), className: "accent-primary" }), n.jsx("span", { children: "开启每日定时早 / 晚报自动出稿（离线写入「AI 简报」中心，免人工操作）" })] }), n.jsxs("div", { className: "pl-6", children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "定时出稿时刻（24 小时制 HH:MM，多个时刻用逗号分隔）" }), n.jsx("input", { type: "text", value: re, onChange: (f) => fe(f.target.value), placeholder: "08:30, 20:00", className: "w-full max-w-xs rounded-md border bg-background px-2.5 py-1.5 font-mono text-xs" })] })] })] }), n.jsxs("div", { className: "space-y-3 rounded-xl border bg-card p-4", children: [n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-2", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-semibold", children: [n.jsx(Nr, { className: "h-4 w-4 text-amber-500" }), "高危战情外部实时推送（飞书 / 钉钉 / 企业微信 / Telegram / Webhook）"] }), n.jsxs("label", { className: "flex cursor-pointer items-center gap-1.5 text-xs font-medium", children: [n.jsx("input", { type: "checkbox", checked: !!I.webhook_enabled, onChange: (f) => te({ ...I, webhook_enabled: f.target.checked }), className: "accent-primary" }), n.jsx("span", { children: "开启高信号外推" })] })] }), n.jsxs("div", { className: "grid grid-cols-1 gap-3 sm:grid-cols-12", children: [n.jsxs("div", { className: "sm:col-span-4", children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "推送通道类型" }), n.jsxs("select", { value: I.webhook_type || "generic", onChange: (f) => te({ ...I, webhook_type: f.target.value }), className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs", children: [n.jsx("option", { value: "feishu", children: "飞书群机器人（互动卡片）" }), n.jsx("option", { value: "dingtalk", children: "钉钉群机器人（Markdown）" }), n.jsx("option", { value: "wecom", children: "企业微信群机器人（Markdown）" }), n.jsx("option", { value: "telegram", children: "Telegram Bot（带 ?chat_id=...）" }), n.jsx("option", { value: "generic", children: "通用 JSON Webhook" })] })] }), n.jsxs("div", { className: "sm:col-span-5", children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "Webhook 地址" }), n.jsx("input", { type: "url", value: I.webhook_url || "", onChange: (f) => te({ ...I, webhook_url: f.target.value }), placeholder: "https://open.feishu.cn/open-apis/bot/v2/hook/...", className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] }), n.jsxs("div", { className: "sm:col-span-3", children: [n.jsx("label", { className: "mb-1 block text-[11px] text-muted-foreground", children: "最低触发信号分" }), n.jsx("input", { type: "number", min: 40, max: 99, value: I.webhook_min_score ?? 75, onChange: (f) => te({ ...I, webhook_min_score: Number(f.target.value) }), className: "w-full rounded-md border bg-background px-2.5 py-1.5 text-xs" })] })] }), n.jsxs("div", { className: "flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground", children: [n.jsx("span", { children: "触发条件：单篇命中高信号预警雷达，或触发「≥4源爆发共振 / 全球行情≥2.2%异动」复合战情警报。" }), n.jsxs("button", { type: "button", disabled: Ee, onClick: () => void ut(), className: "inline-flex items-center gap-1 rounded-md border bg-background px-2.5 py-1 text-xs font-medium text-foreground hover:bg-accent disabled:opacity-50", children: [Ee ? n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }) : n.jsx(d1, { className: "h-3.5 w-3.5 text-primary" }), "发送测试推送"] })] })] }), n.jsx("div", { className: "flex justify-end", children: n.jsxs("button", { type: "submit", disabled: Ae, className: "inline-flex items-center gap-1.5 rounded-lg bg-primary px-4 py-2 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50", children: [Ae && n.jsx(Pe, { className: "h-3.5 w-3.5 animate-spin" }), "保存网络与采集配置"] }) })] })] })] }) });
}
function Fs(e, t) {
  try {
    return new Intl.DateTimeFormat("zh-CN", { timeZone: t, hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: !1 }).format(e);
  } catch {
    return e.toISOString().slice(11, 19);
  }
}
function M1({ overview: e, bilingualMode: t, refreshingAll: r, refreshingMarkets: u, onRefreshAll: a, onRefreshMarkets: s, onOpenArticle: l, onOpenEntity: o, onDrillQuery: i, onExit: m }) {
  const [F, v] = b.useState(() => /* @__PURE__ */ new Date());
  if (b.useEffect(() => {
    const w = window.setInterval(() => v(/* @__PURE__ */ new Date()), 1e3);
    return () => window.clearInterval(w);
  }, []), !e) return null;
  const { markets: g, breaking: j = [], geo_hotspots: B = [], geo_arcs: x = [], indices: $, sector_matrix: p = [], clusters: d = [], alerts: c, top_entities: k = [] } = e, S = [...(c?.alerts || []).slice(0, 8).map((w) => ({ id: w.item_id || w.id, title: w.title, source: w.source_name, score: w.signal_score, ts: w.created_at, tag: w.radars?.[0] || "高信号预警", isAlert: !0 })), ...j.slice(0, 8).map((w) => ({ id: w.id, title: t && w.title_zh ? `${w.title_zh}（${w.title}）` : w.title, source: w.source_name, score: w.signal_score, ts: w.published_at, tag: "7x24 快讯", isAlert: !1 }))].slice(0, 14);
  return n.jsxs("div", { className: "flex h-full w-full flex-col overflow-hidden bg-background text-foreground", children: [n.jsxs("div", { className: "flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-chrome/90 px-4 py-2", children: [n.jsxs("div", { className: "flex flex-wrap items-center gap-3", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsxs("span", { className: "relative flex h-2.5 w-2.5", children: [n.jsx("span", { className: "absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-75" }), n.jsx("span", { className: "relative inline-flex h-2.5 w-2.5 rounded-full bg-emerald-500" })] }), n.jsx("span", { className: "text-xs font-bold tracking-wider uppercase", children: "Astmora 全球战情指挥大屏 · WAR ROOM" })] }), n.jsxs("div", { className: "hidden items-center gap-3 rounded-lg border bg-card/80 px-3 py-1 font-mono text-[11px] md:flex", children: [n.jsxs("span", { className: "inline-flex items-center gap-1 text-muted-foreground", children: [n.jsx(Ra, { className: "h-3 w-3 text-primary" }), "北京 ", n.jsx("strong", { className: "text-foreground", children: Fs(F, "Asia/Shanghai") })] }), n.jsx("span", { className: "text-border", children: "|" }), n.jsxs("span", { className: "text-muted-foreground", children: ["纽约 ", n.jsx("strong", { className: "text-foreground", children: Fs(F, "America/New_York") })] }), n.jsx("span", { className: "text-border", children: "|" }), n.jsxs("span", { className: "text-muted-foreground", children: ["UTC ", n.jsx("strong", { className: "text-foreground", children: Fs(F, "UTC") })] })] })] }), n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsxs("span", { className: "hidden items-center gap-1 text-[11px] text-muted-foreground lg:inline-flex", children: [n.jsx(Ia, { className: "h-3.5 w-3.5 text-emerald-500" }), "26 路直连 · 自动实时巡检"] }), n.jsxs("button", { type: "button", disabled: r, onClick: a, className: "inline-flex items-center gap-1 rounded-md border bg-card px-2.5 py-1 text-xs font-medium hover:bg-accent disabled:opacity-50", children: [n.jsx(Dt, { className: `h-3.5 w-3.5 ${r ? "animate-spin" : ""}` }), "立即刷新"] }), n.jsxs("button", { type: "button", onClick: m, className: "inline-flex items-center gap-1 rounded-md bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground hover:opacity-90", title: "退出战情大屏 (快捷键 Esc / w)", children: [n.jsx(u0, { className: "h-3.5 w-3.5" }), "退出大屏"] })] })] }), n.jsx("div", { className: "flex-1 overflow-y-auto p-3 pb-20", children: n.jsxs("div", { className: "space-y-3", children: [n.jsx(p0, { quotes: g?.quotes || [], breaking: j, bilingualMode: t, refreshingMarkets: u, onRefreshMarkets: s, onOpenBreaking: (w, _) => l(w, _), onSearchQuery: (w) => {
    m(), i(w);
  } }), n.jsxs("div", { className: "grid grid-cols-1 gap-3 xl:grid-cols-12", children: [n.jsx("div", { className: "xl:col-span-7", children: n.jsx(x0, { hotspots: B, arcs: x, indices: $, bilingualMode: t, onOpenArticle: (w, _) => l(w, _), onSearchRegion: (w) => {
    m(), i(w);
  } }) }), n.jsxs("div", { className: "flex flex-col rounded-xl border bg-card p-3.5 xl:col-span-5", children: [n.jsxs("div", { className: "mb-2.5 flex items-center justify-between border-b pb-2", children: [n.jsxs("div", { className: "flex items-center gap-1.5 text-xs font-bold", children: [n.jsx(Na, { className: "h-4 w-4 text-rose-500" }), n.jsx("span", { children: "实时战情电报 & 复合预警流" })] }), (c?.unread || 0) > 0 && n.jsxs("span", { className: "inline-flex items-center gap-1 rounded-full bg-rose-500/15 px-2 py-0.5 font-mono text-[10px] font-semibold text-rose-600 dark:text-rose-400", children: [n.jsx(Nr, { className: "h-3 w-3" }), c?.unread, " 未读预警"] })] }), n.jsx("div", { className: "max-h-[420px] flex-1 divide-y divide-border/50 overflow-y-auto pr-1", children: S.map((w, _) => n.jsxs("button", { type: "button", onClick: () => w.id && l(w.id), className: "block w-full py-2 text-left transition hover:bg-accent/50", children: [n.jsxs("div", { className: "flex items-center justify-between gap-2 text-[10px]", children: [n.jsxs("div", { className: "flex min-w-0 items-center gap-1.5", children: [n.jsx("span", { className: `shrink-0 rounded px-1.5 py-0.2 font-semibold ${w.isAlert ? "bg-rose-500/15 text-rose-600 dark:text-rose-400" : "bg-amber-500/15 text-amber-700 dark:text-amber-300"}`, children: w.tag }), n.jsx("span", { className: "truncate font-medium text-muted-foreground", children: w.source })] }), n.jsxs("div", { className: "flex shrink-0 items-center gap-1.5 font-mono text-muted-foreground", children: [w.score > 0 && n.jsx("span", { className: "font-bold text-amber-500", children: w.score }), n.jsx("span", { children: rt(w.ts) })] })] }), n.jsx("div", { className: "mt-1 line-clamp-2 text-xs font-medium leading-snug text-foreground", children: w.title })] }, `${w.id}-${_}`)) })] })] }), n.jsxs("div", { className: "grid grid-cols-1 items-start gap-3 xl:grid-cols-12", children: [n.jsx("div", { className: "xl:col-span-7", children: n.jsx(f0, { sectors: p, bilingualMode: t, compact: !0, onOpenArticle: (w) => l(w), onDrillQuery: (w) => {
    m(), i(w);
  } }) }), n.jsxs("div", { className: "space-y-3 xl:col-span-5", children: [n.jsxs("div", { className: "rounded-xl border bg-card p-3.5", children: [n.jsxs("div", { className: "mb-2 flex items-center justify-between text-xs font-bold", children: [n.jsxs("span", { className: "inline-flex items-center gap-1.5", children: [n.jsx(su, { className: "h-4 w-4 text-violet-500" }), "焦点跨源共振与视角光谱"] }), n.jsx("span", { className: "text-[10.5px] font-normal text-muted-foreground", children: "Top 4" })] }), n.jsx("div", { className: "space-y-2", children: d.slice(0, 4).map((w) => n.jsxs("button", { type: "button", onClick: () => l(w.primary_item_id), className: "block w-full rounded-lg border bg-background/70 p-2.5 text-left transition hover:border-primary/40", children: [n.jsxs("div", { className: "flex items-start justify-between gap-2", children: [n.jsx("span", { className: "line-clamp-1 text-xs font-semibold text-foreground", children: w.title }), n.jsxs("span", { className: "shrink-0 rounded-full bg-violet-500/15 px-1.5 py-0.2 text-[10px] font-semibold text-violet-600 dark:text-violet-400", children: [w.source_count, " 源"] })] }), w.perspectives && w.perspectives.length > 0 && n.jsx("div", { className: "mt-1.5 flex h-1.5 w-full overflow-hidden rounded-full bg-muted", children: w.perspectives.map((_) => n.jsx("div", { style: { width: `${_.pct}%`, backgroundColor: _.color }, title: `${_.label} ${_.pct}%` }, _.id)) }), w.blindspot && n.jsx("div", { className: "mt-1 text-[10px] text-muted-foreground", children: w.blindspot.text })] }, w.id)) })] }), k.length > 0 && n.jsxs("div", { className: "rounded-xl border bg-card p-3.5", children: [n.jsxs("div", { className: "mb-2 flex items-center gap-1.5 text-xs font-bold", children: [n.jsx(mr, { className: "h-4 w-4 text-primary" }), "高频活跃实体（点击进入图谱档案）"] }), n.jsx("div", { className: "flex flex-wrap gap-1.5", children: k.slice(0, 10).map((w) => n.jsxs("button", { type: "button", onClick: () => {
    m(), o(w.id);
  }, className: "inline-flex items-center gap-1.5 rounded-full border bg-background px-2.5 py-1 text-[11px] hover:border-primary hover:text-primary", children: [n.jsx("span", { className: `h-1.5 w-1.5 rounded-full ${w.sentiment.score >= 15 ? "bg-emerald-500" : w.sentiment.score <= -15 ? "bg-rose-500" : "bg-slate-400"}` }), n.jsx("span", { className: "font-medium", children: w.label.split(" / ")[0] }), n.jsx("span", { className: "font-mono text-[10px] text-muted-foreground", children: w.mentions_7d })] }, w.id)) })] })] })] })] }) })] });
}
const $1 = { proxy_url: "", mesh_node_id: "", rsshub_base_url: "https://rsshub.app", auto_refresh_enabled: !0, auto_refresh_mins: 20, retention_days: 30, reader_font_size: 15, default_view: "overview", image_proxy_enabled: !0, scheduled_brief_enabled: !0, scheduled_brief_times: ["08:30", "20:00"], webhook_enabled: !1, webhook_type: "generic", webhook_url: "", webhook_min_score: 75 };
function L1() {
  const [e, t] = b.useState(() => {
    const N = Tu.getItem("active_tab");
    return N && ["overview", "entities", "reader", "radars", "briefs", "library"].includes(N) ? N : "overview";
  }), [r, u] = b.useState(null), [a, s] = b.useState([]), [l, o] = b.useState([]), [i, m] = b.useState([]), [F, v] = b.useState([]), [g, j] = b.useState([]), [B, x] = b.useState($1), [$, p] = b.useState(!1), [d, c] = b.useState(!1), [k, S] = b.useState(0), [w, _] = b.useState(() => Tu.getItem("bilingual") === "1"), [T, P] = b.useState(!1), [H, C] = b.useState(!1), [Q, oe] = b.useState(""), [ce, ue] = b.useState(!1), [E, G] = b.useState(!1), [D, R] = b.useState(!1), [O, I] = b.useState(() => Date.now()), [te, re] = b.useState(0), [fe, se] = b.useState(void 0), [ge, Ae] = b.useState(""), [Oe, Ee] = b.useState(""), [_e, Se] = b.useState(null), [be, A] = b.useState(!1), [h, K] = b.useState([]);
  b.useEffect(() => {
    const N = (X) => {
      if ((X.ctrlKey || X.metaKey) && X.key.toLowerCase() === "k") {
        X.preventDefault(), C((ke) => !ke);
        return;
      }
      if (X.key === "Escape") {
        H ? C(!1) : ce ? ue(!1) : E ? G(!1) : _e || be ? (Se(null), A(!1)) : D && R(!1);
        return;
      }
      const ae = X.composedPath?.()[0] ?? X.target;
      ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.isContentEditable) || (X.key === "/" && e !== "reader" ? (X.preventDefault(), C(!0)) : X.key === "w" && !H && !E && !_e && (X.preventDefault(), R((ke) => !ke)));
    };
    return window.addEventListener("keydown", N), () => window.removeEventListener("keydown", N);
  }, [E, ce, _e, be, H, D, e]);
  const ee = b.useRef(!1), J = b.useCallback(async (N) => {
    const X = N !== void 0 ? N : k, [ae, ke, y, U] = await Promise.all([Z.overview(48, X), Z.listSources(), Z.listPresets(), Z.getSettings()]);
    return u(ae), s(ke.sources), o(ae.radars), m(y.categories), v(y.packs), j(y.rsshub_templates), x(U.settings), I(ae.server_ts || Date.now()), re(0), Ti(ae.stats.unread_high_signal, ae.stats.today_items), ae;
  }, [k]);
  b.useEffect(() => {
    const N = window.setInterval(() => {
      Z.pollUpdates(O).then((X) => {
        X.new_items_count > 0 && (D ? J() : re(X.new_items_count)), u((ae) => ae && { ...ae, markets: X.markets?.quotes?.length ? X.markets : ae.markets, alerts: ae.alerts ? { ...ae.alerts, unread: X.unread_alerts } : ae.alerts }), Ti(X.unread_high_signal, X.today_items);
      }).catch(() => {
      });
    }, 3e4);
    return () => window.clearInterval(N);
  }, [O, D, J]);
  const ut = async () => {
    c(!0);
    try {
      const N = await Z.markets(!0);
      u((X) => X && { ...X, markets: N }), M("全球市场实时行情已更新", "success");
    } catch (N) {
      M(N instanceof Error ? N.message : "行情刷新失败", "error");
    } finally {
      c(!1);
    }
  }, z = (N) => {
    S(N), J(N);
  }, Y = async () => {
    const N = !w;
    if (_(N), Tu.setItem("bilingual", N ? "1" : "0"), !N || !r || T) return;
    const X = [...r.high_signal || [], ...r.breaking || [], ...(r.boards || []).flatMap((ke) => ke.items.slice(0, 6)), ...(r.geo_hotspots || []).flatMap((ke) => ke.items.slice(0, 4))], ae = Array.from(new Set(X.filter((ke) => !ke.title_zh && !/[\u4e00-\u9fff]{3}/.test(ke.title)).map((ke) => ke.id))).slice(0, 18);
    if (ae.length !== 0) {
      P(!0);
      try {
        const ke = await Z.translateTitles(ae);
        ke.count > 0 && (await J(), M(`已为 ${ke.count} 条英文焦点标题生成双语译文（已本地缓存）`, "success"));
      } catch {
        M("双语翻译请求超时，稍后可重试", "warning");
      } finally {
        P(!1);
      }
    }
  }, de = async (N) => {
    try {
      await Z.muteTerm(N, !0), await J(), M(`已解除静音：${N}`, "info");
    } catch {
    }
  }, He = b.useCallback(async () => {
    if (!$) {
      p(!0);
      try {
        const N = await Z.fetchAll({ force: !0 });
        N.busy ? M("正在抓取中，请稍候...", "info") : (await J(), N.new_alerts?.length > 0 && F1(N.new_alerts), M(`刷新完成：成功 ${N.ok}/${N.fetched} 源，新增 ${N.inserted} 条${N.new_alerts?.length ? `，高信号预警 ${N.new_alerts.length} 条` : ""}`, N.failed > 0 && N.ok === 0 ? "warning" : "success"));
      } catch (N) {
        M(N instanceof Error ? N.message : "抓取失败", "error");
      } finally {
        p(!1);
      }
    }
  }, [$, J]);
  b.useEffect(() => {
    ee.current || (ee.current = !0, J().then((N) => {
      N.stats.total_items === 0 && N.stats.enabled_sources > 0 && He();
    }).catch((N) => {
      M(N instanceof Error ? N.message : "初始化情报台失败", "error");
    }));
  }, [J, He]);
  const f = (N) => {
    t(N), Tu.setItem("active_tab", N), ys(`情报资讯台 · ${z1(N)}`, { active_tab: N, today_items: String(r?.stats.today_items ?? 0), high_signal: String(r?.stats.high_signal_items ?? 0) });
  }, V = async (N, X) => {
    if (e === "reader") {
      Ae(N);
      return;
    }
    X && X.length > 0 && K(X), A(!0);
    try {
      let ae = (await Z.getItem(N)).item;
      ae.is_read || (ae = (await Z.markItem(N, { is_read: !0 })).item, J()), Se(ae), ys(`正在阅读：${ae.title.slice(0, 60)}`, { item_id: ae.id, source: ae.source_name, url: ae.url, signal_score: String(ae.signal_score) });
    } catch (ae) {
      M(ae instanceof Error ? ae.message : "打开文章失败", "error");
    } finally {
      A(!1);
    }
  }, le = async (N) => {
    const X = await Z.fetchSource(N, !0);
    await J(), X.status === "error" ? M(`刷新失败：${X.error || "网络异常"}`, "error") : M(`刷新完成，新增 ${X.inserted} 条`, "success");
  }, pe = (N) => {
    x((X) => ({ ...X, reader_font_size: N })), Z.saveSettings({ reader_font_size: N }).catch(() => {
    });
  }, ye = () => {
    Ge("请先阅读 news-studio 的 SKILL.md，调用 `news_overview` 查看当前全网跨源热点与高信号雷达预警，用 5 条以内重点告诉我今天最值得关注的变化，并问我想深挖哪一条。", "已呼出 Astmora 情报助手");
  }, yr = [{ id: "overview", label: "态势总览 & 热榜", shortLabel: "总览", icon: Si }, { id: "entities", label: "实体图谱", shortLabel: "实体", icon: mr }, { id: "reader", label: "沉浸阅读流", shortLabel: "阅读", icon: Kp, badge: r?.stats.unread_items }, { id: "radars", label: "主题雷达", shortLabel: "雷达", icon: cn, badge: r?.stats.unread_high_signal }, { id: "briefs", label: "AI 简报", shortLabel: "简报", icon: xo, badge: r?.stats.brief_count }, { id: "library", label: "收藏 & 摘录", shortLabel: "收藏", icon: _r, badge: r?.stats.starred_items }], vr = _e ? h.indexOf(_e.id) : -1, xu = vr > 0 ? h[vr - 1] : "", hu = vr >= 0 && vr < h.length - 1 ? h[vr + 1] : "";
  return n.jsxs("div", { className: "flex h-full w-full max-w-full flex-col overflow-hidden bg-background text-foreground", children: [n.jsxs("header", { className: "flex w-full min-w-0 shrink-0 items-center justify-between gap-2 border-b bg-chrome/80 px-3 py-1.5", children: [n.jsxs("div", { className: "flex min-w-0 flex-1 items-center gap-2 overflow-x-auto", children: [n.jsxs("div", { className: "flex shrink-0 items-center gap-2 pr-0.5", children: [n.jsx("div", { className: "flex h-7 w-7 items-center justify-center rounded-lg bg-primary text-primary-foreground shadow-sm", children: n.jsx(Si, { className: "h-4 w-4" }) }), n.jsxs("div", { className: "hidden leading-tight xl:block", children: [n.jsx("div", { className: "text-xs font-bold tracking-tight", children: "情报资讯台" }), n.jsx("div", { className: "text-[10px] text-muted-foreground", children: "Signal Studio" })] })] }), n.jsx("nav", { className: "flex shrink-0 items-center gap-0.5 lg:gap-1", children: yr.map((N) => {
    const X = N.icon, ae = e === N.id;
    return n.jsxs("button", { type: "button", onClick: () => f(N.id), className: `inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg px-1.5 py-1.5 text-xs font-medium transition lg:gap-1.5 lg:px-2.5 ${ae ? "bg-primary text-primary-foreground shadow-sm" : "text-muted-foreground hover:bg-accent hover:text-foreground"}`, children: [n.jsx(X, { className: "h-3.5 w-3.5 shrink-0" }), n.jsx("span", { className: "hidden lg:inline", children: N.label }), n.jsx("span", { className: "lg:hidden", children: N.shortLabel }), N.badge !== void 0 && N.badge > 0 && n.jsx("span", { className: `hidden rounded-full px-1.5 py-0.2 font-mono text-[10px] xl:inline ${ae ? "bg-primary-foreground/20 text-primary-foreground" : "bg-muted text-muted-foreground"}`, children: N.badge > 999 ? "999+" : N.badge })] }, N.id);
  }) })] }), n.jsxs("div", { className: "flex shrink-0 items-center gap-1.5", children: [te > 0 && n.jsxs("button", { type: "button", onClick: () => void J(), className: "inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border border-emerald-500/40 bg-emerald-500/15 px-2 py-1 text-[11px] font-semibold text-emerald-700 transition hover:bg-emerald-500 hover:text-white dark:text-emerald-300", title: "后台已自动采集到新资讯，点击立即同步视图", children: [n.jsx("span", { className: "h-1.5 w-1.5 animate-pulse rounded-full bg-emerald-500" }), "+", te, " 新情报"] }), n.jsxs("button", { type: "button", onClick: () => R(!0), className: "hidden shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border bg-card px-2 py-1.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground md:inline-flex", title: "进入沉浸式全球战情指挥大屏 (快捷键 w)", children: [n.jsx($i, { className: "h-3.5 w-3.5 shrink-0 text-emerald-500" }), n.jsx("span", { className: "hidden 2xl:inline", children: "战情大屏" })] }), n.jsxs("button", { type: "button", onClick: () => C(!0), className: "inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border bg-card px-2 py-1.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground", title: "全局命令面板 & FTS5 极速检索 (Ctrl+K 或 /)", children: [n.jsx(Tr, { className: "h-3.5 w-3.5 shrink-0" }), n.jsx("span", { className: "hidden 2xl:inline", children: "命令 / 检索" })] }), n.jsxs("button", { type: "button", disabled: T, onClick: () => void Y(), className: `inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border px-2 py-1.5 text-xs font-medium transition ${w ? "border-primary/40 bg-primary/15 text-primary" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, title: "一键开启/关闭英文标题中英双语对照（自动本地持久化缓存）", children: [T ? n.jsx(Pe, { className: "h-3.5 w-3.5 shrink-0 animate-spin" }) : n.jsx(vl, { className: "h-3.5 w-3.5 shrink-0" }), n.jsx("span", { className: "hidden xl:inline", children: "双语" })] }), n.jsxs("button", { type: "button", onClick: () => ue((N) => !N), className: `relative inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border px-2 py-1.5 text-xs font-medium transition ${ce || (r?.alerts?.unread || 0) > 0 ? "border-amber-500/40 bg-amber-500/10 text-amber-700 dark:text-amber-300" : "bg-card text-muted-foreground hover:bg-accent hover:text-foreground"}`, title: "高信号预警中心（雷达命中历史记录与一键直达）", children: [n.jsx(Nr, { className: "h-3.5 w-3.5 shrink-0" }), (r?.alerts?.unread || 0) > 0 && n.jsx("span", { className: "rounded-full bg-rose-500 px-1.5 py-0.2 font-mono text-[10px] font-bold text-white", children: (r?.alerts?.unread || 0) > 99 ? "99+" : r?.alerts?.unread })] }), n.jsxs("button", { type: "button", onClick: ye, className: "inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border border-primary/30 bg-primary/10 px-2.5 py-1.5 text-xs font-medium text-primary hover:bg-primary hover:text-primary-foreground", title: "让 Astmora AI 智能体总结今日高信号情报", children: [n.jsx(Ze, { className: "h-3.5 w-3.5 shrink-0" }), n.jsx("span", { className: "hidden lg:inline", children: "问 AI 要点" })] }), n.jsxs("button", { type: "button", onClick: () => G(!0), className: "inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border bg-card px-2.5 py-1.5 text-xs font-medium hover:bg-accent", title: "管理信源、主题包、RSSHub、OPML 与代理/Mesh 出口", children: [n.jsx(gn, { className: "h-3.5 w-3.5 shrink-0 text-primary" }), n.jsx("span", { className: "hidden md:inline", children: "信源工坊" })] }), n.jsxs("button", { type: "button", disabled: $, onClick: () => void He(), className: "inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg bg-primary px-2.5 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-60", title: "并发抓取全部已启用信源", children: [n.jsx(Dt, { className: `h-3.5 w-3.5 shrink-0 ${$ ? "animate-spin" : ""}` }), n.jsx("span", { className: "hidden md:inline", children: $ ? "采集中" : "刷新" })] })] })] }), n.jsxs("div", { className: "relative min-h-0 flex-1 overflow-hidden", children: [D ? n.jsx(M1, { overview: r, bilingualMode: w, refreshingAll: $, refreshingMarkets: d, onRefreshAll: () => void He(), onRefreshMarkets: () => void ut(), onOpenArticle: (N, X) => void V(N, X), onOpenEntity: (N) => {
    Ee(N), f("entities");
  }, onDrillQuery: (N) => {
    se({ view: "all", query: N }), f("reader");
  }, onExit: () => R(!1) }) : n.jsxs(n.Fragment, { children: [e === "overview" && n.jsx(A1, { overview: r, refreshingAll: $, refreshingMarkets: d, maxTier: k, bilingualMode: w, onChangeMaxTier: z, onRefreshAll: () => void He(), onRefreshMarkets: () => void ut(), onRefreshSource: le, onOpenArticle: (N, X) => void V(N, X), onJumpToView: (N, X) => {
    N === "reader" ? (se(X), f("reader")) : f(N);
  }, onOpenSourceStudio: () => G(!0), onRemoveMutedTerm: (N) => void de(N), onOverviewChanged: async () => {
    await J();
  }, onOpenEntity: (N) => {
    Ee(N), f("entities");
  } }), e === "entities" && n.jsx(j1, { initialEntityId: Oe, bilingualMode: w, onOpenArticle: (N, X) => void V(N, X), onDataChanged: async () => {
    await J();
  } }), e === "reader" && n.jsx(_1, { sources: a, radars: l, categories: i, stats: r?.stats || null, initialFilter: fe, initialItemId: ge, fontSize: B.reader_font_size, imageProxyEnabled: B.image_proxy_enabled, bilingualMode: w, onChangeFontSize: pe, onRefreshSource: le, onStatsChanged: () => void J(), onActiveArticleChanged: (N) => {
    N && ys(`正在阅读：${N.title.slice(0, 60)}`, { item_id: N.id, source: N.source_name, url: N.url, signal_score: String(N.signal_score) });
  } }), e === "radars" && n.jsx(D1, { radars: l, categories: i, onRadarsChanged: async () => {
    await J();
  }, onViewRadarItems: (N) => {
    se({ view: "all", radar_id: N, source_id: "", category: "" }), f("reader");
  } }), (e === "briefs" || e === "library") && n.jsx(k1, { mode: e, categories: i, onOpenArticle: (N, X) => void V(N, X), onStatsChanged: () => void J() })] }), (_e || be) && n.jsxs("div", { className: "fixed inset-0 z-40 flex justify-end bg-black/35 backdrop-blur-[1px]", children: [n.jsx("div", { className: "flex-1", onClick: () => {
    Se(null), A(!1);
  } }), n.jsx("div", { className: "h-full w-full max-w-3xl border-l bg-background shadow-2xl", children: n.jsx(m0, { item: _e, loading: be, fontSize: B.reader_font_size, imageProxyEnabled: B.image_proxy_enabled, onChangeFontSize: pe, onItemUpdated: (N) => {
    Se(N), J();
  }, onClose: () => {
    Se(null), A(!1);
  }, onPrev: xu ? () => void V(xu) : void 0, onNext: hu ? () => void V(hu) : void 0, onMutedChanged: () => void J(), compactHeader: !0 }) })] })] }), H && (() => {
    const N = Q.trim().toLowerCase(), X = [{ id: "act-warroom", label: D ? "退出全球战情指挥大屏" : "进入全球战情指挥大屏 (War Room)", hint: "快捷键 w", icon: $i, run: () => R((y) => !y) }, { id: "act-refresh", label: "并发刷新全部已启用信源", hint: "实时抓取", icon: Dt, run: () => void He() }, { id: "act-entities", label: "打开实体情报知识图谱 & 情绪档案", hint: "关系图谱", icon: mr, run: () => {
      R(!1), f("entities");
    } }, { id: "act-bilingual", label: w ? "关闭英文标题中英双语译文" : "开启英文标题中英双语对照", hint: "自动缓存", icon: vl, run: () => void Y() }, { id: "act-alerts", label: `打开高信号预警中心 (${r?.alerts?.unread || 0} 未读)`, hint: "战情预警", icon: Nr, run: () => ue(!0) }, { id: "act-sources", label: "打开信源工坊 · 网址嗅探 · 定时与 Webhook 推送", hint: "配置中心", icon: gn, run: () => G(!0) }].filter((y) => !N || y.label.toLowerCase().includes(N) || y.hint.includes(N)), ae = (r?.top_entities || []).filter((y) => !N || y.label.toLowerCase().includes(N) || y.id.includes(N)).slice(0, 5), ke = (r?.storylines || []).filter((y) => !N || y.title.toLowerCase().includes(N)).slice(0, 3);
    return n.jsx("div", { className: "fixed inset-0 z-50 flex items-start justify-center bg-black/45 px-4 pt-16 backdrop-blur-[1px]", onClick: () => C(!1), children: n.jsxs("div", { onClick: (y) => y.stopPropagation(), className: "w-full max-w-xl overflow-hidden rounded-2xl border bg-card shadow-2xl", children: [n.jsxs("form", { onSubmit: (y) => {
      y.preventDefault();
      const U = Q.trim();
      C(!1), U && (R(!1), se({ view: "all", query: U }), f("reader"));
    }, className: "flex items-center gap-2 border-b px-3.5 py-2.5", children: [n.jsx(Tr, { className: "h-4 w-4 shrink-0 text-primary" }), n.jsx("input", { autoFocus: !0, type: "text", value: Q, onChange: (y) => oe(y.target.value), placeholder: "输入关键词全文检索，或快速直达实体图谱、专题与指挥动作 (Ctrl+K)...", className: "flex-1 bg-transparent text-sm text-foreground focus:outline-none" }), Q.trim() && n.jsx("button", { type: "submit", className: "rounded-lg bg-primary px-2.5 py-1 text-xs font-medium text-primary-foreground hover:opacity-90", children: "搜全文 ↵" })] }), n.jsxs("div", { className: "max-h-[60vh] space-y-3 overflow-y-auto p-3 text-xs", children: [ae.length > 0 && n.jsxs("div", { children: [n.jsx("div", { className: "mb-1 px-1.5 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground", children: "热议实体档案" }), n.jsx("div", { className: "flex flex-wrap gap-1.5 px-1", children: ae.map((y) => n.jsxs("button", { type: "button", onClick: () => {
      C(!1), R(!1), Ee(y.id), f("entities");
    }, className: "inline-flex items-center gap-1.5 rounded-full border bg-background px-2.5 py-1 text-[11px] hover:border-primary hover:text-primary", children: [n.jsx(mr, { className: "h-3 w-3 text-primary" }), n.jsx("span", { children: y.label }), n.jsx("span", { className: "font-mono text-[10px] text-muted-foreground", children: y.mentions_7d })] }, y.id)) })] }), ke.length > 0 && n.jsxs("div", { children: [n.jsx("div", { className: "mb-1 px-1.5 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground", children: "7 日追踪专题" }), n.jsx("div", { className: "space-y-0.5", children: ke.map((y) => n.jsxs("button", { type: "button", onClick: () => {
      C(!1), R(!1), f("overview");
    }, className: "flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-left hover:bg-accent", children: [n.jsxs("span", { className: "inline-flex items-center gap-2 font-medium text-foreground", children: [n.jsx(Rr, { className: "h-3.5 w-3.5 text-primary" }), y.title] }), n.jsxs("span", { className: "font-mono text-[10px] text-muted-foreground", children: ["7日 ", y.total_7d, " 条"] })] }, y.id)) })] }), X.length > 0 && n.jsxs("div", { children: [n.jsx("div", { className: "mb-1 px-1.5 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground", children: "快捷指挥动作" }), n.jsx("div", { className: "space-y-0.5", children: X.map((y) => {
      const U = y.icon;
      return n.jsxs("button", { type: "button", onClick: () => {
        C(!1), y.run();
      }, className: "flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-left hover:bg-accent", children: [n.jsxs("span", { className: "inline-flex items-center gap-2 text-foreground", children: [n.jsx(U, { className: "h-3.5 w-3.5 text-primary" }), y.label] }), n.jsx("span", { className: "rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground", children: y.hint })] }, y.id);
    }) })] }), Q.trim() && n.jsxs("button", { type: "button", onClick: () => {
      const y = Q.trim();
      C(!1), R(!1), se({ view: "all", query: y }), f("reader");
    }, className: "flex w-full items-center justify-between rounded-lg border border-primary/30 bg-primary/10 px-3 py-2 text-primary hover:bg-primary hover:text-primary-foreground", children: [n.jsxs("span", { className: "inline-flex items-center gap-1.5 font-medium", children: [n.jsx(wl, { className: "h-3.5 w-3.5" }), "在全库 FTS5 中深度搜索「", Q.trim(), "」"] }), n.jsx("span", { className: "font-mono text-[10px]", children: "Enter ↵" })] })] })] }) });
  })(), ce && n.jsxs("div", { className: "fixed inset-0 z-40 flex justify-end bg-black/35 backdrop-blur-[1px]", children: [n.jsx("div", { className: "flex-1", onClick: () => ue(!1) }), n.jsxs("div", { className: "flex h-full w-full max-w-md flex-col border-l bg-background shadow-2xl", children: [n.jsxs("div", { className: "flex shrink-0 items-center justify-between border-b bg-chrome/70 px-4 py-3", children: [n.jsxs("div", { className: "flex items-center gap-2", children: [n.jsx(Nr, { className: "h-4 w-4 text-amber-500" }), n.jsx("span", { className: "text-sm font-bold", children: "高信号预警中心" }), (r?.alerts?.unread || 0) > 0 && n.jsxs("span", { className: "rounded-full bg-rose-500/15 px-2 py-0.5 font-mono text-[10px] font-semibold text-rose-600 dark:text-rose-400", children: [r?.alerts?.unread, " 未读"] })] }), n.jsxs("div", { className: "flex items-center gap-1.5", children: [(r?.alerts?.unread || 0) > 0 && n.jsxs("button", { type: "button", onClick: async () => {
    await Z.markAlertsRead(""), await J(), M("所有预警已标为已读", "success");
  }, className: "inline-flex items-center gap-1 rounded-md border bg-card px-2 py-1 text-[11px] hover:bg-accent", children: [n.jsx(r0, { className: "h-3 w-3" }), "全部已读"] }), n.jsx("button", { type: "button", onClick: () => ue(!1), className: "rounded-md border bg-card p-1 text-muted-foreground hover:bg-accent hover:text-foreground", children: n.jsx(pr, { className: "h-4 w-4" }) })] })] }), n.jsxs("div", { className: "shrink-0 border-b bg-amber-500/5 px-4 py-2 text-[11px] text-muted-foreground", children: ["当信源命中开启预警的主题雷达时，将持久化沉淀到此列表，并同步推送", " ", n.jsx("code", { className: "rounded bg-muted px-1 font-mono text-[10px]", children: "news_studio.high_signal" }), " ", "事件至 Astmora 自动化触发总线。"] }), n.jsx("div", { className: "flex-1 divide-y divide-border/60 overflow-y-auto", children: (r?.alerts?.alerts || []).length === 0 ? n.jsxs("div", { className: "flex h-56 flex-col items-center justify-center gap-2 px-6 text-center text-xs text-muted-foreground", children: [n.jsx(Nr, { className: "h-8 w-8 opacity-25" }), n.jsx("div", { children: "暂无雷达预警记录" }), n.jsx("button", { type: "button", onClick: () => {
    ue(!1), f("radars");
  }, className: "rounded-md border bg-card px-3 py-1 text-xs font-medium text-foreground hover:bg-accent", children: "前往配置主题雷达阈值" })] }) : (r?.alerts?.alerts || []).map((N) => n.jsxs("button", { type: "button", onClick: async () => {
    N.is_read || await Z.markAlertsRead(N.id), ue(!1), J(), N.item_id && V(N.item_id);
  }, className: `block w-full px-4 py-3 text-left transition hover:bg-accent/50 ${N.is_read ? "opacity-75" : "bg-amber-500/[0.04]"}`, children: [n.jsxs("div", { className: "mb-1 flex items-center justify-between gap-2 text-[10px] text-muted-foreground", children: [n.jsxs("div", { className: "flex min-w-0 items-center gap-1.5", children: [!N.is_read && n.jsx("span", { className: "h-1.5 w-1.5 shrink-0 rounded-full bg-rose-500" }), n.jsx("span", { className: "truncate font-medium text-foreground/85", children: N.source_name }), n.jsxs("span", { children: ["· ", rt(N.created_at)] })] }), n.jsx("span", { className: "shrink-0 rounded bg-amber-500/15 px-1.5 py-0.5 font-mono font-semibold text-amber-600 dark:text-amber-400", children: N.signal_score })] }), n.jsx("div", { className: "line-clamp-2 text-xs font-semibold leading-snug text-foreground", children: N.title }), N.radars?.length > 0 && n.jsx("div", { className: "mt-1.5 flex flex-wrap gap-1", children: N.radars.slice(0, 3).map((X) => n.jsx("span", { className: "rounded bg-amber-500/10 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300", children: X }, X)) })] }, N.id)) })] })] }), n.jsx(S1, { open: E, sources: a, categories: i, packs: F, rsshubTemplates: g, settings: B, onClose: () => G(!1), onDataChanged: async () => {
    await J();
  }, onSettingsSaved: (N) => x(N) })] });
}
function z1(e) {
  switch (e) {
    case "overview":
      return "态势总览与热榜";
    case "entities":
      return "实体情报图谱";
    case "reader":
      return "沉浸阅读流";
    case "radars":
      return "主题雷达";
    case "briefs":
      return "AI 简报";
    case "library":
      return "收藏与摘录";
  }
}
function Sr(e) {
  if (!e) return null;
  const t = e.trim(), r = /^#([0-9a-f])([0-9a-f])([0-9a-f])$/i.exec(t);
  if (r) return [parseInt(r[1] + r[1], 16), parseInt(r[2] + r[2], 16), parseInt(r[3] + r[3], 16)];
  const u = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})/i.exec(t);
  if (u) return [parseInt(u[1], 16), parseInt(u[2], 16), parseInt(u[3], 16)];
  const a = /^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/i.exec(t);
  if (a) return [Math.max(0, Math.min(255, Math.round(Number(a[1])))), Math.max(0, Math.min(255, Math.round(Number(a[2])))), Math.max(0, Math.min(255, Math.round(Number(a[3]))))];
  if (typeof document < "u") try {
    const s = document.createElement("canvas").getContext("2d");
    if (s) {
      s.fillStyle = "#000000", s.fillStyle = t;
      const l = s.fillStyle;
      if (l !== "#000000" || t === "#000" || t === "#000000" || t === "black") return Sr(l);
    }
  } catch {
  }
  return null;
}
function $e(e) {
  return `${e[0]} ${e[1]} ${e[2]}`;
}
function ws(e, t, r) {
  return [Math.round(e[0] + (t[0] - e[0]) * r), Math.round(e[1] + (t[1] - e[1]) * r), Math.round(e[2] + (t[2] - e[2]) * r)];
}
function Es(e) {
  return (0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2] + 0.06498 * e[2]) / 255 < 0.55;
}
let h0 = null;
function Hi(e) {
  h0 = e;
}
function P1(e) {
  return e ?? h0 ?? document.documentElement;
}
function ht(e, t, r, u) {
  const a = Sr(e[t]);
  if (a) return a;
  if (typeof document < "u") {
    if (u) {
      const o = window.getComputedStyle(u).getPropertyValue(t).trim(), i = Sr(o);
      if (i) return i;
    }
    const s = window.getComputedStyle(document.documentElement).getPropertyValue(t).trim(), l = Sr(s);
    if (l) return l;
  }
  return r;
}
function Ui(e, t) {
  const r = P1(t), u = e?.vars ?? {}, a = Sr(u["--astmora-bg"]) ?? (typeof document < "u" ? Sr(window.getComputedStyle(r).getPropertyValue("--astmora-bg").trim()) ?? Sr(window.getComputedStyle(document.documentElement).getPropertyValue("--astmora-bg").trim()) : null), s = e?.mode === "dark" ? !0 : e?.mode === "light" ? !1 : a !== null ? Es(a) : r.classList.contains("dark") || document.documentElement.classList.contains("dark") || typeof window < "u" && !!window.matchMedia?.("(prefers-color-scheme: dark)")?.matches, l = s ? "dark" : "light";
  r.classList.toggle("dark", s), r.style.colorScheme = l, e?.theme && (r.dataset.theme = e.theme);
  const o = a ?? (s ? [17, 20, 20] : [246, 248, 250]), i = ht(u, "--astmora-fg", s ? [242, 245, 244] : [28, 33, 39], r), m = ht(u, "--astmora-panel", s ? [12, 15, 15] : [238, 241, 245], r), F = ht(u, "--astmora-card", s ? [23, 27, 27] : [255, 255, 255], r), v = ht(u, "--astmora-card-fg", i, r), g = ht(u, "--astmora-muted", s ? [28, 34, 34] : [237, 240, 245], r), j = ht(u, "--astmora-muted-fg", s ? [150, 160, 158] : [82, 91, 102], r), B = ht(u, "--astmora-accent", s ? [34, 41, 41] : [229, 234, 241], r), x = ht(u, "--astmora-accent-fg", i, r), $ = ht(u, "--astmora-brand", s ? [30, 135, 85] : [22, 119, 78], r), p = ht(u, "--astmora-border", s ? [34, 42, 41] : [223, 228, 236], r), d = ht(u, "--astmora-border-accent", s ? [48, 58, 57] : [202, 210, 222], r), c = ht(u, "--astmora-destructive", s ? [217, 83, 79] : [192, 57, 43], r), k = Es($) ? [255, 255, 255] : [17, 20, 20], S = Es(c) ? [255, 255, 255] : [17, 20, 20], w = ws(m, o, 0.25), _ = ws(m, p, 0.2), T = ws(g, B, 0.45), P = { "--background": $e(o), "--foreground": $e(i), "--chrome": $e(w), "--sidebar": $e(m), "--statusbar": $e(_), "--card": $e(F), "--card-foreground": $e(v), "--primary": $e($), "--primary-foreground": $e(k), "--secondary": $e(T), "--secondary-foreground": $e(x), "--muted": $e(g), "--muted-foreground": $e(j), "--accent": $e(B), "--accent-foreground": $e(x), "--destructive": $e(c), "--destructive-foreground": $e(S), "--border": $e(p), "--input": $e(d), "--ring": $e($) };
  for (const [C, Q] of Object.entries(P)) r.style.setProperty(C, Q);
  const H = u["--astmora-radius"];
  return H && r.style.setProperty("--radius", H), s;
}
const T1 = '*,:before,:after{--tw-border-spacing-x: 0;--tw-border-spacing-y: 0;--tw-translate-x: 0;--tw-translate-y: 0;--tw-rotate: 0;--tw-skew-x: 0;--tw-skew-y: 0;--tw-scale-x: 1;--tw-scale-y: 1;--tw-pan-x: ;--tw-pan-y: ;--tw-pinch-zoom: ;--tw-scroll-snap-strictness: proximity;--tw-gradient-from-position: ;--tw-gradient-via-position: ;--tw-gradient-to-position: ;--tw-ordinal: ;--tw-slashed-zero: ;--tw-numeric-figure: ;--tw-numeric-spacing: ;--tw-numeric-fraction: ;--tw-ring-inset: ;--tw-ring-offset-width: 0px;--tw-ring-offset-color: #fff;--tw-ring-color: rgb(59 130 246 / .5);--tw-ring-offset-shadow: 0 0 #0000;--tw-ring-shadow: 0 0 #0000;--tw-shadow: 0 0 #0000;--tw-shadow-colored: 0 0 #0000;--tw-blur: ;--tw-brightness: ;--tw-contrast: ;--tw-grayscale: ;--tw-hue-rotate: ;--tw-invert: ;--tw-saturate: ;--tw-sepia: ;--tw-drop-shadow: ;--tw-backdrop-blur: ;--tw-backdrop-brightness: ;--tw-backdrop-contrast: ;--tw-backdrop-grayscale: ;--tw-backdrop-hue-rotate: ;--tw-backdrop-invert: ;--tw-backdrop-opacity: ;--tw-backdrop-saturate: ;--tw-backdrop-sepia: ;--tw-contain-size: ;--tw-contain-layout: ;--tw-contain-paint: ;--tw-contain-style: }::backdrop{--tw-border-spacing-x: 0;--tw-border-spacing-y: 0;--tw-translate-x: 0;--tw-translate-y: 0;--tw-rotate: 0;--tw-skew-x: 0;--tw-skew-y: 0;--tw-scale-x: 1;--tw-scale-y: 1;--tw-pan-x: ;--tw-pan-y: ;--tw-pinch-zoom: ;--tw-scroll-snap-strictness: proximity;--tw-gradient-from-position: ;--tw-gradient-via-position: ;--tw-gradient-to-position: ;--tw-ordinal: ;--tw-slashed-zero: ;--tw-numeric-figure: ;--tw-numeric-spacing: ;--tw-numeric-fraction: ;--tw-ring-inset: ;--tw-ring-offset-width: 0px;--tw-ring-offset-color: #fff;--tw-ring-color: rgb(59 130 246 / .5);--tw-ring-offset-shadow: 0 0 #0000;--tw-ring-shadow: 0 0 #0000;--tw-shadow: 0 0 #0000;--tw-shadow-colored: 0 0 #0000;--tw-blur: ;--tw-brightness: ;--tw-contrast: ;--tw-grayscale: ;--tw-hue-rotate: ;--tw-invert: ;--tw-saturate: ;--tw-sepia: ;--tw-drop-shadow: ;--tw-backdrop-blur: ;--tw-backdrop-brightness: ;--tw-backdrop-contrast: ;--tw-backdrop-grayscale: ;--tw-backdrop-hue-rotate: ;--tw-backdrop-invert: ;--tw-backdrop-opacity: ;--tw-backdrop-saturate: ;--tw-backdrop-sepia: ;--tw-contain-size: ;--tw-contain-layout: ;--tw-contain-paint: ;--tw-contain-style: }*,:before,:after{box-sizing:border-box;border-width:0;border-style:solid;border-color:#e5e7eb}:before,:after{--tw-content: ""}html,:host{line-height:1.5;-webkit-text-size-adjust:100%;-moz-tab-size:4;-o-tab-size:4;tab-size:4;font-family:Segoe UI Variable Text,Segoe UI,PingFang SC,Microsoft YaHei UI,Microsoft YaHei,system-ui,sans-serif;font-feature-settings:normal;font-variation-settings:normal;-webkit-tap-highlight-color:transparent}body{margin:0;line-height:inherit}hr{height:0;color:inherit;border-top-width:1px}abbr:where([title]){-webkit-text-decoration:underline dotted;text-decoration:underline dotted}h1,h2,h3,h4,h5,h6{font-size:inherit;font-weight:inherit}a{color:inherit;text-decoration:inherit}b,strong{font-weight:bolder}code,kbd,samp,pre{font-family:Cascadia Mono,JetBrains Mono,Consolas,ui-monospace,monospace;font-feature-settings:normal;font-variation-settings:normal;font-size:1em}small{font-size:80%}sub,sup{font-size:75%;line-height:0;position:relative;vertical-align:baseline}sub{bottom:-.25em}sup{top:-.5em}table{text-indent:0;border-color:inherit;border-collapse:collapse}button,input,optgroup,select,textarea{font-family:inherit;font-feature-settings:inherit;font-variation-settings:inherit;font-size:100%;font-weight:inherit;line-height:inherit;letter-spacing:inherit;color:inherit;margin:0;padding:0}button,select{text-transform:none}button,input:where([type=button]),input:where([type=reset]),input:where([type=submit]){-webkit-appearance:button;background-color:transparent;background-image:none}:-moz-focusring{outline:auto}:-moz-ui-invalid{box-shadow:none}progress{vertical-align:baseline}::-webkit-inner-spin-button,::-webkit-outer-spin-button{height:auto}[type=search]{-webkit-appearance:textfield;outline-offset:-2px}::-webkit-search-decoration{-webkit-appearance:none}::-webkit-file-upload-button{-webkit-appearance:button;font:inherit}summary{display:list-item}blockquote,dl,dd,h1,h2,h3,h4,h5,h6,hr,figure,p,pre{margin:0}fieldset{margin:0;padding:0}legend{padding:0}ol,ul,menu{list-style:none;margin:0;padding:0}dialog{padding:0}textarea{resize:vertical}input::-moz-placeholder,textarea::-moz-placeholder{opacity:1;color:#9ca3af}input::placeholder,textarea::placeholder{opacity:1;color:#9ca3af}button,[role=button]{cursor:pointer}:disabled{cursor:default}img,svg,video,canvas,audio,iframe,embed,object{display:block;vertical-align:middle}img,video{max-width:100%;height:auto}[hidden]:where(:not([hidden=until-found])){display:none}:root,:host,#root{color-scheme:light;--background: 246 248 250;--foreground: 28 33 39;--chrome: 240 243 246;--sidebar: 238 241 245;--statusbar: 234 238 243;--card: 255 255 255;--card-foreground: 28 33 39;--primary: 22 119 78;--primary-foreground: 255 255 255;--secondary: 235 238 243;--secondary-foreground: 28 33 39;--muted: 237 240 245;--muted-foreground: 82 91 102;--accent: 229 234 241;--accent-foreground: 28 33 39;--destructive: 192 57 43;--destructive-foreground: 255 255 255;--border: 223 228 236;--input: 202 210 222;--ring: 22 119 78;--radius: .5rem}.dark{color-scheme:dark;--background: 17 20 20;--foreground: 242 245 244;--chrome: 14 17 17;--sidebar: 12 15 15;--statusbar: 14 18 18;--card: 23 27 27;--card-foreground: 242 245 244;--primary: 30 135 85;--primary-foreground: 255 255 255;--secondary: 30 36 36;--secondary-foreground: 242 245 244;--muted: 28 34 34;--muted-foreground: 150 160 158;--accent: 34 41 41;--accent-foreground: 242 245 244;--destructive: 217 83 79;--destructive-foreground: 255 255 255;--border: 34 42 41;--input: 48 58 57;--ring: 30 135 85}*{--tw-border-opacity: 1;border-color:rgb(var(--border) / var(--tw-border-opacity, 1))}:host,html,body,#root{height:100%;width:100%;max-width:100%;overflow:hidden}:host,body,#root{font-family:-apple-system,BlinkMacSystemFont,Segoe UI,Roboto,PingFang SC,Microsoft YaHei,sans-serif;overscroll-behavior:none;-moz-user-select:none;user-select:none;-webkit-user-select:none}input,textarea,pre,code,.signal-prose,.select-text{-moz-user-select:text;user-select:text;-webkit-user-select:text}.container{width:100%}@media (min-width: 640px){.container{max-width:640px}}@media (min-width: 768px){.container{max-width:768px}}@media (min-width: 1024px){.container{max-width:1024px}}@media (min-width: 1280px){.container{max-width:1280px}}@media (min-width: 1536px){.container{max-width:1536px}}.pointer-events-none{pointer-events:none}.visible{visibility:visible}.fixed{position:fixed}.absolute{position:absolute}.relative{position:relative}.inset-0{inset:0}.-left-\\[18px\\]{left:-18px}.left-2{left:.5rem}.left-2\\.5{left:.625rem}.right-2{right:.5rem}.top-1\\.5{top:.375rem}.top-2{top:.5rem}.z-30{z-index:30}.z-40{z-index:40}.z-50{z-index:50}.col-span-2{grid-column:span 2 / span 2}.mx-auto{margin-left:auto;margin-right:auto}.mb-0\\.5{margin-bottom:.125rem}.mb-1{margin-bottom:.25rem}.mb-1\\.5{margin-bottom:.375rem}.mb-2{margin-bottom:.5rem}.mb-2\\.5{margin-bottom:.625rem}.mb-3{margin-bottom:.75rem}.mb-4{margin-bottom:1rem}.ml-1{margin-left:.25rem}.ml-2{margin-left:.5rem}.ml-3{margin-left:.75rem}.ml-auto{margin-left:auto}.mr-0\\.5{margin-right:.125rem}.mr-2{margin-right:.5rem}.mt-0\\.5{margin-top:.125rem}.mt-1{margin-top:.25rem}.mt-1\\.5{margin-top:.375rem}.mt-2{margin-top:.5rem}.mt-2\\.5{margin-top:.625rem}.mt-3{margin-top:.75rem}.mt-3\\.5{margin-top:.875rem}.mt-4{margin-top:1rem}.mt-6{margin-top:1.5rem}.line-clamp-1{overflow:hidden;display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:1}.line-clamp-2{overflow:hidden;display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2}.block{display:block}.inline-block{display:inline-block}.inline{display:inline}.flex{display:flex}.inline-flex{display:inline-flex}.grid{display:grid}.hidden{display:none}.h-1\\.5{height:.375rem}.h-10{height:2.5rem}.h-16{height:4rem}.h-2{height:.5rem}.h-2\\.5{height:.625rem}.h-3{height:.75rem}.h-3\\.5{height:.875rem}.h-4{height:1rem}.h-40{height:10rem}.h-48{height:12rem}.h-5{height:1.25rem}.h-56{height:14rem}.h-6{height:1.5rem}.h-64{height:16rem}.h-7{height:1.75rem}.h-8{height:2rem}.h-\\[2px\\]{height:2px}.h-\\[340px\\]{height:340px}.h-\\[82vh\\]{height:82vh}.h-auto{height:auto}.h-full{height:100%}.max-h-64{max-height:16rem}.max-h-72{max-height:18rem}.max-h-\\[420px\\]{max-height:420px}.max-h-\\[60vh\\]{max-height:60vh}.min-h-0{min-height:0px}.w-1\\.5{width:.375rem}.w-10{width:2.5rem}.w-14{width:3.5rem}.w-2{width:.5rem}.w-2\\.5{width:.625rem}.w-3{width:.75rem}.w-3\\.5{width:.875rem}.w-4{width:1rem}.w-44{width:11rem}.w-5{width:1.25rem}.w-56{width:14rem}.w-64{width:16rem}.w-7{width:1.75rem}.w-8{width:2rem}.w-\\[320px\\]{width:320px}.w-full{width:100%}.min-w-0{min-width:0px}.max-w-2xl{max-width:42rem}.max-w-3xl{max-width:48rem}.max-w-4xl{max-width:56rem}.max-w-5xl{max-width:64rem}.max-w-full{max-width:100%}.max-w-md{max-width:28rem}.max-w-sm{max-width:24rem}.max-w-xl{max-width:36rem}.max-w-xs{max-width:20rem}.flex-1{flex:1 1 0%}.shrink-0{flex-shrink:0}.transform{transform:translate(var(--tw-translate-x),var(--tw-translate-y)) rotate(var(--tw-rotate)) skew(var(--tw-skew-x)) skewY(var(--tw-skew-y)) scaleX(var(--tw-scale-x)) scaleY(var(--tw-scale-y))}@keyframes ping{75%,to{transform:scale(2);opacity:0}}.animate-ping{animation:ping 1s cubic-bezier(0,0,.2,1) infinite}@keyframes pulse{50%{opacity:.5}}.animate-pulse{animation:pulse 2s cubic-bezier(.4,0,.6,1) infinite}@keyframes spin{to{transform:rotate(360deg)}}.animate-spin{animation:spin 1s linear infinite}.cursor-pointer{cursor:pointer}.select-none{-webkit-user-select:none;-moz-user-select:none;user-select:none}.grid-cols-1{grid-template-columns:repeat(1,minmax(0,1fr))}.grid-cols-2{grid-template-columns:repeat(2,minmax(0,1fr))}.grid-cols-3{grid-template-columns:repeat(3,minmax(0,1fr))}.flex-col{flex-direction:column}.flex-wrap{flex-wrap:wrap}.items-start{align-items:flex-start}.items-end{align-items:flex-end}.items-center{align-items:center}.items-baseline{align-items:baseline}.justify-end{justify-content:flex-end}.justify-center{justify-content:center}.justify-between{justify-content:space-between}.gap-0\\.5{gap:.125rem}.gap-1{gap:.25rem}.gap-1\\.5{gap:.375rem}.gap-2{gap:.5rem}.gap-2\\.5{gap:.625rem}.gap-3{gap:.75rem}.gap-3\\.5{gap:.875rem}.gap-4{gap:1rem}.gap-6{gap:1.5rem}.gap-\\[2px\\]{gap:2px}.space-y-0\\.5>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(.125rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(.125rem * var(--tw-space-y-reverse))}.space-y-1>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(.25rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(.25rem * var(--tw-space-y-reverse))}.space-y-1\\.5>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(.375rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(.375rem * var(--tw-space-y-reverse))}.space-y-2>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(.5rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(.5rem * var(--tw-space-y-reverse))}.space-y-2\\.5>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(.625rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(.625rem * var(--tw-space-y-reverse))}.space-y-3>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(.75rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(.75rem * var(--tw-space-y-reverse))}.space-y-4>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(1rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(1rem * var(--tw-space-y-reverse))}.space-y-5>:not([hidden])~:not([hidden]){--tw-space-y-reverse: 0;margin-top:calc(1.25rem * calc(1 - var(--tw-space-y-reverse)));margin-bottom:calc(1.25rem * var(--tw-space-y-reverse))}.divide-y>:not([hidden])~:not([hidden]){--tw-divide-y-reverse: 0;border-top-width:calc(1px * calc(1 - var(--tw-divide-y-reverse)));border-bottom-width:calc(1px * var(--tw-divide-y-reverse))}.divide-border\\/50>:not([hidden])~:not([hidden]){border-color:rgb(var(--border) / .5)}.divide-border\\/60>:not([hidden])~:not([hidden]){border-color:rgb(var(--border) / .6)}.overflow-hidden{overflow:hidden}.overflow-visible{overflow:visible}.overflow-x-auto{overflow-x:auto}.overflow-y-auto{overflow-y:auto}.truncate{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.whitespace-nowrap{white-space:nowrap}.whitespace-pre-wrap{white-space:pre-wrap}.rounded{border-radius:.25rem}.rounded-2xl{border-radius:1rem}.rounded-full{border-radius:9999px}.rounded-lg{border-radius:calc(var(--radius) + 2px)}.rounded-md{border-radius:var(--radius)}.rounded-sm{border-radius:calc(var(--radius) - 2px)}.rounded-xl{border-radius:.75rem}.rounded-l-md{border-top-left-radius:var(--radius);border-bottom-left-radius:var(--radius)}.rounded-r-md{border-top-right-radius:var(--radius);border-bottom-right-radius:var(--radius)}.rounded-t{border-top-left-radius:.25rem;border-top-right-radius:.25rem}.border{border-width:1px}.border-b{border-bottom-width:1px}.border-l{border-left-width:1px}.border-l-2{border-left-width:2px}.border-r{border-right-width:1px}.border-t{border-top-width:1px}.border-dashed{border-style:dashed}.border-amber-500\\/25{border-color:#f59e0b40}.border-amber-500\\/30{border-color:#f59e0b4d}.border-amber-500\\/35{border-color:#f59e0b59}.border-amber-500\\/40{border-color:#f59e0b66}.border-amber-500\\/50{border-color:#f59e0b80}.border-border{--tw-border-opacity: 1;border-color:rgb(var(--border) / var(--tw-border-opacity, 1))}.border-border\\/40{border-color:rgb(var(--border) / .4)}.border-border\\/50{border-color:rgb(var(--border) / .5)}.border-border\\/80{border-color:rgb(var(--border) / .8)}.border-destructive\\/40{border-color:rgb(var(--destructive) / .4)}.border-emerald-500\\/30{border-color:#10b9814d}.border-emerald-500\\/35{border-color:#10b98159}.border-emerald-500\\/40{border-color:#10b98166}.border-primary{--tw-border-opacity: 1;border-color:rgb(var(--primary) / var(--tw-border-opacity, 1))}.border-primary\\/25{border-color:rgb(var(--primary) / .25)}.border-primary\\/30{border-color:rgb(var(--primary) / .3)}.border-primary\\/35{border-color:rgb(var(--primary) / .35)}.border-primary\\/40{border-color:rgb(var(--primary) / .4)}.border-rose-500\\/30{border-color:#f43f5e4d}.border-rose-500\\/35{border-color:#f43f5e59}.border-sky-500\\/35{border-color:#0ea5e959}.border-transparent{border-color:transparent}.border-violet-500\\/30{border-color:#8b5cf64d}.border-violet-500\\/35{border-color:#8b5cf659}.bg-amber-500{--tw-bg-opacity: 1;background-color:rgb(245 158 11 / var(--tw-bg-opacity, 1))}.bg-amber-500\\/10{background-color:#f59e0b1a}.bg-amber-500\\/15{background-color:#f59e0b26}.bg-amber-500\\/5{background-color:#f59e0b0d}.bg-amber-500\\/\\[0\\.04\\]{background-color:#f59e0b0a}.bg-amber-500\\/\\[0\\.06\\]{background-color:#f59e0b0f}.bg-background{--tw-bg-opacity: 1;background-color:rgb(var(--background) / var(--tw-bg-opacity, 1))}.bg-background\\/60{background-color:rgb(var(--background) / .6)}.bg-background\\/70{background-color:rgb(var(--background) / .7)}.bg-background\\/80{background-color:rgb(var(--background) / .8)}.bg-black\\/35{background-color:#00000059}.bg-black\\/45{background-color:#00000073}.bg-black\\/50{background-color:#00000080}.bg-card{--tw-bg-opacity: 1;background-color:rgb(var(--card) / var(--tw-bg-opacity, 1))}.bg-card\\/40{background-color:rgb(var(--card) / .4)}.bg-card\\/70{background-color:rgb(var(--card) / .7)}.bg-card\\/80{background-color:rgb(var(--card) / .8)}.bg-card\\/95{background-color:rgb(var(--card) / .95)}.bg-chrome\\/40{background-color:rgb(var(--chrome) / .4)}.bg-chrome\\/50{background-color:rgb(var(--chrome) / .5)}.bg-chrome\\/60{background-color:rgb(var(--chrome) / .6)}.bg-chrome\\/70{background-color:rgb(var(--chrome) / .7)}.bg-chrome\\/80{background-color:rgb(var(--chrome) / .8)}.bg-chrome\\/90{background-color:rgb(var(--chrome) / .9)}.bg-destructive{--tw-bg-opacity: 1;background-color:rgb(var(--destructive) / var(--tw-bg-opacity, 1))}.bg-destructive\\/15{background-color:rgb(var(--destructive) / .15)}.bg-emerald-400{--tw-bg-opacity: 1;background-color:rgb(52 211 153 / var(--tw-bg-opacity, 1))}.bg-emerald-500{--tw-bg-opacity: 1;background-color:rgb(16 185 129 / var(--tw-bg-opacity, 1))}.bg-emerald-500\\/10{background-color:#10b9811a}.bg-emerald-500\\/15{background-color:#10b98126}.bg-emerald-500\\/\\[0\\.06\\]{background-color:#10b9810f}.bg-muted{--tw-bg-opacity: 1;background-color:rgb(var(--muted) / var(--tw-bg-opacity, 1))}.bg-muted-foreground\\/40{background-color:rgb(var(--muted-foreground) / .4)}.bg-muted\\/30{background-color:rgb(var(--muted) / .3)}.bg-muted\\/40{background-color:rgb(var(--muted) / .4)}.bg-muted\\/45{background-color:rgb(var(--muted) / .45)}.bg-muted\\/50{background-color:rgb(var(--muted) / .5)}.bg-muted\\/60{background-color:rgb(var(--muted) / .6)}.bg-muted\\/70{background-color:rgb(var(--muted) / .7)}.bg-orange-500\\/15{background-color:#f9731626}.bg-primary{--tw-bg-opacity: 1;background-color:rgb(var(--primary) / var(--tw-bg-opacity, 1))}.bg-primary-foreground\\/20{background-color:rgb(var(--primary-foreground) / .2)}.bg-primary\\/10{background-color:rgb(var(--primary) / .1)}.bg-primary\\/15{background-color:rgb(var(--primary) / .15)}.bg-primary\\/30{background-color:rgb(var(--primary) / .3)}.bg-primary\\/5{background-color:rgb(var(--primary) / .05)}.bg-primary\\/80{background-color:rgb(var(--primary) / .8)}.bg-primary\\/\\[0\\.04\\]{background-color:rgb(var(--primary) / .04)}.bg-rose-500{--tw-bg-opacity: 1;background-color:rgb(244 63 94 / var(--tw-bg-opacity, 1))}.bg-rose-500\\/10{background-color:#f43f5e1a}.bg-rose-500\\/15{background-color:#f43f5e26}.bg-rose-500\\/5{background-color:#f43f5e0d}.bg-rose-500\\/\\[0\\.06\\]{background-color:#f43f5e0f}.bg-rose-600{--tw-bg-opacity: 1;background-color:rgb(225 29 72 / var(--tw-bg-opacity, 1))}.bg-sidebar{--tw-bg-opacity: 1;background-color:rgb(var(--sidebar) / var(--tw-bg-opacity, 1))}.bg-sidebar\\/40{background-color:rgb(var(--sidebar) / .4)}.bg-sidebar\\/50{background-color:rgb(var(--sidebar) / .5)}.bg-sidebar\\/60{background-color:rgb(var(--sidebar) / .6)}.bg-sidebar\\/70{background-color:rgb(var(--sidebar) / .7)}.bg-sky-500\\/10{background-color:#0ea5e91a}.bg-sky-500\\/15{background-color:#0ea5e926}.bg-slate-400{--tw-bg-opacity: 1;background-color:rgb(148 163 184 / var(--tw-bg-opacity, 1))}.bg-slate-400\\/70{background-color:#94a3b8b3}.bg-transparent{background-color:transparent}.bg-violet-500{--tw-bg-opacity: 1;background-color:rgb(139 92 246 / var(--tw-bg-opacity, 1))}.bg-violet-500\\/10{background-color:#8b5cf61a}.bg-violet-500\\/15{background-color:#8b5cf626}.fill-amber-500{fill:#f59e0b}.fill-current{fill:currentColor}.fill-foreground{fill:rgb(var(--foreground) / 1)}.fill-muted-foreground{fill:rgb(var(--muted-foreground) / 1)}.fill-muted-foreground\\/15{fill:rgb(var(--muted-foreground) / .15)}.fill-muted-foreground\\/25{fill:rgb(var(--muted-foreground) / .25)}.fill-primary\\/30{fill:rgb(var(--primary) / .3)}.stroke-muted-foreground\\/30{stroke:rgb(var(--muted-foreground) / .3)}.object-cover{-o-object-fit:cover;object-fit:cover}.p-0\\.5{padding:.125rem}.p-1{padding:.25rem}.p-1\\.5{padding:.375rem}.p-2{padding:.5rem}.p-2\\.5{padding:.625rem}.p-3{padding:.75rem}.p-3\\.5{padding:.875rem}.p-4{padding:1rem}.p-5{padding:1.25rem}.px-1{padding-left:.25rem;padding-right:.25rem}.px-1\\.5{padding-left:.375rem;padding-right:.375rem}.px-2{padding-left:.5rem;padding-right:.5rem}.px-2\\.5{padding-left:.625rem;padding-right:.625rem}.px-3{padding-left:.75rem;padding-right:.75rem}.px-3\\.5{padding-left:.875rem;padding-right:.875rem}.px-4{padding-left:1rem;padding-right:1rem}.px-5{padding-left:1.25rem;padding-right:1.25rem}.px-6{padding-left:1.5rem;padding-right:1.5rem}.py-0\\.5{padding-top:.125rem;padding-bottom:.125rem}.py-1{padding-top:.25rem;padding-bottom:.25rem}.py-1\\.5{padding-top:.375rem;padding-bottom:.375rem}.py-10{padding-top:2.5rem;padding-bottom:2.5rem}.py-12{padding-top:3rem;padding-bottom:3rem}.py-2{padding-top:.5rem;padding-bottom:.5rem}.py-2\\.5{padding-top:.625rem;padding-bottom:.625rem}.py-3{padding-top:.75rem;padding-bottom:.75rem}.py-3\\.5{padding-top:.875rem;padding-bottom:.875rem}.py-5{padding-top:1.25rem;padding-bottom:1.25rem}.py-6{padding-top:1.5rem;padding-bottom:1.5rem}.py-8{padding-top:2rem;padding-bottom:2rem}.pb-2{padding-bottom:.5rem}.pb-2\\.5{padding-bottom:.625rem}.pb-20{padding-bottom:5rem}.pb-24{padding-bottom:6rem}.pl-1{padding-left:.25rem}.pl-3{padding-left:.75rem}.pl-3\\.5{padding-left:.875rem}.pl-6{padding-left:1.5rem}.pl-7{padding-left:1.75rem}.pl-8{padding-left:2rem}.pr-0\\.5{padding-right:.125rem}.pr-1{padding-right:.25rem}.pr-2{padding-right:.5rem}.pr-2\\.5{padding-right:.625rem}.pr-7{padding-right:1.75rem}.pt-1{padding-top:.25rem}.pt-1\\.5{padding-top:.375rem}.pt-16{padding-top:4rem}.pt-2{padding-top:.5rem}.pt-2\\.5{padding-top:.625rem}.pt-3{padding-top:.75rem}.pt-4{padding-top:1rem}.pt-5{padding-top:1.25rem}.text-left{text-align:left}.text-center{text-align:center}.font-mono{font-family:Cascadia Mono,JetBrains Mono,Consolas,ui-monospace,monospace}.text-2xl{font-size:1.5rem;line-height:2rem}.text-\\[10\\.5px\\]{font-size:10.5px}.text-\\[10px\\]{font-size:10px}.text-\\[11px\\]{font-size:11px}.text-\\[13px\\]{font-size:13px}.text-\\[14\\.5px\\]{font-size:14.5px}.text-\\[9\\.5px\\]{font-size:9.5px}.text-\\[9px\\]{font-size:9px}.text-base{font-size:1rem;line-height:1.5rem}.text-sm{font-size:.875rem;line-height:1.25rem}.text-xl{font-size:1.25rem;line-height:1.75rem}.text-xs{font-size:.75rem;line-height:1rem}.font-bold{font-weight:700}.font-medium{font-weight:500}.font-normal{font-weight:400}.font-semibold{font-weight:600}.uppercase{text-transform:uppercase}.tabular-nums{--tw-numeric-spacing: tabular-nums;font-variant-numeric:var(--tw-ordinal) var(--tw-slashed-zero) var(--tw-numeric-figure) var(--tw-numeric-spacing) var(--tw-numeric-fraction)}.leading-relaxed{line-height:1.625}.leading-snug{line-height:1.375}.leading-tight{line-height:1.25}.tracking-tight{letter-spacing:-.025em}.tracking-wide{letter-spacing:.025em}.tracking-wider{letter-spacing:.05em}.text-amber-500{--tw-text-opacity: 1;color:rgb(245 158 11 / var(--tw-text-opacity, 1))}.text-amber-600{--tw-text-opacity: 1;color:rgb(217 119 6 / var(--tw-text-opacity, 1))}.text-amber-700{--tw-text-opacity: 1;color:rgb(180 83 9 / var(--tw-text-opacity, 1))}.text-border{--tw-text-opacity: 1;color:rgb(var(--border) / var(--tw-text-opacity, 1))}.text-destructive{--tw-text-opacity: 1;color:rgb(var(--destructive) / var(--tw-text-opacity, 1))}.text-destructive\\/70{color:rgb(var(--destructive) / .7)}.text-emerald-500{--tw-text-opacity: 1;color:rgb(16 185 129 / var(--tw-text-opacity, 1))}.text-emerald-600{--tw-text-opacity: 1;color:rgb(5 150 105 / var(--tw-text-opacity, 1))}.text-emerald-700{--tw-text-opacity: 1;color:rgb(4 120 87 / var(--tw-text-opacity, 1))}.text-foreground{--tw-text-opacity: 1;color:rgb(var(--foreground) / var(--tw-text-opacity, 1))}.text-foreground\\/80{color:rgb(var(--foreground) / .8)}.text-foreground\\/85{color:rgb(var(--foreground) / .85)}.text-foreground\\/90{color:rgb(var(--foreground) / .9)}.text-foreground\\/95{color:rgb(var(--foreground) / .95)}.text-muted-foreground{--tw-text-opacity: 1;color:rgb(var(--muted-foreground) / var(--tw-text-opacity, 1))}.text-orange-500{--tw-text-opacity: 1;color:rgb(249 115 22 / var(--tw-text-opacity, 1))}.text-orange-600{--tw-text-opacity: 1;color:rgb(234 88 12 / var(--tw-text-opacity, 1))}.text-primary{--tw-text-opacity: 1;color:rgb(var(--primary) / var(--tw-text-opacity, 1))}.text-primary-foreground{--tw-text-opacity: 1;color:rgb(var(--primary-foreground) / var(--tw-text-opacity, 1))}.text-primary\\/85{color:rgb(var(--primary) / .85)}.text-primary\\/90{color:rgb(var(--primary) / .9)}.text-rose-500{--tw-text-opacity: 1;color:rgb(244 63 94 / var(--tw-text-opacity, 1))}.text-rose-600{--tw-text-opacity: 1;color:rgb(225 29 72 / var(--tw-text-opacity, 1))}.text-rose-700{--tw-text-opacity: 1;color:rgb(190 18 60 / var(--tw-text-opacity, 1))}.text-sky-600{--tw-text-opacity: 1;color:rgb(2 132 199 / var(--tw-text-opacity, 1))}.text-sky-700{--tw-text-opacity: 1;color:rgb(3 105 161 / var(--tw-text-opacity, 1))}.text-violet-500{--tw-text-opacity: 1;color:rgb(139 92 246 / var(--tw-text-opacity, 1))}.text-violet-600{--tw-text-opacity: 1;color:rgb(124 58 237 / var(--tw-text-opacity, 1))}.text-white{--tw-text-opacity: 1;color:rgb(255 255 255 / var(--tw-text-opacity, 1))}.antialiased{-webkit-font-smoothing:antialiased;-moz-osx-font-smoothing:grayscale}.accent-primary{accent-color:rgb(var(--primary) / 1)}.opacity-25{opacity:.25}.opacity-30{opacity:.3}.opacity-55{opacity:.55}.opacity-75{opacity:.75}.shadow{--tw-shadow: 0 1px 3px 0 rgb(0 0 0 / .1), 0 1px 2px -1px rgb(0 0 0 / .1);--tw-shadow-colored: 0 1px 3px 0 var(--tw-shadow-color), 0 1px 2px -1px var(--tw-shadow-color);box-shadow:var(--tw-ring-offset-shadow, 0 0 #0000),var(--tw-ring-shadow, 0 0 #0000),var(--tw-shadow)}.shadow-2xl{--tw-shadow: 0 25px 50px -12px rgb(0 0 0 / .25);--tw-shadow-colored: 0 25px 50px -12px var(--tw-shadow-color);box-shadow:var(--tw-ring-offset-shadow, 0 0 #0000),var(--tw-ring-shadow, 0 0 #0000),var(--tw-shadow)}.shadow-lg{--tw-shadow: 0 10px 15px -3px rgb(0 0 0 / .1), 0 4px 6px -4px rgb(0 0 0 / .1);--tw-shadow-colored: 0 10px 15px -3px var(--tw-shadow-color), 0 4px 6px -4px var(--tw-shadow-color);box-shadow:var(--tw-ring-offset-shadow, 0 0 #0000),var(--tw-ring-shadow, 0 0 #0000),var(--tw-shadow)}.shadow-sm{--tw-shadow: 0 1px 2px 0 rgb(0 0 0 / .05);--tw-shadow-colored: 0 1px 2px 0 var(--tw-shadow-color);box-shadow:var(--tw-ring-offset-shadow, 0 0 #0000),var(--tw-ring-shadow, 0 0 #0000),var(--tw-shadow)}.shadow-xl{--tw-shadow: 0 20px 25px -5px rgb(0 0 0 / .1), 0 8px 10px -6px rgb(0 0 0 / .1);--tw-shadow-colored: 0 20px 25px -5px var(--tw-shadow-color), 0 8px 10px -6px var(--tw-shadow-color);box-shadow:var(--tw-ring-offset-shadow, 0 0 #0000),var(--tw-ring-shadow, 0 0 #0000),var(--tw-shadow)}.outline{outline-style:solid}.ring{--tw-ring-offset-shadow: var(--tw-ring-inset) 0 0 0 var(--tw-ring-offset-width) var(--tw-ring-offset-color);--tw-ring-shadow: var(--tw-ring-inset) 0 0 0 calc(3px + var(--tw-ring-offset-width)) var(--tw-ring-color);box-shadow:var(--tw-ring-offset-shadow),var(--tw-ring-shadow),var(--tw-shadow, 0 0 #0000)}.ring-1{--tw-ring-offset-shadow: var(--tw-ring-inset) 0 0 0 var(--tw-ring-offset-width) var(--tw-ring-offset-color);--tw-ring-shadow: var(--tw-ring-inset) 0 0 0 calc(1px + var(--tw-ring-offset-width)) var(--tw-ring-color);box-shadow:var(--tw-ring-offset-shadow),var(--tw-ring-shadow),var(--tw-shadow, 0 0 #0000)}.ring-2{--tw-ring-offset-shadow: var(--tw-ring-inset) 0 0 0 var(--tw-ring-offset-width) var(--tw-ring-offset-color);--tw-ring-shadow: var(--tw-ring-inset) 0 0 0 calc(2px + var(--tw-ring-offset-width)) var(--tw-ring-color);box-shadow:var(--tw-ring-offset-shadow),var(--tw-ring-shadow),var(--tw-shadow, 0 0 #0000)}.ring-inset{--tw-ring-inset: inset}.ring-background{--tw-ring-opacity: 1;--tw-ring-color: rgb(var(--background) / var(--tw-ring-opacity, 1))}.ring-foreground{--tw-ring-opacity: 1;--tw-ring-color: rgb(var(--foreground) / var(--tw-ring-opacity, 1))}.ring-primary\\/25{--tw-ring-color: rgb(var(--primary) / .25)}.ring-primary\\/30{--tw-ring-color: rgb(var(--primary) / .3)}.ring-offset-1{--tw-ring-offset-width: 1px}.ring-offset-background{--tw-ring-offset-color: rgb(var(--background) / 1)}.filter{filter:var(--tw-blur) var(--tw-brightness) var(--tw-contrast) var(--tw-grayscale) var(--tw-hue-rotate) var(--tw-invert) var(--tw-saturate) var(--tw-sepia) var(--tw-drop-shadow)}.backdrop-blur{--tw-backdrop-blur: blur(8px);backdrop-filter:var(--tw-backdrop-blur) var(--tw-backdrop-brightness) var(--tw-backdrop-contrast) var(--tw-backdrop-grayscale) var(--tw-backdrop-hue-rotate) var(--tw-backdrop-invert) var(--tw-backdrop-opacity) var(--tw-backdrop-saturate) var(--tw-backdrop-sepia)}.backdrop-blur-\\[1px\\]{--tw-backdrop-blur: blur(1px);backdrop-filter:var(--tw-backdrop-blur) var(--tw-backdrop-brightness) var(--tw-backdrop-contrast) var(--tw-backdrop-grayscale) var(--tw-backdrop-hue-rotate) var(--tw-backdrop-invert) var(--tw-backdrop-opacity) var(--tw-backdrop-saturate) var(--tw-backdrop-sepia)}.backdrop-blur-sm{--tw-backdrop-blur: blur(4px);backdrop-filter:var(--tw-backdrop-blur) var(--tw-backdrop-brightness) var(--tw-backdrop-contrast) var(--tw-backdrop-grayscale) var(--tw-backdrop-hue-rotate) var(--tw-backdrop-invert) var(--tw-backdrop-opacity) var(--tw-backdrop-saturate) var(--tw-backdrop-sepia)}.transition{transition-property:color,background-color,border-color,text-decoration-color,fill,stroke,opacity,box-shadow,transform,filter,backdrop-filter;transition-timing-function:cubic-bezier(.4,0,.2,1);transition-duration:.15s}.transition-\\[width\\]{transition-property:width;transition-timing-function:cubic-bezier(.4,0,.2,1);transition-duration:.15s}.transition-all{transition-property:all;transition-timing-function:cubic-bezier(.4,0,.2,1);transition-duration:.15s}.transition-opacity{transition-property:opacity;transition-timing-function:cubic-bezier(.4,0,.2,1);transition-duration:.15s}.duration-150{transition-duration:.15s}.\\[scrollbar-width\\:none\\]{scrollbar-width:none}::-webkit-scrollbar{width:6px;height:6px}::-webkit-scrollbar-track{background:transparent}::-webkit-scrollbar-thumb{background:rgb(var(--muted-foreground) / .25);border-radius:9999px}::-webkit-scrollbar-thumb:hover{background:rgb(var(--muted-foreground) / .45)}.signal-prose{line-height:1.78;word-break:break-word}.signal-prose h1,.signal-prose h2,.signal-prose h3,.signal-prose h4{font-weight:600;line-height:1.35;margin-top:1.35em;margin-bottom:.55em;color:rgb(var(--foreground))}.signal-prose h1{font-size:1.35em}.signal-prose h2{font-size:1.18em}.signal-prose h3{font-size:1.06em}.signal-prose p{margin-bottom:.9em}.signal-prose a{color:rgb(var(--primary));text-decoration:underline;text-underline-offset:3px;cursor:pointer}.signal-prose blockquote{border-left:3px solid rgb(var(--primary) / .55);padding:.35rem .85rem;margin:.9rem 0;background:rgb(var(--muted) / .55);border-radius:0 .375rem .375rem 0;color:rgb(var(--muted-foreground))}.signal-prose pre{background:rgb(var(--muted));border:1px solid rgb(var(--border));border-radius:.5rem;padding:.75rem .9rem;overflow-x:auto;margin:.9rem 0;font-size:.86em;font-family:Cascadia Mono,JetBrains Mono,Consolas,monospace}.signal-prose code{background:rgb(var(--muted));padding:.12em .35em;border-radius:.25rem;font-size:.88em;font-family:Cascadia Mono,JetBrains Mono,Consolas,monospace}.signal-prose pre code{background:transparent;padding:0}.signal-prose ul,.signal-prose ol{padding-left:1.4rem;margin-bottom:.9rem}.signal-prose ul{list-style-type:disc}.signal-prose ol{list-style-type:decimal}.signal-prose li{margin-bottom:.35rem}.signal-prose img{max-width:100%;height:auto;border-radius:.5rem;margin:.85rem 0;border:1px solid rgb(var(--border))}.signal-prose table{width:100%;border-collapse:collapse;margin:.9rem 0;font-size:.9em}.signal-prose th,.signal-prose td{border:1px solid rgb(var(--border));padding:.45rem .65rem;text-align:left}.signal-prose th{background:rgb(var(--muted));font-weight:600}.signal-prose hr{border:none;border-top:1px solid rgb(var(--border));margin:1.25rem 0}.selection\\:bg-primary\\/20 *::-moz-selection{background-color:rgb(var(--primary) / .2)}.selection\\:bg-primary\\/20 *::selection{background-color:rgb(var(--primary) / .2)}.selection\\:bg-primary\\/20::-moz-selection{background-color:rgb(var(--primary) / .2)}.selection\\:bg-primary\\/20::selection{background-color:rgb(var(--primary) / .2)}.hover\\:border-amber-500\\/40:hover{border-color:#f59e0b66}.hover\\:border-amber-500\\/60:hover{border-color:#f59e0b99}.hover\\:border-destructive\\/40:hover{border-color:rgb(var(--destructive) / .4)}.hover\\:border-emerald-500\\/60:hover{border-color:#10b98199}.hover\\:border-primary:hover{--tw-border-opacity: 1;border-color:rgb(var(--primary) / var(--tw-border-opacity, 1))}.hover\\:border-primary\\/40:hover{border-color:rgb(var(--primary) / .4)}.hover\\:border-primary\\/50:hover{border-color:rgb(var(--primary) / .5)}.hover\\:border-rose-500\\/60:hover{border-color:#f43f5e99}.hover\\:bg-accent:hover{--tw-bg-opacity: 1;background-color:rgb(var(--accent) / var(--tw-bg-opacity, 1))}.hover\\:bg-accent\\/50:hover{background-color:rgb(var(--accent) / .5)}.hover\\:bg-accent\\/70:hover{background-color:rgb(var(--accent) / .7)}.hover\\:bg-amber-500:hover{--tw-bg-opacity: 1;background-color:rgb(245 158 11 / var(--tw-bg-opacity, 1))}.hover\\:bg-amber-500\\/15:hover{background-color:#f59e0b26}.hover\\:bg-destructive\\/10:hover{background-color:rgb(var(--destructive) / .1)}.hover\\:bg-emerald-500:hover{--tw-bg-opacity: 1;background-color:rgb(16 185 129 / var(--tw-bg-opacity, 1))}.hover\\:bg-primary:hover{--tw-bg-opacity: 1;background-color:rgb(var(--primary) / var(--tw-bg-opacity, 1))}.hover\\:bg-rose-500:hover{--tw-bg-opacity: 1;background-color:rgb(244 63 94 / var(--tw-bg-opacity, 1))}.hover\\:bg-rose-500\\/15:hover{background-color:#f43f5e26}.hover\\:bg-sky-500:hover{--tw-bg-opacity: 1;background-color:rgb(14 165 233 / var(--tw-bg-opacity, 1))}.hover\\:bg-violet-500:hover{--tw-bg-opacity: 1;background-color:rgb(139 92 246 / var(--tw-bg-opacity, 1))}.hover\\:text-destructive:hover{--tw-text-opacity: 1;color:rgb(var(--destructive) / var(--tw-text-opacity, 1))}.hover\\:text-foreground:hover{--tw-text-opacity: 1;color:rgb(var(--foreground) / var(--tw-text-opacity, 1))}.hover\\:text-primary:hover{--tw-text-opacity: 1;color:rgb(var(--primary) / var(--tw-text-opacity, 1))}.hover\\:text-primary-foreground:hover{--tw-text-opacity: 1;color:rgb(var(--primary-foreground) / var(--tw-text-opacity, 1))}.hover\\:text-white:hover{--tw-text-opacity: 1;color:rgb(255 255 255 / var(--tw-text-opacity, 1))}.hover\\:underline:hover{text-decoration-line:underline}.hover\\:opacity-100:hover{opacity:1}.hover\\:opacity-90:hover{opacity:.9}.focus\\:outline-none:focus{outline:2px solid transparent;outline-offset:2px}.focus\\:ring-1:focus{--tw-ring-offset-shadow: var(--tw-ring-inset) 0 0 0 var(--tw-ring-offset-width) var(--tw-ring-offset-color);--tw-ring-shadow: var(--tw-ring-inset) 0 0 0 calc(1px + var(--tw-ring-offset-width)) var(--tw-ring-color);box-shadow:var(--tw-ring-offset-shadow),var(--tw-ring-shadow),var(--tw-shadow, 0 0 #0000)}.focus\\:ring-primary:focus{--tw-ring-opacity: 1;--tw-ring-color: rgb(var(--primary) / var(--tw-ring-opacity, 1))}.disabled\\:opacity-35:disabled{opacity:.35}.disabled\\:opacity-50:disabled{opacity:.5}.disabled\\:opacity-60:disabled{opacity:.6}.group:hover .group-hover\\:inline-flex{display:inline-flex}.group:hover .group-hover\\:bg-primary{--tw-bg-opacity: 1;background-color:rgb(var(--primary) / var(--tw-bg-opacity, 1))}.group:hover .group-hover\\:text-primary{--tw-text-opacity: 1;color:rgb(var(--primary) / var(--tw-text-opacity, 1))}.group\\/row:hover .group-hover\\/row\\:opacity-100{opacity:1}.dark\\:text-amber-300:is(.dark *){--tw-text-opacity: 1;color:rgb(252 211 77 / var(--tw-text-opacity, 1))}.dark\\:text-amber-400:is(.dark *){--tw-text-opacity: 1;color:rgb(251 191 36 / var(--tw-text-opacity, 1))}.dark\\:text-emerald-300:is(.dark *){--tw-text-opacity: 1;color:rgb(110 231 183 / var(--tw-text-opacity, 1))}.dark\\:text-emerald-400:is(.dark *){--tw-text-opacity: 1;color:rgb(52 211 153 / var(--tw-text-opacity, 1))}.dark\\:text-orange-400:is(.dark *){--tw-text-opacity: 1;color:rgb(251 146 60 / var(--tw-text-opacity, 1))}.dark\\:text-rose-300:is(.dark *){--tw-text-opacity: 1;color:rgb(253 164 175 / var(--tw-text-opacity, 1))}.dark\\:text-rose-400:is(.dark *){--tw-text-opacity: 1;color:rgb(251 113 133 / var(--tw-text-opacity, 1))}.dark\\:text-sky-300:is(.dark *){--tw-text-opacity: 1;color:rgb(125 211 252 / var(--tw-text-opacity, 1))}.dark\\:text-sky-400:is(.dark *){--tw-text-opacity: 1;color:rgb(56 189 248 / var(--tw-text-opacity, 1))}.dark\\:text-violet-400:is(.dark *){--tw-text-opacity: 1;color:rgb(167 139 250 / var(--tw-text-opacity, 1))}.dark\\:hover\\:text-white:hover:is(.dark *){--tw-text-opacity: 1;color:rgb(255 255 255 / var(--tw-text-opacity, 1))}@media (min-width: 640px){.sm\\:col-span-3{grid-column:span 3 / span 3}.sm\\:col-span-4{grid-column:span 4 / span 4}.sm\\:col-span-5{grid-column:span 5 / span 5}.sm\\:inline{display:inline}.sm\\:grid-cols-12{grid-template-columns:repeat(12,minmax(0,1fr))}.sm\\:grid-cols-2{grid-template-columns:repeat(2,minmax(0,1fr))}.sm\\:grid-cols-3{grid-template-columns:repeat(3,minmax(0,1fr))}}@media (min-width: 768px){.md\\:inline{display:inline}.md\\:flex{display:flex}.md\\:inline-flex{display:inline-flex}.md\\:grid-cols-2{grid-template-columns:repeat(2,minmax(0,1fr))}}@media (min-width: 1024px){.lg\\:col-span-1{grid-column:span 1 / span 1}.lg\\:col-span-5{grid-column:span 5 / span 5}.lg\\:col-span-7{grid-column:span 7 / span 7}.lg\\:inline{display:inline}.lg\\:inline-flex{display:inline-flex}.lg\\:hidden{display:none}.lg\\:w-80{width:20rem}.lg\\:w-\\[360px\\]{width:360px}.lg\\:grid-cols-12{grid-template-columns:repeat(12,minmax(0,1fr))}.lg\\:grid-cols-3{grid-template-columns:repeat(3,minmax(0,1fr))}.lg\\:grid-cols-5{grid-template-columns:repeat(5,minmax(0,1fr))}.lg\\:gap-1{gap:.25rem}.lg\\:gap-1\\.5{gap:.375rem}.lg\\:overflow-hidden{overflow:hidden}.lg\\:overflow-y-auto{overflow-y:auto}.lg\\:border-l{border-left-width:1px}.lg\\:border-t-0{border-top-width:0px}.lg\\:px-2\\.5{padding-left:.625rem;padding-right:.625rem}}@media (min-width: 1280px){.xl\\:col-span-4{grid-column:span 4 / span 4}.xl\\:col-span-5{grid-column:span 5 / span 5}.xl\\:col-span-6{grid-column:span 6 / span 6}.xl\\:col-span-7{grid-column:span 7 / span 7}.xl\\:col-span-8{grid-column:span 8 / span 8}.xl\\:block{display:block}.xl\\:inline{display:inline}.xl\\:grid-cols-12{grid-template-columns:repeat(12,minmax(0,1fr))}.xl\\:grid-cols-2{grid-template-columns:repeat(2,minmax(0,1fr))}.xl\\:grid-cols-3{grid-template-columns:repeat(3,minmax(0,1fr))}.xl\\:grid-cols-4{grid-template-columns:repeat(4,minmax(0,1fr))}}@media (min-width: 1536px){.\\32xl\\:col-span-5{grid-column:span 5 / span 5}.\\32xl\\:col-span-7{grid-column:span 7 / span 7}.\\32xl\\:inline{display:inline}.\\32xl\\:grid-cols-2{grid-template-columns:repeat(2,minmax(0,1fr))}.\\32xl\\:grid-cols-4{grid-template-columns:repeat(4,minmax(0,1fr))}}';
function I1(e, t) {
  e.style.display = "flex", e.style.flex = "1 1 0%", e.style.flexDirection = "column", e.style.minHeight = "0", e.style.width = "100%", e.style.height = "100%", e.style.overflow = "hidden";
  const r = e.shadowRoot ?? e.attachShadow({ mode: "open" });
  for (; r.firstChild; ) r.removeChild(r.firstChild);
  const u = document.createElement("style");
  u.textContent = T1, r.appendChild(u);
  const a = document.createElement("div");
  a.id = "root", a.className = "flex h-full min-h-0 w-full flex-1 flex-col overflow-hidden bg-background text-foreground", r.appendChild(a), Hi(a), Pi(y1(t)), Ii(t?.storage ?? null), Ui(t?.theme?.get?.(), a);
  const s = t?.theme?.onChange?.((i) => {
    Ui(i, a);
  });
  let l = !1, o = null;
  return w1().finally(() => {
    l || (o = Xd(a), o.render(n.jsx(b.StrictMode, { children: n.jsx(L1, {}) })));
  }), () => {
    l = !0;
    try {
      s?.();
    } catch {
    }
    try {
      t?.ui?.clearStatusBar?.("news-studio-live");
    } catch {
    }
    try {
      o?.unmount();
    } catch {
    }
    for (o = null, Hi(null), Pi(null), Ii(null); r.firstChild; ) r.removeChild(r.firstChild);
  };
}
const R1 = { mount: I1 };
export {
  R1 as default,
  I1 as mount
};
