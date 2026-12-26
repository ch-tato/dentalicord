// <dc-odontogram>: interactive FDI dental chart (ODO-01–05, D-017, D-051, D-076).
//
// Attributes:
//   data-src  id of a <script type="application/json"> with the chart data (see model.ts)
//   for       pick mode: id of the text input holding the picks (`16 26` or `16:MO 26`)
//
// Chart mode: choose a tooth, edit its codes, surfaces, flags and arrow, save (JSON POST
// with the page's CSRF header). Pick mode: toggle teeth (and surfaces) into the input.
// All visible text comes from `labels`; codes and tooth numbers are data.

import { cells, type Cell, HEIGHT, ROWS, WIDTH } from "./layout";
import { defs, drawTooth, el } from "./draw";
import {
  type Arrow,
  type ChartTooth,
  type Code,
  type Data,
  type Entry,
  emptyState,
  notation,
  parsePicks,
  type Pick,
  picksValue,
  SURFACES,
  type Surface,
  type ToothState,
} from "./model";

let counter = 0;

/** An entry whose code is still to be chosen; never sent to the server. */
function blankEntry(): Entry {
  return { surfaces: null, code: "", note: null };
}
function chosen(entries: Entry[]): Entry[] {
  return entries.filter((e) => e.code !== "");
}

function h<K extends keyof HTMLElementTagNameMap>(
  name: K,
  attrs: Record<string, string> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const e = document.createElement(name);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  for (const c of children) e.append(c);
  return e;
}

/** The CSRF token the page gives htmx (`hx-headers` on <body>). */
function csrfToken(): string {
  try {
    const raw = document.body.getAttribute("hx-headers") ?? "{}";
    const v = (JSON.parse(raw) as Record<string, unknown>)["X-CSRF-Token"];
    return typeof v === "string" ? v : "";
  } catch {
    return "";
  }
}

export class DcOdontogram extends HTMLElement {
  static readonly tagName = "dc-odontogram";

  private data!: Data;
  private codes = new Map<string, Code>();
  private chart = new Map<number, ChartTooth>();
  private cells: Cell[] = [];
  private uid = `dco${++counter}`;
  private focusTooth = 11;
  private svg!: SVGSVGElement;
  private list!: HTMLElement;
  private panel!: HTMLElement;
  private status!: HTMLElement;
  /** Edits in the open tooth panel that are not saved yet (read by app.js). */
  unsaved = false;
  private input: HTMLInputElement | null = null;
  private editing: { tooth: number; state: ToothState } | null = null;

  connectedCallback(): void {
    if (this.svg) return;
    const src = document.getElementById(this.dataset["src"] ?? "");
    if (!src?.textContent) return;
    this.data = JSON.parse(src.textContent) as Data;
    for (const c of this.data.codes) this.codes.set(c.code, c);
    for (const t of this.data.chart) this.chart.set(t.tooth, t);
    this.cells = cells();
    const first = this.complaint()[0];
    if (first !== undefined) this.focusTooth = first;
    const forId = this.getAttribute("for");
    if (this.data.mode === "pick" && forId) {
      this.input = document.getElementById(forId) as HTMLInputElement | null;
      this.input?.addEventListener("input", () => this.render());
    }
    this.build();
    this.render();
    if (first !== undefined) this.reveal(first);
  }

  /** On a phone the chart scrolls sideways: bring a tooth into its view. */
  private reveal(tooth: number): void {
    const box = this.svg.parentElement;
    const g = this.svg.querySelector(`g.tooth[data-tooth="${tooth}"]`);
    if (!box || !g || box.scrollWidth <= box.clientWidth) return;
    const t = g.getBoundingClientRect();
    const b = box.getBoundingClientRect();
    // Only as far as needed, so the rest of the chart stays in view.
    const over = t.right + 24 - b.right;
    if (over > 0) box.scrollLeft += over;
  }

