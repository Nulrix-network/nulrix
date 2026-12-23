// Minimal DOM shim — just enough surface for ui.js / popup.js smoke tests (no jsdom available).
export class FNode { constructor() { this.parentNode = null; } }
export class FText extends FNode {
  constructor(t) { super(); this.data = String(t); }
  get textContent() { return this.data; }
  set textContent(v) { this.data = String(v); }
}

function matchSimple(el, sel) {
  sel = sel.trim();
  const m = /^([a-z0-9]*)((?:\.[\w-]+)*)(?:\[([\w-]+)(?:="([^"]*)")?\])?$/i.exec(sel);
  if (!m) throw new Error('unsupported selector ' + sel);
  const [, tag, classes, attr, val] = m;
  if (tag && el.tagName !== tag.toUpperCase()) return false;
  for (const c of classes.split('.').filter(Boolean)) if (!el.classList.contains(c)) return false;
  if (attr && (val === undefined ? !el.hasAttribute(attr) : el.getAttribute(attr) !== val)) return false;
  return true;
}

export class FElement extends FNode {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    this.children = [];
    this.attrs = new Map();
    this.listeners = new Map();
    this.value = '';
    this.checked = false;
    this.disabled = false;
    this.hidden = false;
    this.title = '';
    const self = this;
    this.classList = {
      contains: (c) => self.className.split(/\s+/).includes(c),
      toggle: (c, on) => { const s = new Set(self.className.split(/\s+/).filter(Boolean)); if (on) s.add(c); else s.delete(c); self.className = [...s].join(' '); },
    };
    this.className = '';
    this.dataset = new Proxy({}, { get: (_, k) => self.attrs.get('data-' + String(k)) });
  }
  get firstChild() { return this.children[0] ?? null; }
  get textContent() { return this.children.map((c) => c.textContent).join(''); }
  set textContent(v) { this.children.forEach((c) => { c.parentNode = null; }); this.children = []; if (v !== '') this.append(new FText(v)); }
  append(...nodes) { for (const n of nodes) { const node = n instanceof FNode ? n : new FText(n); node.parentNode = this; this.children.push(node); } }
  removeChild(c) { this.children = this.children.filter((x) => x !== c); c.parentNode = null; return c; }
  remove() { this.parentNode?.removeChild(this); }
  setAttribute(k, v) { this.attrs.set(k, String(v)); if (k === 'class') this.className = String(v); if (k === 'value') this.value = String(v); }
  getAttribute(k) { return this.attrs.get(k) ?? null; }
  hasAttribute(k) { return this.attrs.has(k); }
  addEventListener(t, fn) { if (!this.listeners.has(t)) this.listeners.set(t, []); this.listeners.get(t).push(fn); }
  dispatch(type, extra = {}) {
    const ev = { type, target: this, key: extra.key, preventDefault() { this.defaultPrevented = true; }, ...extra };
    for (const fn of this.listeners.get(type) ?? []) fn(ev);
    return ev;
  }
  focus() {} select() {}
  querySelectorAll(sel) {
    const alts = sel.split(',');
    const out = [];
    const walk = (n) => { for (const c of n.children ?? []) { if (c instanceof FElement) { if (alts.some((a) => matchSimple(c, a))) out.push(c); walk(c); } } };
    walk(this);
    return out;
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; }
  getContext() { return { fillRect() {}, set fillStyle(v) {} }; }
}

export function installDom() {
  const body = new FElement('body');
  const app = new FElement('div'); app.setAttribute('id', 'app');
  const toast = new FElement('div'); toast.setAttribute('id', 'toast'); toast.hidden = true;
  body.append(app, toast);
  const docListeners = new Map();
  globalThis.Node = FNode;
  globalThis.document = {
    body, hidden: false,
    createElement: (t) => new FElement(t),
    createTextNode: (t) => new FText(t),
    getElementById: (id) => [app, toast].find((e) => e.getAttribute('id') === id) ?? null,
    addEventListener: (t, fn) => { docListeners.set(t, [...(docListeners.get(t) ?? []), fn]); },
    execCommand: () => true,
  };
  return { body, app, toast };
}

export const all = (root, pred) => { const out = []; const walk = (n) => { for (const c of n.children ?? []) { if (c instanceof FElement) { if (pred(c)) out.push(c); walk(c); } } }; walk(root); return out; };
export const byText = (root, text, tag) => all(root, (e) => (!tag || e.tagName === tag.toUpperCase()) && e.children.length <= 1 && e.textContent === text)[0];
export const hasText = (root, re) => re.test(root.textContent);
