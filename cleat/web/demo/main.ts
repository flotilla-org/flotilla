// Plays recordings of real sessions in the component. The address says which:
//
//   ?show=vim        one of recordings/, "all" of them, or "many" of one
//   &count=16        how many, for "many"
//   &of=busy         which, for "many"
//   &at=end          the last frame at once
//   &bench           the milliseconds of a frame in which all of "many" change
//   &fit             the whole of a large grid
//   &size=15         the font's size

import { loadCleatTerminal, TerminalWidget, type TerminalOptions } from "../src/index";
import { load, names, type Chunk } from "./recordings";

const query = new URLSearchParams(location.search);
const show = query.get("show") ?? "all";
const main = document.querySelector("main")!;
const said = document.querySelector("output")!;

for (const name of ["all", ...names, "many"]) {
  const link = document.createElement("a");
  link.href = `?show=${name}`;
  link.textContent = name;
  if (name === show) link.setAttribute("aria-current", "page");
  document.querySelector("nav")!.append(link, " ");
}

function terminal(label: string, more: TerminalOptions = {}): TerminalWidget {
  const el = main.appendChild(document.createElement("div"));
  const widget = new TerminalWidget(el, binding, {
    label,
    font: { family: '"JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace', size: Number(query.get("size") ?? 13) },
    onInput: (event) => (said.textContent = event),
    onScroll: (command) => (said.textContent = command),
    onResize: ({ cols, rows }) => (said.textContent = `${label} has room for ${cols}×${rows}`),
    ...more,
  });
  if (query.has("fit")) widget.fit();
  return widget;
}

/** Plays a recording once, as it was recorded. */
function play(widget: TerminalWidget, chunks: Chunk[]) {
  const started = performance.now();
  let next = 0;
  const step = () => {
    while (next < chunks.length && chunks[next]!.at <= performance.now() - started) widget.receive(chunks[next++]!.bytes);
    if (next < chunks.length) setTimeout(step, chunks[next]!.at - (performance.now() - started));
  };
  step();
}

// It counts from its import on, so before there are terminals.
const bench = query.has("bench") ? (await import("./bench")).bench : undefined;
const binding = await loadCleatTerminal();
const of = query.get("of") ?? "busy";
const shown = show === "all" ? names : show === "many" ? Array<string>(Number(query.get("count") ?? 16)).fill(of) : [show];
if (shown.length > 1) {
  main.style.setProperty("--across", String(show === "all" ? 2 : Math.ceil(Math.sqrt(shown.length))));
  main.style.setProperty("--height", show === "all" ? "24rem" : "14rem");
}
const widgets = await Promise.all(
  shown.map(async (name) => {
    const widget = terminal(name);
    const chunks = await load(name);
    if (bench) return widget;
    if (query.get("at") === "end") for (const { bytes } of chunks) widget.receive(bytes);
    else play(widget, chunks);
    return widget;
  }),
);

window.demo = { load, terminal, widgets };
if (bench) {
  main.style.setProperty("--height", `${Math.floor(main.clientHeight / Math.ceil(widgets.length / Math.ceil(Math.sqrt(widgets.length)))) - 8}px`);
  said.textContent = JSON.stringify(await bench(widgets, await load(of)));
}