  private t(id: string): string {
    return this.data.labels[id] ?? id;
  }

  private complaint(): number[] {
    return this.data.mode === "chart" ? (this.data.complaint ?? []) : [];
  }

  // --- Structure --------------------------------------------------------------------

  private build(): void {
    this.setAttribute("role", "group");
    this.setAttribute("aria-label", this.t("odo-chart"));
    const scroll = h("div", { class: "odo-scroll" });
    this.svg = el("svg", {
      viewBox: `0 0 ${WIDTH} ${HEIGHT}`,
      class: "odo-svg",
      role: "application",
      "aria-roledescription": this.t("odo-chart"),
    });
    scroll.append(this.svg);
    this.status = h("p", { class: "odo-status", role: "status", "aria-live": "polite" });
    this.panel = h("div", { class: "odo-panel", hidden: "" });
    this.list = h("div", { class: "odo-list" });
    const complaint = this.complaint();
    if (complaint.length) {
      // The complaint teeth as buttons that open the tooth panel.
      const line = h("p", { class: "odo-complaint" }, `${this.t("odo-complaint")}: `);
      for (const tooth of complaint) {
        const b = h("button", { type: "button", class: "secondary" }, String(tooth));
        b.addEventListener("click", () => this.open(tooth));
        line.append(b, " ");
      }
      this.append(line);
    }
    // The editor and the list sit beside the chart, so recording a tooth needs no scrolling.
    const side = h("div", { class: "odo-side" }, this.status, this.panel, this.list);
    this.classList.toggle("odo-with-side", this.data.mode === "chart");
    this.append(scroll, side);

    this.svg.addEventListener("click", (ev) => this.onClick(ev));
    this.svg.addEventListener("keydown", (ev) => this.onKey(ev));
  }

  private render(): void {
    const svg = this.svg;
    while (svg.firstChild) svg.firstChild.remove();
    defs(svg, this.uid);
    // Midline and the quadrant/primary captions.
    el("line", { x1: WIDTH / 2, y1: 0, x2: WIDTH / 2, y2: HEIGHT, class: "midline" }, svg);

    const picks = this.picks();
    for (const cell of this.cells) {
      const ct = this.chart.get(cell.tooth);
      const pick = picks.find((p) => p.tooth === cell.tooth);
      const g = el(
        "g",
        {
          class: "tooth",
          "data-tooth": cell.tooth,
          role: "button",
          tabindex: cell.tooth === this.focusTooth ? 0 : -1,
          "aria-label": this.toothLabel(cell.tooth, ct),
        },
        svg,
      );
      if (this.data.mode === "pick") g.setAttribute("aria-pressed", pick ? "true" : "false");
      if (this.editing?.tooth === cell.tooth) g.classList.add("editing");
      if (this.complaint().includes(cell.tooth)) g.classList.add("complaint");
      drawTooth(g, cell, ct?.state ?? null, this.codes, this.uid, {
        picked: pick ? pick.surfaces : null,
        fromVisit: ct?.source === "visit",
      });
      const title = el("title", {}, g);
      title.textContent = this.toothLabel(cell.tooth, ct);
    }
    this.renderList();
  }

  private toothLabel(tooth: number, ct: ChartTooth | undefined): string {
    const parts = [`${this.t("odo-tooth")} ${tooth}`];
    if (ct?.notation) parts.push(ct.notation);
    const label = parts.join(": ");
    return this.complaint().includes(tooth) ? `${label} (${this.t("odo-complaint")})` : label;
  }

