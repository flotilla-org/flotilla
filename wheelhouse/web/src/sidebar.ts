// The sidebar on the page: each delta of the core's change stream is applied
// to the model and then to the elements of the rows, lists and headings it
// names, and to no others.
import type { Core, Delta, Effect, Intent, LevelMenuItem, Receipt } from "./core/wheelhouse_wasm";
import { button, element, place, say } from "./dom";
import { applyDelta, asView, emptyModel, type Model, type SectionModel } from "./model";

interface Row {
  li: HTMLLIElement;
  list: HTMLUListElement;
  draw(): void;
}

interface SectionView {
  at: HTMLElement;
  list: HTMLUListElement;
  rows: Map<string, Row>;
  /// Each key's parent, by which a row whose place shows it is found.
  parents: Map<string, string>;
  heading(): void;
}

export interface Sidebar {
  /// Shows what the core has changed.
  follow(): void;
  intend(intent: Intent): Receipt;
  /// For tests.
  view(): ReturnType<typeof asView>;
  forget(): void;
}

export function createSidebar(root: HTMLElement, core: Core, carryOut: (effect: Effect) => void): Sidebar {
  let subscription = core.subscribe();
  let model: Model = emptyModel();
  let sections = new Map<string, SectionView>();
  const variables = element("nav", "variables");
  const body = element("div");
  const errors = element("div");
  root.replaceChildren(variables, body, errors);

  function received(receipt: Receipt): Receipt {
    if (receipt.receipt === "accepted") receipt.effects.forEach(carryOut);
    follow();
    return receipt;
  }
  const intend = (intent: Intent) => received(core.applyIntent(intent));

  // The view menu of the level under a node (empty key: the section's top
  // level). The core keeps only the menu read last, so what is chosen is
  // found again in a fresh one.
  function levelMenu(key: string) {
    const at = element("span", "level-menu");
    const menu = element("menu");
    const choose = (item: LevelMenuItem) => {
      menu.remove();
      const index = core.levelMenu(key).findIndex((now) => now.kind === item.kind && now.label === item.label);
      if (index >= 0) received(core.chooseLevelMenu(index));
    };
    const more = button("more", "⋯", () => {
      if (menu.isConnected) return menu.remove();
      menu.replaceChildren(
        ...core.levelMenu(key).map((item) => {
          const entry = button("", `${item.checked ? "✓ " : ""}${item.label}`, () => choose(item));
          entry.dataset.kind = item.kind;
          const li = element("li");
          li.append(entry);
          return li;
        }),
      );
      at.append(menu);
    });
    more.setAttribute("aria-label", "view");
    at.append(more);
    return { at, draw: () => (at.hidden = core.levelMenu(key).length === 0) };
  }

  // A row away from its subject's home (its node's `reference`) is drawn as
  // at home for now: marking it is #835, part 2.
  function row(section: SectionModel, key: string): Row {
    const li = element("li");
    const line = element("div", "row");
    const list = element("ul");
    const caret = button("caret", "", () => intend({ intent: "toggle-placement", key }));
    caret.setAttribute("aria-label", "toggle");
    const leaf = element("span", "caret");
    const label = button("label", "", () => intend({ intent: "activate-placement", key }));
    const why = element("span", "why");
    const mark = element("span", "status");
    const menu = levelMenu(key);
    li.dataset.key = key;
    li.append(line);
    return {
      li,
      list,
      draw() {
        const node = section.nodes[key];
        const { status, attention } = node.content.presented;
        const says = node.outcome ?? status;
        li.className = Object.entries({ stale: node.stale, revealed: node.revealed, attention })
          .flatMap(([name, on]) => (on ? [name] : []))
          .join(" ");
        li.dataset.role = node.role;
        if (node.layout) li.dataset.layout = node.layout;
        else delete li.dataset.layout;
        say(caret, node.collapsed ? "▸" : "▾");
        say(label, node.label);
        label.title = node.label;
        label.dataset.state = node.state.state;
        // A reference to it elsewhere leads to this one.
        if (node.state.state === "live" && node.state.selected && !node.reference) label.setAttribute("aria-current", "true");
        else label.removeAttribute("aria-current");
        say(why, node.why ?? "");
        why.title = node.why ?? "";
        say(mark, says ?? "");
        menu.draw();
        place(line, [node.discloses ? caret : leaf, label, ...(node.why ? [why] : []), ...(says ? [mark] : []), menu.at]);
      },
    };
  }

  function open(name: string): SectionView {
    const at = element("section");
    const list = element("ul");
    const heading = element("h2");
    const title = element("span");
    const menu = levelMenu("");
    at.dataset.section = name;
    heading.append(title, menu.at);
    at.append(heading, list);
    return {
      at,
      list,
      rows: new Map(),
      parents: new Map(),
      heading() {
        const { fields } = model.sections[name].section.content;
        say(title, fields.map((field) => field.text).join(" ") || name);
        menu.draw();
      },
    };
  }

  /// Draws the list under `parent`: a collapsed node still shows the row on
  /// the line down to an open subject.
  function drawList(name: string, parent: string) {
    const section = model.sections[name];
    const view = sections.get(name)!;
    const row_ = parent === "" ? undefined : view.rows.get(parent);
    if (parent !== "" && !row_) return;
    const collapsed = parent !== "" && section.nodes[parent].collapsed;
    const shown = (section.children[parent] ?? []).filter((key) => !collapsed || section.nodes[key].openLine);
    const list = row_?.list ?? view.list;
    place(
      list,
      shown.map((key) => (view.rows.get(key) ?? shownRow(name, key)).li),
    );
    if (row_ && shown.length > 0) {
      // Put again where it is, it would lose the focus of a row in it.
      if (list.parentElement !== row_.li) row_.li.append(list);
    } else if (row_) list.remove();
    else view.at.hidden = shown.length === 0;
  }

  /// A row is made when it is first shown.
  function shownRow(name: string, key: string): Row {
    const made = row(model.sections[name], key);
    sections.get(name)!.rows.set(key, made);
    made.draw();
    drawList(name, key);
    return made;
  }

  // Kept by name, so the one pressed keeps its focus.
  const boxes = new Map<string, { at: HTMLElement; input: HTMLInputElement; text: HTMLElement }>();
  function box(name: string) {
    const [at, input, text] = [element("label"), element("input"), element("span")];
    input.type = "checkbox";
    input.addEventListener("change", () => intend({ intent: "toggle-display-variable", name }));
    at.append(input, text);
    return { at, input, text };
  }
  /// A display variable has a box where a section's template declares a
  /// control for it. Any other changes what this page doesn't draw.
  function drawVariables() {
    const declared = new Set(
      Object.values(model.sections).flatMap(({ section }) => section.content.controls.map((control) => control.variable)),
    );
    place(
      variables,
      model.variables
        .filter(({ name, value }) => typeof value === "boolean" && declared.has(name))
        .map(({ name, label, value }) => {
          const made = boxes.get(name) ?? box(name);
          boxes.set(name, made);
          made.input.checked = value === true;
          say(made.text, label || name);
          return made.at;
        }),
    );
  }

  function show(delta: Delta) {
    applyDelta(model, delta);
    const lists = new Map<string, Set<string>>();
    const changed = (section: string, parent: string) => {
      const of = lists.get(section);
      if (of) of.add(parent);
      else lists.set(section, new Set([parent]));
    };
    for (const op of delta.ops) {
      switch (op.op) {
        case "section":
          if (!sections.has(op.section.name)) sections.set(op.section.name, open(op.section.name));
          changed(op.section.name, "");
          break;
        case "remove-section":
          sections.delete(op.name);
          break;
        case "upsert": {
          const view = sections.get(op.section)!;
          changed(op.section, op.node.key);
          const parent = view.parents.get(op.node.key);
          if (parent !== undefined) changed(op.section, parent);
          break;
        }
        case "remove": {
          const view = sections.get(op.section);
          view?.rows.delete(op.key);
          view?.parents.delete(op.key);
          break;
        }
        case "children":
          changed(op.section, op.parent ?? "");
          break;
        case "errors":
          errors.replaceChildren(...model.errors.map((error) => element("p", "error", `${error.entity.id}: ${error.message}`)));
          break;
      }
    }
    if (delta.ops.some(({ op }) => op === "display-variables" || op === "section" || op === "remove-section")) drawVariables();
    for (const [name, parents] of lists) {
      const section = model.sections[name];
      const view = sections.get(name);
      if (!section || !view) continue;
      view.heading();
      for (const parent of parents) {
        for (const key of section.children[parent] ?? []) view.parents.set(key, parent);
        if (section.nodes[parent]) view.rows.get(parent)?.draw();
      }
      for (const parent of parents) if (parent === "" || section.nodes[parent]) drawList(name, parent);
    }
    place(
      body,
      model.order.map((name) => sections.get(name)!.at),
    );
  }

  // Both core calls throw for a subscription the core no longer knows:
  // follow again from a new one, whose first delta gives everything. Only
  // the core's calls are caught, so a failure to show a delta surfaces.
  function follow() {
    let delta;
    try {
      delta = core.changedSince(subscription) ? core.poll(subscription) : undefined;
    } catch (error) {
      console.warn("following the sidebar again:", error);
      subscription = core.subscribe();
      delta = core.poll(subscription);
      model = emptyModel();
      sections = new Map();
      drawVariables();
      errors.replaceChildren();
    }
    if (delta) show(delta);
  }

  return { follow, intend, view: () => structuredClone(asView(model)), forget: () => void core.unsubscribe(subscription) };
}
