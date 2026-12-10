/*! Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca). */
/**
 * NMOS IS-12, a tab of the Discovery bay (user, 2026-12-09: "a new tab in the discovery called NMOS IS-12 … all the
 * configuration advertisements for all the API blocks that are the module … a full IS-12 transmission system and full
 * IS-12 receivers to view the things out there"). The TAP does the work (GET / POST /api/is12, this repo's rust/).
 *
 *   IS-12      ADVERTISE: every module on NMOS (registered, else peer to peer); CONTROL: controllers may Post to the
 *              TAP's API (off: read only). A ws:// IS-12 URL or an http:// NMOS node / query API added by hand.
 *   MODULES    the transmitters: one IS-12 device per TAP module, its API blocks its objects. Lit while a controller
 *              is connected. Click: opened in the browser below (the TAP's own controller).
 *   HEARD      the receivers: every IS-12 device out there (Bonjour nodes, registries, added by hand). Lit while open.
 *   DEVICE     the open one: its tree (blocks, managers, workers), the clicked object's properties, live by
 *              subscription; a writable one is set by clicking it, an API block takes a POST.
 */

import { ShownTimer } from '../../src/modules/visible-loop';
import { registerApiHover, type ApiTarget } from '../../src/app/api-hover';
import { mountToolkit } from '../../NMOS-IS-04.WBSps.ca/web/toolkit';

const DAEMON = 'http://localhost:8467';
const POLL_MS = 2000;

const esc = (v: unknown) =>
  String(v ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]!));
const idKey = (id: any) => `${id?.level}p${id?.index}`;
/** A property's value, short: JSON text shown as its JSON, a cut one as its preview. */
const show = (v: any): string => {
  if (v === null || v === undefined) return '—';
  if (v?._cut) return `${v.preview}… (${Math.round(v.size / 1024)} kB)`;
  if (typeof v === 'string') {
    const t = v.trim();
    if ((t.startsWith('{') || t.startsWith('[')) && t.length > 2) { try { return JSON.stringify(JSON.parse(t)); } catch { /* text */ } }
    return v;
  }
  return JSON.stringify(v);
};

export class Is12View {
  private d: any = null;
  private online: boolean | null = null;
  /** the device open in the browser (its ws:// URL) and the object picked in it */
  private href = '';
  private oid = 1;
  private editing = '';
  private key = '';

  constructor(private el: HTMLElement) {}

  build(): this {
    this.el.innerHTML = `
      <section class="dv-m498 is12-tools" data-rack-break="page" data-rack-group="NMOS IS-12" aria-label="NMOS IS-12">
        <div class="dv-m498-top"><span>WBS</span><i class="dv-screw"></i><span>IS-12</span></div><div class="wbs-mod-does">NODE</div>
        <div class="is12-keys">
          <button type="button" class="dv-key" data-is12="advertise" title="Every TAP module on NMOS as an IS-12 device">ADVERTISE</button>
          <button type="button" class="dv-key" data-is12="control" title="Controllers may POST to the TAP's API (off: read only)">CONTROL</button>
        </div>
        <div class="is12-mode" data-is12-mode></div>
        <!-- the NMOS TOOLKIT key (NMOS-IS-04.WBSps.ca/web/toolkit.ts; user, 2026-12-09: "a button an an IS-12 and IS-07 module") -->
        <div data-nmos-kit></div>
        <div class="dv-add">
          <textarea rows="3" spellcheck="false" data-is12-url placeholder="ws://host:port/x-nmos/ncp/v1.0/… or http://node:port" aria-label="IS-12 device or NMOS node to add"></textarea>
          <div class="dv-add-row"><button type="button" class="dv-btn" data-is12-act="add">Add</button></div>
        </div>
        <i class="dv-screw dv-screw-bottom"></i>
      </section>
      <div class="dv-rack is12-rack" data-is12-list="mine"></div>
      <div class="dv-rack is12-rack" data-is12-list="heard"></div>
      <section class="dv-m498 is12-device" data-rack-units="2" style="--rack-units:2" aria-label="The open IS-12 device">
        <div class="dv-m498-top"><span>WBS</span><i class="dv-screw"></i><span>IS-12</span></div><div class="wbs-mod-does" data-is12-title>DEVICE</div>
        <div class="is12-tree" data-is12-tree></div>
        <div class="is12-props" data-is12-props></div>
        <i class="dv-screw dv-screw-bottom"></i>
      </section>`;
    mountToolkit(this.el.querySelector<HTMLElement>('[data-nmos-kit]')!);
    this.el.addEventListener('click', (e) => this.click(e));
    this.el.addEventListener('keydown', (e) => this.keydown(e as KeyboardEvent));
    registerApiHover((el) => this.apiOf(el));
    // polled while a module of it shows (the bay itself is display: contents in the Rack: no box to watch)
    this.poll();
    const timer = new ShownTimer(POLL_MS, () => this.poll());
    this.el.querySelectorAll('.is12-tools, .is12-device').forEach((m) => timer.watch(m));
    return this;
  }