  /** The notation per charted tooth, in FDI order (ODO-02). */
  private renderList(): void {
    this.list.replaceChildren();
    if (this.data.mode === "pick") {
      const picks = this.picks();
      this.list.append(
        h("p", { class: "muted" }, `${this.t("odo-picked")}: `, picks.length ? picks.map((p) => (p.surfaces ? `${p.tooth} ${p.surfaces}` : String(p.tooth))).join(", ") : this.t("odo-pick-none")),
      );
      return;
    }
    const rows = [...this.chart.values()].filter((c) => c.notation || c.state.has_caries !== null || c.state.has_calculus !== null || c.state.arrow);
    if (!rows.length) return;
    rows.sort((a, b) => a.tooth - b.tooth);
    for (const source of ["visit", "earlier"] as const) {
      const part = rows.filter((c) => c.source === source);
      if (!part.length) continue;
      this.list.append(h("h3", {}, this.t(source === "visit" ? "odo-this-visit" : "odo-from-earlier")));
      const ul = h("ul", { class: "odo-notation" });
      for (const c of part) ul.append(h("li", {}, this.listRow(c)));
      this.list.append(ul);
    }
  }

  /** One charted tooth; pressing it opens the tooth, like the chart does. */
  private listRow(c: ChartTooth): HTMLButtonElement {
      const extra: string[] = [];
      if (c.state.has_caries !== null) extra.push(c.state.has_caries ? this.t("odo-caries") : `${this.t("odo-caries")}: ${this.t("odo-no")}`);
      if (c.state.has_calculus !== null) extra.push(c.state.has_calculus ? this.t("odo-calculus") : `${this.t("odo-calculus")}: ${this.t("odo-no")}`);
      if (c.state.arrow) extra.push(this.t(`odo-arrow-${c.state.arrow.replace("_", "-")}`));
      const row = h(
        "button",
        { type: "button", class: "odo-row" },
        h("b", {}, String(c.tooth)),
        h("span", {}, [c.notation, ...extra].filter(Boolean).join(" · ")),
        h("small", {}, c.source === "earlier" ? (c.date ?? "") : ""),
      );
      row.addEventListener("click", () => this.open(c.tooth));
      return row;
  }

  // --- Pick mode ----------------------------------------------------------------------

  private picks(): Pick[] {
    return this.input ? parsePicks(this.input.value) : [];
  }

  private setPicks(p: Pick[]): void {
    if (!this.input) return;
    this.input.value = picksValue(p);
    this.input.dispatchEvent(new Event("change", { bubbles: true }));
    this.render();
    this.focusOn(this.focusTooth);
  }

  /** Toggles a whole tooth, or one surface of it (surfaces mode). */
  private togglePick(tooth: number, surface: Surface | null): void {
    const picks = this.picks();
    const i = picks.findIndex((p) => p.tooth === tooth);
    if (surface === null || !this.data.surfaces) {
      if (i >= 0) picks.splice(i, 1);
      else picks.push({ tooth, surfaces: "" });
    } else {
      const cur = i >= 0 ? (picks[i]?.surfaces ?? "") : "";
      const next = cur.includes(surface) ? cur.replace(surface, "") : cur + surface;
      const norm = SURFACES.filter((s) => next.includes(s)).join("");
      if (i >= 0) picks.splice(i, 1);
      if (norm || i < 0) picks.push({ tooth, surfaces: norm });
    }
    this.setPicks(picks);
  }

  // --- Events -------------------------------------------------------------------------

  private toothOf(target: EventTarget | null): { tooth: number; surface: Surface | null } | null {
    const e = target instanceof Element ? target : null;
    const g = e?.closest("g.tooth");
    if (!g) return null;
    const s = e?.getAttribute("data-surface");
    return { tooth: Number(g.getAttribute("data-tooth")), surface: s ? (s as Surface) : null };
  }

  private onClick(ev: MouseEvent): void {
    const hit = this.toothOf(ev.target);
    if (!hit) return;
    this.focusTooth = hit.tooth;
    if (this.data.mode === "pick") this.togglePick(hit.tooth, hit.surface);
    else this.open(hit.tooth);
  }

