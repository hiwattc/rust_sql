// sqltree report runtime: runs inside the report page (sandboxed iframe, or the exported file).
// Everything is declared in the template with data- attributes (template scripts never run):
//   charts    <div data-chart="bar|hbar|stacked|line|area|pie|donut" data-ds data-x data-y …>
//   tables    <div data-table data-ds data-cols data-total data-group data-sort data-page>
//   numbers   <b data-value="sum|count|avg|min|max|distinct" data-ds data-col data-format>
//   filters   <select data-filter="컬럼" data-ds>, <div data-chips="컬럼" data-ds>,
//             <input data-search data-ds>, <div data-active-filters>
//   drill     data-drill on a chart / table: clicking a bar, slice or row filters by its value
//   grouping  data-agg="sum|count|avg|min|max" (+ data-by) on a chart / table: rows are grouped
//             here, so they follow the filters
//   tabs      <div data-tabs><section data-tab="이름">…</section>…</div>
// A filter on a column applies to every component whose dataset has that column (cross-filter),
// unless it has data-nofilter. Data comes from <script type="application/json" id="sqltree-data">.
// No network, no eval.
(function () {
  "use strict";
  var DATA = {};
  try {
    DATA = JSON.parse(document.getElementById("sqltree-data").textContent || "{}");
  } catch (e) {
    DATA = {};
  }
  var SETS = DATA.datasets || {};
  var NS = "http://www.w3.org/2000/svg";
  var PALETTE = ["#4e79a7", "#f28e2b", "#59a14f", "#e15759", "#76b7b2", "#edc948", "#b07aa1", "#ff9da7", "#9c755f", "#bab0ac"];
  var nf = new Intl.NumberFormat("ko-KR", { maximumFractionDigits: 2 });
  var nf0 = new Intl.NumberFormat("ko-KR", { maximumFractionDigits: 0 });
  var nfc = new Intl.NumberFormat("ko-KR", { notation: "compact", maximumFractionDigits: 1 });
  /** Active filters: column → selected values (as text). */
  var F = {};
  /** Search text per dataset name. */
  var Q = {};

  function fmt(v, how) {
    if (v === null || v === undefined || v === "") return "";
    if (typeof v !== "number") return String(v);
    if (how === "pct") return nf.format(Math.round(v * 1000) / 10) + "%";
    if (how === "int") return nf0.format(v);
    if (how === "compact") return nfc.format(v);
    return nf.format(v);
  }
  function attr(el, k, d) {
    var v = el.getAttribute("data-" + k);
    return v === null ? d : v;
  }
  function list(s) {
    return (s || "").split(",").map(function (x) { return x.trim(); }).filter(Boolean);
  }
  function text(v) {
    return v === null || v === undefined ? "" : String(v);
  }
  function svg(tag, a, parent) {
    var e = document.createElementNS(NS, tag);
    for (var k in a) e.setAttribute(k, a[k]);
    if (parent) parent.appendChild(e);
    return e;
  }
  function tip(el, t) {
    svg("title", {}, el).textContent = t;
  }
  function problem(el, msg) {
    el.innerHTML = "";
    var p = document.createElement("div");
    p.className = "rp-problem";
    p.textContent = msg;
    el.appendChild(p);
  }
  function dataset(el) {
    var name = attr(el, "ds", "");
    var d = SETS[name];
    if (!d) {
      problem(el, "데이터셋 '" + name + "'이(가) 없습니다.");
      return null;
    }
    if (d.error) {
      problem(el, "데이터셋 '" + name + "' 오류: " + d.error);
      return null;
    }
    return d;
  }
  function colIndex(d, el, name) {
    var i = d.columns.indexOf(name);
    if (i < 0) problem(el, "컬럼 '" + name + "'이(가) 없습니다 (" + d.columns.join(", ") + ")");
    return i;
  }
  function num(v) {
    if (typeof v === "number") return v;
    var n = parseFloat(String(v === null || v === undefined ? "" : v).replace(/,/g, ""));
    return isFinite(n) ? n : 0;
  }
  function colors(el) {
    var c = list(attr(el, "colors", ""));
    return c.length ? c : PALETTE;
  }

  // ---- filters ----

  function hasFilters() {
    for (var k in F) if (F[k].length) return true;
    for (var q in Q) if (Q[q]) return true;
    return false;
  }
  function setFilter(col, values) {
    if (values && values.length) F[col] = values.map(text);
    else delete F[col];
    renderAll();
  }
  function toggleFilter(col, value) {
    var v = text(value);
    var cur = F[col] || [];
    setFilter(col, cur.length === 1 && cur[0] === v ? null : [v]);
  }
  function selected(col, value) {
    var cur = F[col];
    return !cur || !cur.length || cur.indexOf(text(value)) >= 0;
  }

  /** The rows a component shows: filtered (unless data-nofilter), searched, then grouped (data-agg). */
  function view(el, d, by, vals) {
    var name = attr(el, "ds", "");
    var rows = d.rows;
    if (!el.hasAttribute("data-nofilter")) {
      var tests = [];
      for (var col in F) {
        var i = d.columns.indexOf(col);
        if (i >= 0 && F[col].length) tests.push([i, F[col]]);
      }
      var q = (Q[name] || "").toLowerCase();
      if (tests.length || q) {
        rows = rows.filter(function (r) {
          for (var t = 0; t < tests.length; t++) if (tests[t][1].indexOf(text(r[tests[t][0]])) < 0) return false;
          if (q) {
            for (var c = 0; c < r.length; c++) if (text(r[c]).toLowerCase().indexOf(q) >= 0) return true;
            return false;
          }
          return true;
        });
      }
    }
    var out = { columns: d.columns, numeric: d.numeric, rows: rows, truncated: d.truncated };
    var fn = attr(el, "agg", "");
    if (fn && by && by.length) out = aggregate(out, by, vals || [], fn, attr(el, "order", ""));
    return out;
  }

  /** Groups rows by `by` columns (first appearance order) and folds `vals` with fn. */
  function aggregate(d, by, vals, fn, order) {
    var bi = by.map(function (c) { return d.columns.indexOf(c); });
    var vi = vals.map(function (c) { return d.columns.indexOf(c); });
    var keys = [], groups = {};
    d.rows.forEach(function (r) {
      var k = bi.map(function (i) { return text(r[i]); }).join("\u0001");
      var g = groups[k];
      if (!g) {
        g = groups[k] = { head: bi.map(function (i) { return r[i]; }), n: 0, sum: vi.map(function () { return 0; }), min: vi.map(function () { return Infinity; }), max: vi.map(function () { return -Infinity; }) };
        keys.push(k);
      }
      g.n++;
      vi.forEach(function (i, j) {
        var v = num(r[i]);
        g.sum[j] += v;
        if (v < g.min[j]) g.min[j] = v;
        if (v > g.max[j]) g.max[j] = v;
      });
    });
    var cols = by.slice(), numeric = by.map(function () { return false; });
    if (fn === "count" || !vals.length) {
      cols.push("건수");
      numeric.push(true);
    } else {
      vals.forEach(function (v) { cols.push(v); numeric.push(true); });
    }
    var rows = keys.map(function (k) {
      var g = groups[k];
      if (fn === "count" || !vals.length) return g.head.concat([g.n]);
      return g.head.concat(vals.map(function (_, j) {
        if (fn === "avg") return g.n ? g.sum[j] / g.n : 0;
        if (fn === "min") return g.min[j];
        if (fn === "max") return g.max[j];
        return g.sum[j];
      }));
    });
    // data-order: value-desc | value-asc (first value column), label, or "컬럼 [asc|desc]".
    var o = (order || "").trim().split(/\s+/);
    var oc = -1, dir = 1;
    if (o[0] === "value-desc" || o[0] === "value-asc") { oc = by.length; dir = o[0] === "value-desc" ? -1 : 1; }
    else if (o[0] === "label") oc = 0;
    else if (o[0]) { oc = cols.indexOf(o[0]); dir = o[1] === "desc" ? -1 : 1; }
    if (oc >= 0) {
      rows.sort(function (a, b) {
        if (numeric[oc]) return (num(a[oc]) - num(b[oc])) * dir;
        return text(a[oc]).localeCompare(text(b[oc]), "ko", { numeric: true }) * dir;
      });
    }
    return { columns: cols, numeric: numeric, rows: rows, truncated: d.truncated };
  }

  // ---- charts ----

  // "Nice" axis maximum and step.
  function niceScale(min, max, ticks) {
    if (min === max) {
      max = min === 0 ? 1 : max + Math.abs(max) * 0.1;
    }
    var span = max - min;
    var step = Math.pow(10, Math.floor(Math.log10(span / ticks)));
    var err = (ticks * step) / span;
    if (err <= 0.15) step *= 10;
    else if (err <= 0.35) step *= 5;
    else if (err <= 0.75) step *= 2;
    return { min: Math.floor(min / step) * step, max: Math.ceil(max / step) * step, step: step };
  }
  /** Series legend; clicking an item hides / shows that series. */
  function legend(el, names, pal) {
    if (names.length < 2) return;
    var hidden = el.__hidden || (el.__hidden = {});
    var lg = document.createElement("div");
    lg.className = "rp-legend";
    names.forEach(function (n, i) {
      var s = document.createElement("span");
      s.className = "rp-legend-item" + (hidden[n] ? " off" : "");
      s.title = hidden[n] ? "다시 보이기" : "이 계열 숨기기";
      var dot = document.createElement("i");
      dot.style.background = pal[i % pal.length];
      s.appendChild(dot);
      s.appendChild(document.createTextNode(n));
      s.addEventListener("click", function () {
        hidden[n] = !hidden[n];
        drawOne(el);
      });
      lg.appendChild(s);
    });
    el.appendChild(lg);
  }
  function frame(el) {
    el.innerHTML = "";
    el.classList.add("rp-chart");
    var title = attr(el, "title", "");
    if (title) {
      var t = document.createElement("div");
      t.className = "rp-chart-title";
      t.textContent = title;
      el.appendChild(t);
    }
    var w = Math.max(240, el.clientWidth || 600);
    var h = parseInt(attr(el, "height", "260"), 10) || 260;
    var s = svg("svg", { viewBox: "0 0 " + w + " " + h, width: "100%", height: h, role: "img" }, el);
    if (title) s.setAttribute("aria-label", title);
    return { svg: s, w: w, h: h };
  }
  /** data-drill: which column a click filters by ("" → the chart's category column). */
  function drillCol(el, fallback) {
    if (!el.hasAttribute("data-drill")) return null;
    return attr(el, "drill", "") || fallback;
  }
  function clickable(node, col, value) {
    if (!col) return;
    node.setAttribute("class", (node.getAttribute("class") || "") + " rp-drill");
    node.addEventListener("click", function (e) {
      e.stopPropagation();
      toggleFilter(col, value);
    });
  }

  function cartesian(el, src, kind) {
    var xName = attr(el, "x", src.columns[0]);
    var ys = list(attr(el, "y", ""));
    var d = view(el, src, [xName], ys);
    var xi = colIndex(d, el, xName);
    if (xi < 0) return;
    if (!ys.length) ys = d.columns.filter(function (c, i) { return i !== xi && d.numeric[i]; });
    var yi = [];
    for (var k = 0; k < ys.length; k++) {
      var i = colIndex(d, el, ys[k]);
      if (i < 0) return;
      yi.push(i);
    }
    if (!yi.length) return problem(el, "값 컬럼(data-y)을 정하세요.");
    var hidden = el.__hidden || {};
    var shownY = yi.filter(function (i) { return !hidden[d.columns[i]]; });
    var rows = d.rows.slice(0, parseInt(attr(el, "limit", "1000"), 10) || 1000);
    var pal = colors(el);
    var how = attr(el, "format", "number");
    var horiz = kind === "hbar";
    var stacked = kind === "stacked";
    var drill = drillCol(el, xName);
    var f = frame(el);
    var cats = rows.map(function (r) { return text(r[xi]); });
    var lo = 0, hi = 0;
    rows.forEach(function (r) {
      if (stacked) {
        var pos = 0, neg = 0;
        shownY.forEach(function (i) { var v = num(r[i]); if (v >= 0) pos += v; else neg += v; });
        hi = Math.max(hi, pos); lo = Math.min(lo, neg);
      } else {
        shownY.forEach(function (i) { var v = num(r[i]); hi = Math.max(hi, v); lo = Math.min(lo, v); });
      }
    });
    var sc = niceScale(lo, hi, 5);
    var longest = 0;
    cats.forEach(function (c) { longest = Math.max(longest, c.length); });
    var padL = horiz ? Math.min(160, 14 + longest * 7) : 58;
    var padB = horiz ? 26 : 34;
    var pad = { l: padL, r: 14, t: 10, b: padB };
    var W = f.w - pad.l - pad.r, H = f.h - pad.t - pad.b;
    var g = svg("g", { "class": "rp-axis" }, f.svg);
    var val = function (v) { return (v - sc.min) / (sc.max - sc.min || 1); };
    for (var t = sc.min; t <= sc.max + sc.step / 2; t += sc.step) {
      var p = val(t);
      if (horiz) {
        var x = pad.l + p * W;
        svg("line", { x1: x, x2: x, y1: pad.t, y2: pad.t + H, "class": t === 0 ? "rp-zero" : "rp-grid" }, g);
        svg("text", { x: x, y: f.h - 8, "text-anchor": "middle" }, g).textContent = nfc.format(t);
      } else {
        var y = pad.t + H - p * H;
        svg("line", { x1: pad.l, x2: pad.l + W, y1: y, y2: y, "class": t === 0 ? "rp-zero" : "rp-grid" }, g);
        svg("text", { x: pad.l - 6, y: y + 4, "text-anchor": "end" }, g).textContent = nfc.format(t);
      }
    }
    if (!rows.length) {
      svg("text", { x: pad.l + W / 2, y: pad.t + H / 2, "text-anchor": "middle", "class": "rp-axis" }, f.svg).textContent = "조건에 맞는 자료가 없습니다";
    }
    var n = Math.max(1, rows.length);
    var band = (horiz ? H : W) / n;
    var every = horiz ? Math.ceil(14 / band) : Math.ceil((longest * 6.5 + 8) / band);
    cats.forEach(function (c, i) {
      if (i % Math.max(1, every)) return;
      var mid = (i + 0.5) * band;
      var lbl = horiz
        ? svg("text", { x: pad.l - 6, y: pad.t + mid + 4, "text-anchor": "end" }, g)
        : svg("text", { x: pad.l + mid, y: pad.t + H + 18, "text-anchor": "middle" }, g);
      lbl.textContent = c;
      if (drill && !selected(drill, c)) lbl.setAttribute("opacity", "0.4");
    });
    var zero = val(Math.max(sc.min, Math.min(0, sc.max)));
    if (kind === "line" || kind === "area") {
      shownY.forEach(function (ci) {
        var s = yi.indexOf(ci);
        var pts = rows.map(function (r, i) { return [pad.l + (i + 0.5) * band, pad.t + H - val(num(r[ci])) * H]; });
        var color = pal[s % pal.length];
        if (kind === "area" && pts.length) {
          var poly = pts.map(function (q) { return q.join(","); }).join(" ");
          var base = pad.t + H - zero * H;
          svg("polygon", { points: pts[0][0] + "," + base + " " + poly + " " + pts[pts.length - 1][0] + "," + base, fill: color, "fill-opacity": 0.18 }, f.svg);
        }
        svg("polyline", { points: pts.map(function (q) { return q.join(","); }).join(" "), fill: "none", stroke: color, "stroke-width": 2, "stroke-linejoin": "round" }, f.svg);
        if (pts.length <= 60 || drill) {
          pts.forEach(function (q, i) {
            var on = !drill || selected(drill, cats[i]);
            var c = svg("circle", { cx: q[0], cy: q[1], r: drill ? 4 : 3, fill: color, opacity: on ? 1 : 0.3 }, f.svg);
            tip(c, cats[i] + " · " + d.columns[ci] + ": " + fmt(num(rows[i][ci]), how));
            clickable(c, drill, cats[i]);
          });
        }
      });
    } else {
      var groups = stacked ? 1 : Math.max(1, shownY.length);
      var inner = band * 0.72;
      var bw = inner / groups;
      rows.forEach(function (r, i) {
        var pos = 0, neg = 0;
        var on = !drill || selected(drill, cats[i]);
        shownY.forEach(function (ci, s) {
          var v = num(r[ci]);
          var from, to;
          if (stacked) {
            if (v >= 0) { from = pos; to = pos + v; pos = to; } else { from = neg + v; to = neg; neg = from; }
          } else {
            from = Math.min(0, v); to = Math.max(0, v);
          }
          var a = val(Math.max(sc.min, from)), b = val(Math.min(sc.max, to));
          var off = (band - inner) / 2 + (stacked ? 0 : s * bw);
          var rect = horiz
            ? { x: pad.l + a * W, y: pad.t + i * band + off, width: Math.max(1, (b - a) * W), height: Math.max(1, bw - 1) }
            : { x: pad.l + i * band + off, y: pad.t + H - b * H, width: Math.max(1, bw - 1), height: Math.max(1, (b - a) * H) };
          rect.fill = pal[yi.indexOf(ci) % pal.length];
          rect.rx = 2;
          rect.opacity = on ? 1 : 0.3;
          var node = svg("rect", rect, f.svg);
          tip(node, cats[i] + " · " + d.columns[ci] + ": " + fmt(v, how));
          clickable(node, drill, cats[i]);
        });
      });
    }
    legend(el, yi.map(function (i) { return d.columns[i]; }), pal);
  }

  function pie(el, src, donut) {
    var lName = attr(el, "label", src.columns[0]);
    var vName = attr(el, "value", src.columns[1] || src.columns[0]);
    var d = view(el, src, [lName], [vName]);
    if (el.hasAttribute("data-agg") && !el.hasAttribute("data-order")) d.rows.sort(function (a, b) { return num(b[1]) - num(a[1]); });
    var li = colIndex(d, el, lName);
    if (li < 0) return;
    var vi = colIndex(d, el, attr(el, "agg", "") === "count" ? "건수" : vName);
    if (vi < 0) return;
    var limit = parseInt(attr(el, "limit", "8"), 10) || 8;
    var items = d.rows.map(function (r) { return { label: text(r[li]), v: Math.max(0, num(r[vi])) }; }).filter(function (x) { return x.v > 0; });
    if (items.length > limit) {
      var rest = items.slice(limit - 1).reduce(function (a, x) { return a + x.v; }, 0);
      items = items.slice(0, limit - 1).concat([{ label: "기타", v: rest, other: true }]);
    }
    var total = items.reduce(function (a, x) { return a + x.v; }, 0);
    var pal = colors(el);
    var how = attr(el, "format", "number");
    var drill = drillCol(el, lName);
    var f = frame(el);
    if (!total) {
      svg("text", { x: f.w / 2, y: f.h / 2, "text-anchor": "middle", "class": "rp-axis" }, f.svg).textContent = "값이 없습니다";
      return;
    }
    var r = Math.min(f.h / 2 - 10, f.w / 4);
    var cx = Math.min(f.w / 2, r + 20), cy = f.h / 2;
    var a0 = -Math.PI / 2;
    items.forEach(function (x, i) {
      var a1 = a0 + (x.v / total) * Math.PI * 2;
      var large = a1 - a0 > Math.PI ? 1 : 0;
      var p0 = [cx + r * Math.cos(a0), cy + r * Math.sin(a0)], p1 = [cx + r * Math.cos(a1), cy + r * Math.sin(a1)];
      var path = items.length === 1
        ? "M" + (cx - r) + "," + cy + "a" + r + "," + r + " 0 1,0 " + 2 * r + ",0a" + r + "," + r + " 0 1,0 " + -2 * r + ",0"
        : "M" + cx + "," + cy + "L" + p0.join(",") + "A" + r + "," + r + " 0 " + large + ",1 " + p1.join(",") + "Z";
      var on = !drill || x.other || selected(drill, x.label);
      var s = svg("path", { d: path, fill: pal[i % pal.length], stroke: "#fff", "stroke-width": 1, opacity: on ? 1 : 0.3 }, f.svg);
      tip(s, x.label + ": " + fmt(x.v, how) + " (" + nf.format(Math.round((x.v / total) * 1000) / 10) + "%)");
      if (!x.other) clickable(s, drill, x.label);
      a0 = a1;
    });
    if (donut) {
      svg("circle", { cx: cx, cy: cy, r: r * 0.58, fill: "var(--rp-bg, #fff)", "pointer-events": "none" }, f.svg);
      var t = svg("text", { x: cx, y: cy + 5, "text-anchor": "middle", "class": "rp-donut-total" }, f.svg);
      t.textContent = nfc.format(total);
    }
    var lx = cx + r + 24, ly = Math.max(16, cy - items.length * 10);
    items.forEach(function (x, i) {
      var y = ly + i * 20;
      var on = !drill || x.other || selected(drill, x.label);
      svg("rect", { x: lx, y: y - 9, width: 10, height: 10, rx: 2, fill: pal[i % pal.length], opacity: on ? 1 : 0.3 }, f.svg);
      var lbl = svg("text", { x: lx + 16, y: y, "class": "rp-axis rp-pie-label", opacity: on ? 1 : 0.45 }, f.svg);
      lbl.textContent = x.label + "  " + nf.format(Math.round((x.v / total) * 1000) / 10) + "%";
      if (!x.other) clickable(lbl, drill, x.label);
    });
  }

  // ---- tables ----

  function table(el, src) {
    var spec = list(attr(el, "cols", ""));
    var specCols = (spec.length ? spec : src.columns).map(function (s) {
      var p = s.split(":");
      return { name: p[0].trim(), label: (p[1] || p[0]).trim() };
    });
    var by = list(attr(el, "by", ""));
    var d = el.hasAttribute("data-agg")
      ? view(el, src, by, specCols.map(function (c) { return c.name; }).filter(function (n) { return by.indexOf(n) < 0 && src.numeric[src.columns.indexOf(n)]; }))
      : view(el, src);
    if (el.hasAttribute("data-agg") && attr(el, "agg", "") === "count") specCols = specCols.filter(function (c) { return by.indexOf(c.name) >= 0; }).concat([{ name: "건수", label: "건수" }]);
    var cols = specCols.map(function (c) { return { name: c.name, label: c.label, i: d.columns.indexOf(c.name) }; });
    var missing = cols.filter(function (c) { return c.i < 0; });
    if (missing.length) return problem(el, "컬럼이 없습니다: " + missing.map(function (c) { return c.name; }).join(", ") + " (" + d.columns.join(", ") + ")");
    var totals = list(attr(el, "total", "")).map(function (n) { return d.columns.indexOf(n); }).filter(function (i) { return i >= 0; });
    var gi = d.columns.indexOf(attr(el, "group", ""));
    var sortable = el.hasAttribute("data-sort");
    var page = parseInt(attr(el, "page", "0"), 10) || 0;
    var how = attr(el, "format", "number");
    var drill = el.hasAttribute("data-drill") ? attr(el, "drill", "") || cols[0].name : null;
    var di = drill ? src.columns.indexOf(drill) >= 0 ? d.columns.indexOf(drill) : -1 : -1;
    var st = el.__t || (el.__t = { sortCol: null, sortDir: 1, shown: page });
    var dec = {};
    cols.forEach(function (c) {
      if (!d.numeric[c.i]) return;
      var m = 0;
      for (var k = 0; k < d.rows.length && m < 2; k++) {
        var v = d.rows[k][c.i];
        if (typeof v === "number" && !Number.isInteger(v)) {
          var s = String(v), p = s.indexOf(".");
          m = Math.max(m, p < 0 ? 0 : Math.min(2, s.length - p - 1));
        }
      }
      dec[c.i] = new Intl.NumberFormat("ko-KR", { minimumFractionDigits: m, maximumFractionDigits: m });
    });
    function fmtCell(v, c) {
      if (typeof v !== "number" || how === "pct" || !dec[c]) return fmt(v, how);
      return dec[c].format(v);
    }
    function cell(tag, v, c) {
      var e = document.createElement(tag);
      var isNum = c !== undefined && d.numeric[c];
      if (isNum) e.className = "num";
      e.textContent = isNum ? fmtCell(v, c) : text(v);
      return e;
    }
    function sumRow(label, rows, cls) {
      var tr = document.createElement("tr");
      tr.className = cls;
      cols.forEach(function (c, k) {
        if (totals.indexOf(c.i) >= 0) tr.appendChild(cell("td", rows.reduce(function (a, r) { return a + num(r[c.i]); }, 0), c.i));
        else tr.appendChild(cell("td", k === 0 ? label : ""));
      });
      return tr;
    }
    var sc = st.sortCol === null ? -1 : d.columns.indexOf(st.sortCol);
    var rows = d.rows.slice();
    if (sc >= 0) {
      rows.sort(function (a, b) {
        var x = a[sc], y = b[sc];
        if (x === y) return 0;
        if (x === null) return 1;
        if (y === null) return -1;
        if (d.numeric[sc]) return (num(x) - num(y)) * st.sortDir;
        return String(x).localeCompare(String(y), "ko", { numeric: true }) * st.sortDir;
      });
    }
    var tbl = document.createElement("table");
    tbl.className = "rp";
    var hr = tbl.createTHead().insertRow();
    cols.forEach(function (c) {
      var th = document.createElement("th");
      th.textContent = c.label + (st.sortCol === c.name ? (st.sortDir > 0 ? " ▲" : " ▼") : "");
      if (d.numeric[c.i]) th.className = "num";
      if (sortable) {
        th.classList.add("rp-sortable");
        th.addEventListener("click", function () {
          if (st.sortCol === c.name) st.sortDir = -st.sortDir; else { st.sortCol = c.name; st.sortDir = 1; }
          drawOne(el);
        });
      }
      hr.appendChild(th);
    });
    var body = document.createElement("tbody");
    var n = 0;
    function addRow(r) {
      var tr = document.createElement("tr");
      var cls = [];
      if (page && n >= st.shown) cls.push("rp-more");
      if (di >= 0) {
        cls.push("rp-drill");
        if (F[drill] && F[drill].length && F[drill].indexOf(text(r[di])) >= 0) cls.push("rp-picked");
        tr.title = drill + " = " + text(r[di]) + " (클릭하면 이 값으로 걸러 보기)";
        tr.addEventListener("click", function () { toggleFilter(drill, r[di]); });
      }
      tr.className = cls.join(" ");
      cols.forEach(function (c) { tr.appendChild(cell("td", r[c.i], c.i)); });
      body.appendChild(tr);
      n++;
    }
    if (gi >= 0) {
      var order = [], groups = {};
      rows.forEach(function (r) {
        var k = text(r[gi]);
        if (!(k in groups)) { groups[k] = []; order.push(k); }
        groups[k].push(r);
      });
      order.forEach(function (k) {
        var gtr = document.createElement("tr");
        gtr.className = "rp-group";
        var td = document.createElement("td");
        td.colSpan = cols.length;
        td.textContent = d.columns[gi] + ": " + (k || "(없음)") + " · " + groups[k].length + "행";
        gtr.appendChild(td);
        body.appendChild(gtr);
        groups[k].forEach(addRow);
        if (totals.length) body.appendChild(sumRow("소계", groups[k], "rp-subtotal"));
      });
    } else rows.forEach(addRow);
    if (!rows.length) {
      var etr = document.createElement("tr");
      var etd = document.createElement("td");
      etd.colSpan = cols.length;
      etd.className = "rp-empty-row";
      etd.textContent = hasFilters() ? "조건에 맞는 행이 없습니다." : "자료가 없습니다.";
      etr.appendChild(etd);
      body.appendChild(etr);
    }
    tbl.appendChild(body);
    if (totals.length && rows.length) tbl.createTFoot().appendChild(sumRow("합계", rows, "rp-total"));
    el.innerHTML = "";
    el.classList.add("rp-table-wrap");
    el.appendChild(tbl);
    if (page && n > st.shown) {
      var more = document.createElement("button");
      more.className = "rp-more-btn no-print";
      more.textContent = "더 보기 (" + st.shown + " / " + n + "행)";
      more.addEventListener("click", function () { st.shown += page; drawOne(el); });
      el.appendChild(more);
    }
    if (src.truncated) {
      var note = document.createElement("div");
      note.className = "rp-note";
      note.textContent = "최대 행 수까지만 가져왔습니다 (" + src.rows.length + "행).";
      el.appendChild(note);
    }
  }

  // ---- numbers ----

  function value(el, src) {
    var fn = attr(el, "value", "sum");
    var col = attr(el, "col", "");
    var d = view(el, src);
    var i = col ? d.columns.indexOf(col) : -1;
    if (col && i < 0) return problem(el, "컬럼 '" + col + "' 없음");
    var v;
    if (fn === "count") v = d.rows.length;
    else if (fn === "distinct") {
      var seen = {};
      d.rows.forEach(function (r) { seen[text(r[i])] = 1; });
      v = Object.keys(seen).length;
    } else {
      var xs = d.rows.map(function (r) { return num(r[i]); });
      if (fn === "avg") v = xs.length ? xs.reduce(function (a, b) { return a + b; }, 0) / xs.length : null;
      else if (fn === "min") v = xs.length ? Math.min.apply(null, xs) : null;
      else if (fn === "max") v = xs.length ? Math.max.apply(null, xs) : null;
      else v = xs.reduce(function (a, b) { return a + b; }, 0);
    }
    el.textContent = v === null ? "-" : fmt(v, attr(el, "format", fn === "avg" ? "number" : "int"));
  }

  // ---- controls ----

  function distinct(src, col) {
    var i = src.columns.indexOf(col);
    if (i < 0) return null;
    var seen = {}, out = [];
    src.rows.forEach(function (r) {
      var k = text(r[i]);
      if (!(k in seen)) { seen[k] = 1; out.push(k); }
    });
    return out.sort(function (a, b) { return a.localeCompare(b, "ko", { numeric: true }); });
  }

  function initSelect(el, src) {
    var col = attr(el, "filter", "");
    var vals = distinct(src, col);
    if (!vals) return problem(el, "컬럼 '" + col + "' 없음");
    el.innerHTML = "";
    var all = document.createElement("option");
    all.value = "";
    all.textContent = attr(el, "all", "(전체)");
    el.appendChild(all);
    vals.forEach(function (v) {
      var o = document.createElement("option");
      o.value = v;
      o.textContent = v || "(없음)";
      el.appendChild(o);
    });
    el.addEventListener("change", function () { setFilter(col, el.value ? [el.value] : null); });
  }

  function initChips(el, src) {
    var col = attr(el, "chips", "");
    var vals = distinct(src, col);
    if (!vals) return problem(el, "컬럼 '" + col + "' 없음");
    el.classList.add("rp-chips");
    el.innerHTML = "";
    vals.forEach(function (v) {
      var b = document.createElement("button");
      b.type = "button";
      b.className = "rp-chip";
      b.textContent = v || "(없음)";
      b.setAttribute("data-v", v);
      b.addEventListener("click", function () {
        var cur = (F[col] || []).slice();
        var at = cur.indexOf(v);
        if (at >= 0) cur.splice(at, 1); else cur.push(v);
        setFilter(col, cur);
      });
      el.appendChild(b);
    });
  }

  function initSearch(el) {
    var name = attr(el, "ds", "");
    var t = 0;
    if (!el.getAttribute("placeholder")) el.setAttribute("placeholder", "검색");
    el.addEventListener("input", function () {
      clearTimeout(t);
      t = setTimeout(function () {
        Q[name] = el.value.trim();
        renderAll();
      }, 180);
    });
  }

  function syncControls() {
    var sel = document.querySelectorAll("select[data-filter]");
    for (var i = 0; i < sel.length; i++) {
      var cur = F[attr(sel[i], "filter", "")] || [];
      sel[i].value = cur.length === 1 ? cur[0] : "";
    }
    var chips = document.querySelectorAll("[data-chips] .rp-chip");
    for (var j = 0; j < chips.length; j++) {
      var col = attr(chips[j].parentNode, "chips", "");
      chips[j].classList.toggle("on", (F[col] || []).indexOf(chips[j].getAttribute("data-v")) >= 0);
    }
    var boxes = document.querySelectorAll("[data-active-filters]");
    for (var k = 0; k < boxes.length; k++) {
      var box = boxes[k];
      box.innerHTML = "";
      box.classList.add("rp-active");
      var any = false;
      Object.keys(F).forEach(function (c) {
        if (!F[c].length) return;
        any = true;
        var chip = document.createElement("button");
        chip.type = "button";
        chip.className = "rp-filter-chip";
        chip.textContent = c + ": " + F[c].join(", ") + " ✕";
        chip.title = "이 필터 해제";
        chip.addEventListener("click", function () { setFilter(c, null); });
        box.appendChild(chip);
      });
      Object.keys(Q).forEach(function (n) {
        if (!Q[n]) return;
        any = true;
        var chip = document.createElement("span");
        chip.className = "rp-filter-chip search";
        chip.textContent = "검색: " + Q[n];
        box.appendChild(chip);
      });
      if (any) {
        var clear = document.createElement("button");
        clear.type = "button";
        clear.className = "rp-filter-clear";
        clear.textContent = "모두 해제";
        clear.addEventListener("click", function () {
          F = {};
          Q = {};
          var inputs = document.querySelectorAll("input[data-search]");
          for (var x = 0; x < inputs.length; x++) inputs[x].value = "";
          renderAll();
        });
        box.appendChild(clear);
      } else {
        var hint = document.createElement("span");
        hint.className = "rp-filter-hint";
        hint.textContent = attr(box, "active-filters", "") || "필터 없음 — 차트 막대·조각이나 표 행을 누르면 그 값으로 걸러 봅니다";
        box.appendChild(hint);
      }
    }
  }

  function initTabs(el) {
    var panes = [];
    for (var i = 0; i < el.children.length; i++) if (el.children[i].hasAttribute("data-tab")) panes.push(el.children[i]);
    if (!panes.length) return;
    el.classList.add("rp-tabs");
    var nav = document.createElement("div");
    nav.className = "rp-tab-nav no-print";
    panes.forEach(function (p, i) {
      p.classList.add("rp-tab-pane");
      var b = document.createElement("button");
      b.type = "button";
      b.className = "rp-tab-btn";
      b.textContent = p.getAttribute("data-tab");
      b.addEventListener("click", function () { show(i); });
      nav.appendChild(b);
    });
    el.insertBefore(nav, el.firstChild);
    function show(k) {
      panes.forEach(function (p, i) { p.classList.toggle("on", i === k); nav.children[i].classList.toggle("on", i === k); });
      // Charts in a pane that was hidden had no width: draw them now.
      var charts = panes[k].querySelectorAll("[data-chart]");
      for (var j = 0; j < charts.length; j++) drawOne(charts[j]);
    }
    show(0);
  }

  // ---- drawing ----

  function drawOne(el) {
    try {
      var d = dataset(el);
      if (!d) return;
      if (el.hasAttribute("data-table")) return table(el, d);
      // A pie's data-value names its value column: charts are checked before numbers.
      if (!el.hasAttribute("data-chart")) return value(el, d);
      var kind = attr(el, "chart", "bar");
      if (kind === "pie" || kind === "donut") pie(el, d, kind === "donut");
      else if (["bar", "hbar", "stacked", "line", "area"].indexOf(kind) >= 0) cartesian(el, d, kind);
      else problem(el, "알 수 없는 차트 종류: " + kind);
    } catch (e) {
      problem(el, "그리지 못했습니다: " + (e && e.message));
    }
  }

  function renderAll() {
    var nodes = document.querySelectorAll("[data-chart],[data-table],[data-value]");
    for (var i = 0; i < nodes.length; i++) {
      // Charts inside a hidden tab are drawn when the tab opens.
      if (nodes[i].hasAttribute("data-chart") && nodes[i].closest(".rp-tab-pane:not(.on)")) continue;
      drawOne(nodes[i]);
    }
    syncControls();
    document.documentElement.classList.toggle("rp-filtered", hasFilters());
  }

  function init() {
    var tabs = document.querySelectorAll("[data-tabs]");
    for (var t = 0; t < tabs.length; t++) initTabs(tabs[t]);
    var sel = document.querySelectorAll("select[data-filter]");
    for (var i = 0; i < sel.length; i++) {
      var d1 = dataset(sel[i]);
      if (d1) initSelect(sel[i], d1);
    }
    var chips = document.querySelectorAll("[data-chips]");
    for (var j = 0; j < chips.length; j++) {
      var d2 = dataset(chips[j]);
      if (d2) initChips(chips[j], d2);
    }
    var search = document.querySelectorAll("input[data-search]");
    for (var k = 0; k < search.length; k++) initSearch(search[k]);
    renderAll();
  }

  // Links never navigate the page away (a report must not send data anywhere).
  document.addEventListener("click", function (e) {
    var a = e.target && e.target.closest ? e.target.closest("a[href]") : null;
    if (a && a.getAttribute("href").charAt(0) !== "#") e.preventDefault();
  });
  // Forms never submit anywhere either (the sandbox blocks it; this keeps the page quiet).
  document.addEventListener("submit", function (e) { e.preventDefault(); });
  window.addEventListener("message", function (e) {
    if (e.data && e.data.type === "sqltree-print") window.print();
  });
  var timer = 0, lastW = 0;
  function drawCharts() {
    var nodes = document.querySelectorAll("[data-chart]");
    for (var i = 0; i < nodes.length; i++) if (!nodes[i].closest(".rp-tab-pane:not(.on)")) drawOne(nodes[i]);
  }
  window.addEventListener("resize", function () {
    if (Math.abs(window.innerWidth - lastW) < 8) return;
    clearTimeout(timer);
    timer = setTimeout(function () { lastW = window.innerWidth; drawCharts(); }, 150);
  });
  // Printing shows every tab: charts in hidden tabs get drawn first.
  window.addEventListener("beforeprint", function () {
    var nodes = document.querySelectorAll("[data-chart]");
    for (var i = 0; i < nodes.length; i++) drawOne(nodes[i]);
  });
  lastW = window.innerWidth;
  init();
})();