  private poll(): void {
    const q = this.href ? `?open=${encodeURIComponent(this.href)}` : '';
    fetch(`${DAEMON}/api/is12${q}`, { cache: 'no-store' })
      .then((r) => (r.ok ? r.json() : Promise.reject(r.status)))
      .then((d) => { this.online = true; this.d = d; this.render(); })
      .catch(() => { this.online = false; this.d = null; this.render(); });
  }

  private post(body: unknown): Promise<any> {
    return fetch(`${DAEMON}/api/is12`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })
      .then((r) => r.json())
      .then((d) => {
        if (d?.transmit) { this.d = d; this.key = ''; this.render(); }
        return d;
      });
  }

  private obj(oid = this.oid): any {
    return (this.d?.receive?.open?.objects ?? []).find((o: any) => o.oid === oid);
  }

  private click(e: Event): void {
    const t = e.target as HTMLElement;
    const k = t.closest<HTMLElement>('[data-is12]')?.dataset.is12;
    if (k && this.d) { this.post({ [k]: !this.d.transmit?.[k] }); return; }
    const act = t.closest<HTMLElement>('[data-is12-act]')?.dataset.is12Act;
    if (act === 'add') {
      const box = this.el.querySelector<HTMLTextAreaElement>('[data-is12-url]')!;
      const v = box.value.trim();
      if (!v) return;
      this.post({ add: v }).then((d) => { if (d?.error) alert(d.error); else if (v.startsWith('ws')) this.open(v); });
      box.value = '';
      return;
    }
    const rm = t.closest<HTMLElement>('[data-is12-rm]')?.dataset.is12Rm;
    if (rm) { e.stopPropagation(); this.post({ remove: rm }); if (this.href === rm) this.open(''); return; }
    const row = t.closest<HTMLElement>('[data-is12-open]')?.dataset.is12Open;
    if (row !== undefined) { this.open(this.href === row ? '' : row); return; }
    const o = t.closest<HTMLElement>('[data-is12-oid]')?.dataset.is12Oid;
    if (o) { this.oid = +o; this.editing = ''; this.key = ''; this.render(); return; }
    const p = t.closest<HTMLElement>('[data-is12-set]')?.dataset.is12Set;
    if (p && this.editing !== p) { this.editing = p; this.key = ''; this.render(); this.el.querySelector<HTMLInputElement>('.is12-edit')?.focus(); return; }
    if (act === 'post') {
      const body = this.el.querySelector<HTMLTextAreaElement>('[data-is12-body]')?.value.trim() || '{}';
      this.invoke({ level: 3, index: 1 }, { body });
    }
  }

  private keydown(e: KeyboardEvent): void {
    const inp = e.target as HTMLInputElement;
    if (!inp.classList?.contains('is12-edit')) return;
    if (e.key === 'Escape') { this.editing = ''; this.key = ''; this.render(); return; }
    if (e.key !== 'Enter') return;
    const prop = (this.obj()?.props ?? []).find((x: any) => idKey(x.id) === this.editing);
    if (!prop) return;
    const raw = inp.value;
    // the property's own type: a boolean, a number, text, or null when empty and nullable
    let value: unknown = raw;
    if (raw === '' && prop.nullable) value = null;
    else if (prop.typeName === 'NcBoolean') value = /^(1|true|on|yes)$/i.test(raw.trim());
    else if (/^Nc(U?Int|Float)/.test(prop.typeName ?? '')) value = Number(raw);
    else if (!prop.typeName) { try { value = JSON.parse(raw); } catch { value = raw; } }
    this.post({ set: { href: this.href, oid: this.oid, id: prop.id, value } }).then((d) => this.result(d));
    this.editing = '';
  }

  private invoke(methodId: unknown, args: unknown): void {
    this.post({ invoke: { href: this.href, oid: this.oid, methodId, arguments: args } }).then((d) => this.result(d));
  }

  private result(d: any): void {
    const r = d?.result;
    const msg = d?.error ?? (r && r.status !== 200 ? `${r.status} ${r.errorMessage ?? ''}` : '');
    const s = this.el.querySelector<HTMLElement>('[data-is12-msg]');
    if (s) { s.textContent = msg || 'OK'; s.classList.toggle('dv-bad', !!msg); }
    this.key = '';
    this.poll();
  }

  private open(href: string): void {
    this.href = href;
    this.oid = 1;
    this.editing = '';
    this.key = '';
    this.poll();
  }

  /** IS-12 modules of rows, 8 a module (the rack lays them out). */
  private m498(label: string, rows: string[], empty: string): string {
    const chunks: string[][] = [];
    for (let i = 0; i < Math.max(1, rows.length); i += 8) chunks.push(rows.slice(i, i + 8));
    return chunks.map((c, i) => `<div class="dv-m498">
      <div class="dv-m498-top"><span>WBS</span><i class="dv-screw"></i><span>IS-12</span></div><div class="wbs-mod-does">${label}${chunks.length > 1 ? ` ${i + 1}` : ''}</div>
      <div class="dv-m498-body">${c.length ? c.join('') : `<div class="dv-empty">${empty}</div>`}</div>
      <i class="dv-screw dv-screw-bottom"></i>
    </div>`).join('');
  }

  private render(): void {
    const mode = this.el.querySelector<HTMLElement>('[data-is12-mode]')!;
    if (this.online === false) {
      mode.textContent = 'NO TAP';
      this.el.querySelectorAll<HTMLElement>('[data-is12-list]').forEach((l) => { l.innerHTML = ''; });
      return;
    }
    const d = this.d;
    if (!d) return;
    const tx = d.transmit ?? {}, rx = d.receive ?? {}, open = rx.open;
    const key = JSON.stringify([tx.advertise, tx.control, tx.registration, tx.port, tx.devices?.map((x: any) => [x.module, x.sessions?.length, x.blocks?.length]),
      rx.endpoints?.map((x: any) => x.href), rx.manual, this.href, this.oid, this.editing, open?.state, open?.notifications, open?.objects?.length,
      JSON.stringify(this.obj()?.props?.map((p: any) => p.value))]);
    if (key === this.key) return;
    this.key = key;

    this.el.querySelectorAll<HTMLElement>('[data-is12]').forEach((b) => {
      const on = !!tx[b.dataset.is12!];
      b.classList.toggle('dv-on', on);
      b.classList.toggle('is12-warn', on && b.dataset.is12 === 'control');
      b.setAttribute('aria-pressed', String(on));
    });
    const reg = tx.registration ?? {};
    mode.textContent = !tx.port ? 'PORT TAKEN' : !tx.advertise ? `OFF · :${tx.port}` : d.dry_run ? `DRY RUN · :${tx.port}`
      : reg.mode === 'registered' ? `REGISTERED · :${tx.port}` : reg.mode === 'peer-to-peer' ? `PEER TO PEER · :${tx.port}` : `STARTING · :${tx.port}`;
    mode.title = reg.registry ?? tx.node ?? '';

    const sel = (h: string) => (this.href === h ? ' dv-open' : '');
    const KEY = '<span class="dv-sq" aria-hidden="true"></span>';
    const mine = (tx.devices ?? []).map((x: any) => {
      const n = x.sessions?.length ?? 0;
      const sub = `${x.blocks?.length ?? 0} API${n ? ` · ${n} ctl` : ''}`;
      return `<div class="dv-row${sel(x.href)}${n ? ' dv-live' : ''}" data-is12-open="${esc(x.href)}" title="${esc(x.href)}"><span class="dv-strip">
        <span class="dv-name">${esc(String(x.module).toUpperCase())}</span><span class="dv-sub">${esc(sub)}</span></span>${KEY}</div>`;
    });
    this.el.querySelector('[data-is12-list="mine"]')!.innerHTML = this.m498('MODULES', mine, 'No modules');
    const manual = new Set(rx.manual ?? []);
    const heard = (rx.endpoints ?? []).filter((x: any) => !x.mine).map((x: any) => {
      const rm = manual.has(x.href) ? `<button type="button" class="dv-x" data-is12-rm="${esc(x.href)}" aria-label="Forget ${esc(x.label)}">×</button>` : '';
      return `<div class="dv-row${sel(x.href)}${open?.href === x.href && open?.state === 'live' ? ' dv-live' : ''}" data-is12-open="${esc(x.href)}" title="${esc(x.href)}"><span class="dv-strip">
        <span class="dv-name">${esc(x.label)}</span>${rm}<span class="dv-sub">${esc(x.node)}</span></span>${KEY}</div>`;
    });
    this.el.querySelector('[data-is12-list="heard"]')!.innerHTML = this.m498('HEARD', heard, 'Listening…');

    // the open device
    const title = this.el.querySelector<HTMLElement>('[data-is12-title]')!;
    // a foot title laid out in two halves keeps its text in data-does (src/modules/foot-title.ts): written again as one
    const setTitle = (s: string) => { if ((title.dataset.does ?? title.textContent) !== s) { title.classList.remove('does-split'); title.dataset.does = s; title.textContent = s; } };
    if (!this.href) {
      setTitle('DEVICE');
      this.el.querySelector('[data-is12-tree]')!.innerHTML = '<div class="is12-hint">Click a module or a device heard: its blocks, live</div>';
      this.el.querySelector('[data-is12-props]')!.innerHTML = '';
      return;
    }
    // its name; the state only while it is not live
    const label = String((rx.endpoints ?? []).find((x: any) => x.href === this.href)?.label ?? this.href).split(' · ')[0];
    const st = open?.state ?? 'connecting';
    setTitle(st === 'live' ? label : `${label} · ${st.toUpperCase()}`);
    const objs: any[] = open?.objects ?? [];
    this.el.querySelector('[data-is12-tree]')!.innerHTML = open?.error ? `<div class="dv-err">${esc(open.error)}</div>`
      : objs.map((o) => `<div class="is12-obj${o.oid === this.oid ? ' is12-on' : ''}" data-is12-oid="${o.oid}" style="--is12-depth:${o.depth}" title="${esc(o.path.join('.'))} · oid ${o.oid}">
          <span class="is12-role">${esc(o.role)}</span><span class="is12-class">${esc(o.className ?? '')}</span></div>`).join('');
    const o = this.obj();
    if (!o) { this.el.querySelector('[data-is12-props]')!.innerHTML = ''; return; }
    const props = (o.props ?? []).map((p: any) => {
      const k = idKey(p.id), canSet = p.readOnly === false;
      const val = p.status !== 200 ? `<b class="dv-err">${esc(p.status)} ${esc(p.error ?? '')}</b>`
        : this.editing === k ? `<input class="is12-edit" value="${esc(typeof p.value === 'string' ? p.value : p.value === null ? '' : JSON.stringify(p.value))}" aria-label="${esc(p.name)}">`
        : `<span class="is12-val">${esc(show(p.value))}</span>`;
      return `<div class="is12-prop${canSet ? ' is12-rw' : ''}"${canSet ? ` data-is12-set="${k}"` : ''} title="${esc(`${k} ${p.typeName ?? 'any'}${p.sequence ? '[]' : ''}${canSet ? ' · click to set' : ' · read only'}`)}">
        <span class="is12-pname">${esc(p.name)}</span>${val}</div>`;
    }).join('');
    // an API block takes a POST (its Post method, 3m1)
    // only where the path takes a POST (its methods property says)
    const methods = (o.props ?? []).find((p: any) => p.name === 'methods')?.value;
    const post = (o.methods ?? []).some((m: any) => m.name === 'Post' && m.id?.level === 3 && m.id?.index === 1)
      && (!Array.isArray(methods) || methods.includes('POST'));
    const tools = post ? `<div class="dv-add"><textarea rows="2" spellcheck="false" data-is12-body placeholder="{ JSON body }" aria-label="POST body"></textarea>
        <div class="dv-add-row"><button type="button" class="dv-btn" data-is12-act="post">POST</button></div></div>` : '';
    this.el.querySelector('[data-is12-props]')!.innerHTML = `<div class="is12-head">${esc(o.path.join('.'))} · oid ${o.oid}</div>${props}${tools}<div class="is12-msg" data-is12-msg></div>`;
  }

  /** What a control here is on the TAP, for the card a resting pointer opens. */
  private apiOf(el: Element): ApiTarget | null {
    if (!this.el.contains(el)) return null;
    const h = el as HTMLElement, d = h.dataset, D = this.d ?? {};
    const module = 'IS-12 NMOS';
    const does = "The TAP's modules as NMOS IS-12 devices, and an IS-12 controller for the devices out there";
    if (d.is12) {
      const on = !!D.transmit?.[d.is12];
      return { module, does, control: d.is12.toUpperCase(), value: on ? 'on' : 'off', range: 'true | false', method: 'POST', path: '/api/is12', body: { [d.is12]: !on }, read: `/api/is12 → transmit.${d.is12}` };
    }
    if (d.is12Open !== undefined) {
      return { module, does, control: h.querySelector('.dv-name')?.textContent ?? '', value: d.is12Open, method: 'GET', path: `/api/is12?open=${d.is12Open}`, read: '/api/is12 → receive.open' };
    }
    if (d.is12Set) {
      return { module, does, control: d.is12Set, value: h.querySelector('.is12-val')?.textContent ?? '', method: 'POST', path: '/api/is12',
        body: { set: { href: this.href, oid: this.oid, id: { level: +d.is12Set.split('p')[0], index: +d.is12Set.split('p')[1] }, value: '…' } }, read: '/api/is12 → receive.open.objects[].props' };
    }
    return null;
  }
}