  private onKey(ev: KeyboardEvent): void {
    const hit = this.toothOf(ev.target);
    if (!hit) return;
    const key = ev.key;
    if (key === "Enter" || key === " ") {
      ev.preventDefault();
      if (this.data.mode === "pick") this.togglePick(hit.tooth, null);
      else this.open(hit.tooth);
      return;
    }
    if (this.data.mode === "pick" && this.data.surfaces) {
      const s = key.toUpperCase();
      if ((SURFACES as readonly string[]).includes(s)) {
        ev.preventDefault();
        this.togglePick(hit.tooth, s as Surface);
        return;
      }
    }
    const next = this.neighbour(hit.tooth, key);
    if (next !== null) {
      ev.preventDefault();
      this.focusOn(next);
    }
  }

  /** Arrow keys move within a row and to the nearest tooth of the next row. */
  private neighbour(tooth: number, key: string): number | null {
    const c = this.cells.find((x) => x.tooth === tooth);
    if (!c) return null;
    const row = ROWS[c.row] ?? [];
    switch (key) {
      case "ArrowLeft":
        return row[c.col - 1] ?? null;
      case "ArrowRight":
        return row[c.col + 1] ?? null;
      case "Home":
        return row[0] ?? null;
      case "End":
        return row[row.length - 1] ?? null;
      case "ArrowUp":
      case "ArrowDown": {
        const r = c.row + (key === "ArrowUp" ? -1 : 1);
        const target = this.cells.filter((x) => x.row === r);
        if (!target.length) return null;
        const best = target.reduce((a, b) => (Math.abs(b.x - c.x) < Math.abs(a.x - c.x) ? b : a));
        return best.tooth;
      }
      default:
        return null;
    }
  }

  private focusOn(tooth: number): void {
    this.focusTooth = tooth;
    for (const g of this.svg.querySelectorAll("g.tooth")) {
      g.setAttribute("tabindex", g.getAttribute("data-tooth") === String(tooth) ? "0" : "-1");
    }
    (this.svg.querySelector(`g.tooth[data-tooth="${tooth}"]`) as SVGGElement | null)?.focus();
  }

  // --- Chart mode: the tooth panel ------------------------------------------------------

  /** Called by app.js when the page is left or saved with an edited tooth still open. */
  warnUnsaved(): void {
    const err = this.panel.querySelector<HTMLElement>(".error");
    if (err) {
      err.textContent = this.t("odo-unsaved");
      err.hidden = false;
    }
    this.panel.scrollIntoView({ block: "center" });
    this.panel.querySelector<HTMLElement>("[data-save]")?.focus();
  }

  private open(tooth: number): void {
    if (this.unsaved && this.editing) {
      if (this.editing.tooth !== tooth) this.warnUnsaved();
      return;
    }
    const ct = this.chart.get(tooth);
    const state: ToothState = structuredClone(ct?.state ?? emptyState());
    // A tooth without codes starts with an empty choice, so the first code is one step away.
    if (this.data.editable && !state.entries.length) state.entries.push(blankEntry());
    this.editing = { tooth, state };
    this.status.textContent = "";
    this.render();
    this.renderPanel();
    this.panel.hidden = false;
    this.list.hidden = true;
    (this.panel.querySelector<HTMLElement>(".odo-entry select:enabled") ?? this.panel.querySelector<HTMLElement>("h3"))?.focus({ preventScroll: true });
    this.panel.scrollIntoView({ block: "nearest" });
  }

  private close(): void {
    const tooth = this.editing?.tooth;
    this.editing = null;
    this.unsaved = false;
    this.panel.hidden = true;
    this.list.hidden = false;
    this.panel.replaceChildren();
    this.render();
    if (tooth) this.focusOn(tooth);
  }

  private renderPanel(): void {
    const ed = this.editing;
    if (!ed) return;
    const { tooth, state } = ed;
    const ct = this.chart.get(tooth);
    const editable = this.data.editable;
    const p = this.panel;
    p.replaceChildren();
    p.setAttribute("role", "group");
    p.setAttribute("aria-label", `${this.t("odo-tooth")} ${tooth}`);
    const title = h("h3", { tabindex: "-1" }, `${this.t("odo-tooth")} ${tooth}`);
    // What is on record, never changed by editing; the edit gets a line of its own.
    const when = ct?.source === "visit" ? this.t("odo-this-visit") : `${this.t("odo-from-earlier")} ${ct?.date ?? ""}`;
    const source = ct ? h("p", { class: "muted" }, ct.notation ? `${when}: ${ct.notation}` : when) : "";
    const preview = h("p", { class: "odo-preview" });
    p.append(title, source, preview);

    // Entries.
    if (!state.entries.length) p.append(h("p", { class: "muted" }, this.t("odo-no-entries")));
    const list = h("ol", { class: "odo-entries" });
    state.entries.forEach((e, i) => list.append(this.entryRow(e, i, editable)));
    p.append(list);
    if (editable) {
      const add = h("button", { type: "button", class: "secondary small odo-add" }, this.t("odo-add"));
      add.disabled = state.entries.some((e) => !e.code);
      add.addEventListener("click", () => {
        state.entries.push(blankEntry());
        this.renderPanel();
        (this.panel.querySelector("ol.odo-entries li:last-child select") as HTMLElement | null)?.focus();
      });
      p.append(add);
    }

    // Flags and arrow.
    const flags = h("div", { class: "odo-flags" });
    flags.append(
      this.triChoice("odo-caries", state.has_caries, (v) => (state.has_caries = v), editable),
      this.triChoice("odo-calculus", state.has_calculus, (v) => (state.has_calculus = v), editable),
      this.arrowSelect(state, editable),
    );
    p.append(flags);

    // Actions.
    const err = h("p", { class: "error", role: "alert", hidden: "" });
    const actions = h("div", { class: "odo-actions" });
    if (editable) {
      const save = h("button", { type: "button", "data-save": "" }, this.t("odo-save"));
      save.addEventListener("click", () => void this.save(err));
      actions.append(save);
      if (ct?.source === "visit") {
        const reset = h("button", { type: "button", class: "danger" }, this.t("odo-reset"));
        // It drops what this visit recorded for the tooth: asked twice.
        reset.addEventListener("click", () => {
          if (reset.dataset["sure"]) return void this.reset(err);
          reset.dataset["sure"] = "1";
          reset.textContent = this.t("odo-reset-confirm");
        });
        reset.addEventListener("blur", () => {
          delete reset.dataset["sure"];
          reset.textContent = this.t("odo-reset");
        });
        actions.append(reset);
      }
    }
    const hist = h("button", { type: "button", class: "secondary small odo-history-button" }, this.t("odo-history"));
    const histBox = h("div", { class: "odo-history" });
    hist.addEventListener("click", () => void this.history(histBox));
    const close = h("button", { type: "button", class: "secondary" }, editable ? this.t("odo-cancel") : this.t("odo-close"));
    close.addEventListener("click", () => this.close());
    actions.append(close);
    title.after(hist);
    p.append(err, actions, histBox);
    this.refreshPreview();
    p.oninput = p.onchange = () => {
      this.unsaved = true;
    };
    p.onkeydown = (ev) => {
      if (ev.key === "Enter" && editable && ev.target instanceof HTMLInputElement) {
        ev.preventDefault();
        void this.save(err);
        return;
      }
      if (ev.key === "Escape") {
        ev.preventDefault();
        if (this.unsaved) this.warnUnsaved();
        else this.close();
      }
    };
  }

  private refreshPreview(): void {
    const prev = this.panel.querySelector<HTMLElement>(".odo-preview");
    if (!prev || !this.editing) return;
    const next = notation(chosen(this.editing.state.entries));
    const saved = this.chart.get(this.editing.tooth)?.notation ?? "";
    prev.hidden = next === saved;
    prev.textContent = `${this.t("odo-will-save")}: ${next || "—"}`;
  }

  private entryRow(e: Entry, i: number, editable: boolean): HTMLLIElement {
    const li = h("li", { class: "odo-entry" });
    const id = `${this.uid}-e${i}`;
    // Code, grouped as in the book.
    const sel = h("select", { id: `${id}-code`, "aria-label": this.t("odo-code") });
    if (!e.code) sel.append(h("option", { value: "" }, this.t("odo-choose-code")));
    const groups = new Map<string, HTMLOptGroupElement>();
    for (const c of this.data.codes) {
      let og = groups.get(c.group);
      if (!og) {
        og = h("optgroup", { label: this.t(`odo-group-${c.group}`) });
        groups.set(c.group, og);
        sel.append(og);
      }
      const o = h("option", { value: c.code }, `${c.code} · ${c.label}`);
      if (c.code === e.code) o.selected = true;
      og.append(o);
    }
    sel.disabled = !editable;
    const code = (): Code | undefined => this.codes.get(e.code);

    // Surfaces.
    const fs = h("fieldset", { class: "odo-surfaces" });
    fs.append(h("legend", {}, this.t("odo-surfaces")));
    const boxes: HTMLInputElement[] = [];
    for (const s of SURFACES) {
      const cb = h("input", { type: "checkbox", value: s });
      cb.checked = (e.surfaces ?? "").includes(s);
      boxes.push(cb);
      const lab = h("label", { class: "check", title: this.t(`odo-surface-${s.toLowerCase()}`) }, cb, ` ${s}`);
      fs.append(lab);
      cb.addEventListener("change", () => {
        const v = boxes.filter((b) => b.checked).map((b) => b.value).join("");
        e.surfaces = v || null;
        this.refreshPreview();
      });
    }
    // Note.
    const note = h("input", { type: "text", maxlength: "200", "aria-label": this.t("odo-note"), placeholder: this.t("odo-note") });
    note.value = e.note ?? "";
    note.addEventListener("input", () => {
      e.note = note.value.trim() || null;
      this.refreshPreview();
    });

    const syncSurfaces = (): void => {
      const takes = code()?.takes_surfaces ?? false;
      fs.disabled = !editable || !takes;
      if (!takes) {
        e.surfaces = null;
        boxes.forEach((b) => (b.checked = false));
      }
      note.disabled = !editable || !e.code;
      const add = this.panel.querySelector<HTMLButtonElement>(".odo-add");
      if (add) add.disabled = !e.code;
    };
    sel.addEventListener("change", () => {
      e.code = sel.value;
      syncSurfaces();
      this.refreshPreview();
    });
    syncSurfaces();

    li.append(sel, fs, note);
    if (editable && (e.code || this.editing?.state.entries.length !== 1)) {
      const rm = h("button", { type: "button", class: "danger small" }, this.t("odo-remove"));
      rm.addEventListener("click", () => {
        this.unsaved = true;
        this.editing?.state.entries.splice(i, 1);
        this.renderPanel();
      });
      li.append(rm);
    }
    return li;
  }

  /** Not recorded / yes / no, one tap each. */
  private triChoice(labelId: string, v: boolean | null, set: (v: boolean | null) => void, editable: boolean): HTMLElement {
    const box = h("fieldset", { class: "seg" }, h("legend", {}, this.t(labelId)));
    box.disabled = !editable;
    for (const [val, lab] of [[null, "odo-unset"], [true, "odo-yes"], [false, "odo-no"]] as const) {
      const radio = h("input", { type: "radio", name: `${this.uid}-${labelId}`, value: val === null ? "" : val ? "yes" : "no" });
      radio.checked = v === val;
      radio.addEventListener("change", () => set(val));
      const text = val === null ? [h("span", { "aria-hidden": "true" }, "–"), h("span", { class: "visually-hidden" }, this.t(lab))] : [h("span", {}, this.t(lab))];
      box.append(h("label", {}, radio, ...text));
    }
    return box;
  }

  private arrowSelect(state: ToothState, editable: boolean): HTMLElement {
    const id = `${this.uid}-arrow`;
    const sel = h("select", { id });
    const opts: [string, string][] = [
      ["", "odo-arrow-none"],
      ["left", "odo-arrow-left"],
      ["right", "odo-arrow-right"],
      ["rotate_left", "odo-arrow-rotate-left"],
      ["rotate_right", "odo-arrow-rotate-right"],
    ];
    for (const [val, lab] of opts) {
      const o = h("option", { value: val }, this.t(lab));
      o.selected = (state.arrow ?? "") === val;
      sel.append(o);
    }
    sel.disabled = !editable;
    sel.addEventListener("change", () => (state.arrow = sel.value ? (sel.value as Arrow) : null));
    return h("div", {}, h("label", { for: id }, this.t("odo-arrow")), sel);
  }

  // --- Server calls -----------------------------------------------------------------------

  private async post(url: string, body: unknown): Promise<{ ok: boolean; json: { tooth?: ChartTooth | null; error?: string | null } }> {
    const res = await fetch(url, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", "X-CSRF-Token": csrfToken() },
      body: body === undefined ? null : JSON.stringify(body),
    });
    document.dispatchEvent(new Event("dc:request"));
    let json: { tooth?: ChartTooth | null; error?: string | null } = {};
    try {
      json = (await res.json()) as typeof json;
    } catch {
      /* not JSON: a session or server error page */
    }
    return { ok: res.ok, json };
  }

  private showError(err: HTMLElement, msg: string | null | undefined): void {
    err.textContent = msg || this.t("odo-error-save");
    err.hidden = false;
  }

  private async save(err: HTMLElement): Promise<void> {
    const ed = this.editing;
    if (!ed) return;
    try {
      const r = await this.post(`${this.data.base}/${ed.tooth}`, { ...ed.state, entries: chosen(ed.state.entries) });
      if (!r.ok || !r.json.tooth) return this.showError(err, r.json.error);
      this.chart.set(ed.tooth, r.json.tooth);
      this.close();
      this.status.textContent = `${this.t("odo-tooth")} ${ed.tooth}: ${this.t("odo-saved")}`;
    } catch {
      this.showError(err, null);
    }
  }

  private async reset(err: HTMLElement): Promise<void> {
    const ed = this.editing;
    if (!ed) return;
    try {
      const r = await this.post(`${this.data.base}/${ed.tooth}/reset`, undefined);
      if (!r.ok) return this.showError(err, r.json.error);
      if (r.json.tooth) this.chart.set(ed.tooth, r.json.tooth);
      else this.chart.delete(ed.tooth);
      this.close();
      this.status.textContent = `${this.t("odo-tooth")} ${ed.tooth}: ${this.t("odo-saved")}`;
    } catch {
      this.showError(err, null);
    }
  }

  private async history(box: HTMLElement): Promise<void> {
    const ed = this.editing;
    if (!ed) return;
    box.replaceChildren(h("h4", {}, this.t("odo-history")));
    try {
      const res = await fetch(`${this.data.base}/${ed.tooth}/history`, { credentials: "same-origin" });
    document.dispatchEvent(new Event("dc:request"));
      const list = res.ok ? ((await res.json()) as ChartTooth[]) : [];
      if (!list.length) {
        box.append(h("p", { class: "muted" }, this.t("odo-history-empty")));
        return;
      }
      const ul = h("ul", {});
      for (const t of list) ul.append(h("li", {}, `${t.date ?? ""} · ${t.notation || "—"}`));
      box.append(ul);
    } catch {
      box.append(h("p", { class: "error" }, this.t("odo-error-save")));
    }
  }
}

if (!customElements.get(DcOdontogram.tagName)) {
  customElements.define(DcOdontogram.tagName, DcOdontogram);
}
