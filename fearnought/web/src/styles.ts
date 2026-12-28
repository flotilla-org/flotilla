// The defaults, in a cascade layer, so that any rule of the host's wins. A
// host sets the look through the --fearnought-* variables (README.md).

const ANSI = [
  ["#24292f", "#8b949e"], ["#cf222e", "#ff7b72"], ["#116329", "#56d364"], ["#7d5200", "#e3b341"],
  ["#0969da", "#79c0ff"], ["#8250df", "#d2a8ff"], ["#1b7c83", "#56d4dd"], ["#6e7781", "#c9d1d9"],
  ["#57606a", "#6e7681"], ["#a40e26", "#ffa198"], ["#1a7f37", "#7ee787"], ["#633c01", "#f2cc60"],
  ["#218bff", "#a5d6ff"], ["#a475f9", "#e2c5ff"], ["#3192aa", "#87e5ec"], ["#8c959f", "#f0f6fc"],
];

const CSS_TEXT = `
@layer fearnought {
  .fearnought {
    color-scheme: var(--fearnought-color-scheme, light dark);
    --_text: var(--fearnought-text, light-dark(#1f2328, #e6e6e3));
    --_muted: var(--fearnought-muted, light-dark(#59636e, #9a9d9f));
    --_background: var(--fearnought-background, light-dark(#ffffff, #17181a));
    --_surface: var(--fearnought-surface, light-dark(#f4f5f6, #222427));
    --_border: var(--fearnought-border, light-dark(#d5d9dd, #3a3d41));
    --_accent: var(--fearnought-accent, light-dark(#0b62c4, #7ab7ff));
    --_on-accent: var(--fearnought-on-accent, light-dark(#ffffff, #10233a));
    --_success: var(--fearnought-success, light-dark(#17693a, #6fce8e));
    --_warning: var(--fearnought-warning, light-dark(#8a5300, #e5b04b));
    --_danger: var(--fearnought-danger, light-dark(#b3261e, #ff8f86));
    --_gap: var(--fearnought-gap, 0.75em);
    --_radius: var(--fearnought-radius, 8px);
    --_mono: var(--fearnought-mono-font, ui-monospace, SFMono-Regular, Menlo, Consolas, monospace);
    ${ANSI.map(([light, dark], i) => `--_ansi-${i}: var(--fearnought-ansi-${i}, light-dark(${light}, ${dark}));`).join("\n    ")}
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    box-sizing: border-box;
    background: var(--_background);
    color: var(--_text);
    font: var(--fearnought-size, 1rem) / var(--fearnought-line-height, 1.55) var(--fearnought-font, system-ui, sans-serif);
    overflow-wrap: anywhere;
    -webkit-text-size-adjust: 100%;
  }
  .fearnought *, .fearnought *::before { box-sizing: border-box; }
  .fearnought [hidden] { display: none !important; }
  .fearnought :is(p, h1, h2, h3, h4, h5, h6, pre, ul, ol, li, blockquote, hr, table, fieldset) { margin: 0; padding: 0; border: 0; min-width: 0; }
  .fearnought :is(button, input, textarea) { font: inherit; color: inherit; }
  .fearnought :focus-visible { outline: 2px solid var(--_accent); outline-offset: 2px; }

  .fearnought .fn-scroller { position: absolute; inset: 0 0 auto; overflow: hidden auto; overflow-anchor: none; overscroll-behavior: contain; }
  .fearnought .fn-scroller:focus-visible { outline-offset: -2px; }
  .fearnought .fn-space { position: relative; min-height: 100%; }
  .fearnought .fn-content {
    position: absolute; inset-inline: 0; display: flow-root;
    max-width: var(--fearnought-width, 50rem); margin-inline: auto;
    padding-inline: var(--fearnought-inset, clamp(0.75rem, 3vw, 1.5rem));
  }
  .fearnought .fn-body { display: flow-root; }
  .fearnought [data-held] { position: absolute; height: 0; width: 100%; overflow: hidden; opacity: 0; pointer-events: none; }

  .fearnought .fn-block { padding-bottom: var(--_gap); }
  .fearnought :is(.fn-turn-head, .fn-section-head, .fn-task, .fn-alert, .fn-footnote-label) { display: none; }
  .fearnought [data-head] > :is(.fn-turn-head, .fn-alert) { display: block; }
  .fearnought [data-head] > .fn-section-head { display: flex; }

  .fearnought .fn-turn[data-head] { padding-top: calc(var(--_gap) * 1.25); }
  .fearnought .fn-turn[data-foot] { padding-bottom: calc(var(--_gap) * 0.5); }
  .fearnought .fn-turn-head { color: var(--_muted); font-size: 0.8em; font-weight: 600; padding-bottom: 0.35em; }
  .fearnought .fn-user > .fn-body { background: var(--_surface); padding-inline: 1em; }
  .fearnought .fn-user[data-head] > .fn-body { border-start-start-radius: var(--_radius); border-start-end-radius: var(--_radius); padding-top: var(--_gap); }
  .fearnought .fn-user[data-foot] > .fn-body { border-end-start-radius: var(--_radius); border-end-end-radius: var(--_radius); }

  .fearnought .fn-heading > * { font-weight: 650; line-height: 1.3; padding-top: 0.35em; text-wrap: balance; }
  .fearnought h1 { font-size: 1.4em; }
  .fearnought h2 { font-size: 1.22em; }
  .fearnought h3 { font-size: 1.08em; }
  .fearnought :is(h4, h5, h6) { font-size: 1em; }
  .fearnought :is(.fn-paragraph, .fn-notice, .fn-divider, .fn-embed) > p { white-space: pre-wrap; }
  .fearnought :is(.fn-notice, .fn-divider, .fn-embed) { color: var(--_muted); font-size: 0.875em; }
  .fearnought .fn-divider > p { display: flex; align-items: center; gap: 1em; }
  .fearnought .fn-divider > p::before, .fearnought .fn-divider > p::after { content: ""; flex: 1; border-top: 1px solid var(--_border); }
  .fearnought hr { border-top: 1px solid var(--_border); }
  .fearnought a { color: var(--_accent); text-underline-offset: 0.15em; text-decoration: underline; cursor: pointer; }
  .fearnought code { font-family: var(--_mono); font-size: 0.88em; background: var(--_surface); border-radius: 4px; padding: 0.1em 0.3em; }
  .fearnought .fn-user code { background: var(--_background); }

  .fearnought pre { font-family: var(--_mono); font-size: 0.84em; line-height: 1.5; tab-size: 4; background: var(--_surface); border-radius: var(--_radius); padding: 0.7em 0.9em; }
  .fearnought :is(.fn-code, .fn-input) > pre { white-space: pre; overflow-x: auto; overflow-wrap: normal; }
  .fearnought .fn-log > pre { white-space: pre-wrap; }
  .fearnought pre ins { color: var(--_success); text-decoration: none; }
  .fearnought pre del { color: var(--_danger); text-decoration: none; }
  .fearnought pre small { color: var(--_muted); font-size: inherit; }

  .fearnought .fn-list { padding-inline-start: 1.6em; }
  .fearnought .fn-item:not([data-head]), .fearnought .fn-item[data-task] { list-style: none; }
  .fearnought .fn-item::marker { color: var(--_muted); }
  .fearnought .fn-item .fn-block { padding-bottom: calc(var(--_gap) * 0.4); }
  .fearnought .fn-list[data-foot] { padding-bottom: calc(var(--_gap) * 0.6); }
  .fearnought .fn-list .fn-list[data-foot] { padding-bottom: 0; }
  .fearnought .fn-item[data-task] { position: relative; }
  .fearnought .fn-item[data-task][data-head] > .fn-task { display: block; position: absolute; inset-inline-start: -1.5em; }
  .fearnought .fn-task input { margin: 0; accent-color: var(--_accent); }

  .fearnought .fn-quote { border-inline-start: 3px solid var(--_border); padding-inline-start: 1em; }
  .fearnought .fn-quote:not([data-alert=""]) { border-color: var(--_accent); }
  .fearnought .fn-quote:is([data-alert="warning"], [data-alert="caution"]) { border-color: var(--_warning); }
  .fearnought .fn-quote[data-foot] { margin-bottom: calc(var(--_gap) * 0.8); }
  .fearnought .fn-alert { font-weight: 600; text-transform: capitalize; color: var(--_accent); }
  .fearnought .fn-alert:empty { display: none; }
  .fearnought .fn-quote:is([data-alert="warning"], [data-alert="caution"]) > .fn-alert { color: var(--_warning); }
  .fearnought .fn-footnote { font-size: 0.875em; padding-inline-start: 2em; position: relative; }
  .fearnought .fn-footnote[data-head] > .fn-footnote-label { display: block; position: absolute; inset-inline-start: 0; color: var(--_muted); }

  .fearnought .fn-table { overflow-x: auto; }
  .fearnought table { border-collapse: collapse; font-size: 0.94em; font-variant-numeric: tabular-nums; }
  .fearnought :is(th, td) { padding: 0.4em 0.8em; border-bottom: 1px solid var(--_border); text-align: start; vertical-align: top; overflow-wrap: normal; }
  .fearnought th { font-weight: 600; white-space: nowrap; }

  .fearnought .fn-section-head { align-items: stretch; gap: 0.5em; padding-bottom: 0.25em; }
  .fearnought .fn-toggle {
    flex: 1; min-width: 0; min-height: 2em; display: flex; flex-wrap: wrap; align-items: baseline; column-gap: 0.6em; padding: 0.25em 0.4em 0.25em 1.5em;
    position: relative; border: 0; border-radius: 6px; background: none; text-align: start; font-size: 0.92em; color: var(--_muted); cursor: pointer;
  }
  .fearnought .fn-toggle:hover { background: var(--_surface); color: var(--_text); }
  .fearnought .fn-toggle::before {
    content: ""; position: absolute; inset-inline-start: 0.45em; top: 0.75em; width: 0.4em; height: 0.4em;
    border: solid currentColor; border-width: 0 1.5px 1.5px 0; transform: rotate(-45deg);
  }
  .fearnought .fn-toggle[aria-expanded="true"]::before { transform: rotate(45deg); }
  .fearnought .fn-toggle > span { min-width: 0; }
  .fearnought .fn-label { color: var(--_text); }
  .fearnought .fn-run > .fn-section-head .fn-label { color: inherit; }
  .fearnought .fn-kind, .fearnought .fn-duration, .fearnought .fn-status { font-size: 0.86em; }
  .fearnought .fn-kind { font-family: var(--_mono); }
  .fearnought :is(.fn-failed, .fn-status-failed) { color: var(--_danger); }
  .fearnought .fn-status-waiting { color: var(--_warning); font-weight: 600; }
  .fearnought .fn-section > .fn-body { margin-inline-start: 0.6em; padding-inline-start: 0.9em; border-inline-start: 1px solid var(--_border); }
  .fearnought .fn-section[data-foot] { padding-bottom: calc(var(--_gap) * 0.35); }
  .fearnought .fn-reasoning > .fn-body { color: var(--_muted); }
  .fearnought .fn-open { border: 1px solid var(--_border); border-radius: 6px; background: none; padding: 0 0.7em; font-size: 0.86em; cursor: pointer; }

  .fearnought .fn-questions { border: 1px solid var(--_border); border-radius: var(--_radius); padding: 1em; background: var(--_background); }
  .fearnought .fn-quote .fn-questions { border: 0; padding: 0.25em 0 0; }
  .fearnought :is(.fn-column, .fn-card, .fn-picker, .fn-questions) { display: flex; flex-direction: column; gap: 0.6em; }
  .fearnought .fn-row { display: flex; flex-wrap: wrap; gap: 0.6em; }
  .fearnought .fn-strong, .fearnought legend { font-weight: 600; }
  .fearnought .fn-detail { color: var(--_muted); font-size: 0.9em; }
  .fearnought .fn-choice { display: grid; grid-template-columns: auto 1fr; column-gap: 0.6em; padding: 0.45em 0.6em; border: 1px solid var(--_border); border-radius: 6px; cursor: pointer; }
  .fearnought .fn-choice:not(:has(:enabled)) { cursor: default; }
  .fearnought .fn-choice:has(:checked) { border-color: var(--_accent); }
  .fearnought .fn-choice input { margin: 0.35em 0 0; accent-color: var(--_accent); }
  .fearnought .fn-choice .fn-detail { grid-column: 2; }
  .fearnought .fn-field { display: grid; gap: 0.25em; }
  .fearnought .fn-field > span:empty, .fearnought .fn-choice > span:empty { display: none; }
  .fearnought :is(.fn-field input, .fn-field textarea, .fn-find input[type="search"]) {
    width: 100%; min-width: 0; padding: 0.4em 0.6em; border: 1px solid var(--_border); border-radius: 6px; background: var(--_background);
  }
  .fearnought .fn-button { min-height: 2.4em; padding: 0.35em 1em; border: 1px solid var(--_border); border-radius: 6px; background: var(--_surface); cursor: pointer; }
  .fearnought .fn-button.fn-primary { background: var(--_accent); border-color: var(--_accent); color: var(--_on-accent); }
  .fearnought .fn-button.fn-borderless { background: none; border-color: transparent; color: var(--_muted); }
  .fearnought :is(.fn-button, .fn-choice input, .fn-field input, .fn-field textarea):disabled { opacity: 0.5; cursor: default; }

  .fearnought .fn-find { display: flex; align-items: center; gap: 0.4em; padding: 0.5em 0.75em; border-bottom: 1px solid var(--_border); font-size: 0.92em; }
  .fearnought .fn-find input[type="search"] { flex: 1; max-width: 20em; }
  .fearnought .fn-find output { min-width: 5.5em; color: var(--_muted); font-variant-numeric: tabular-nums; }
  .fearnought .fn-find button { min-width: 2.2em; min-height: 2.2em; border: 1px solid transparent; border-radius: 6px; background: none; cursor: pointer; }
  .fearnought .fn-find button:hover { background: var(--_surface); }
  .fearnought .fn-find button[aria-pressed="true"] { border-color: var(--_accent); color: var(--_accent); }

  .fearnought .fn-activity { padding: 0.4em 1.5em; color: var(--_muted); font-size: 0.875em; border-top: 1px solid var(--_border); }
  .fearnought .fn-latest {
    position: absolute; inset-inline: 0; bottom: 1em; margin-inline: auto; width: fit-content; padding: 0.4em 1em;
    border: 1px solid var(--_border); border-radius: 99px; background: var(--_background); box-shadow: 0 2px 8px rgb(0 0 0 / 0.18); font-size: 0.9em; cursor: pointer;
  }
  .fearnought .fn-view { position: relative; flex: 1; min-height: 0; }
}
::highlight(fearnought-find) { background-color: var(--fearnought-find, light-dark(#ffe58a, #6b5600)); color: light-dark(#1f2328, #ffffff); }
::highlight(fearnought-find-current) { background-color: var(--fearnought-find-current, light-dark(#ff9d2e, #c96f00)); color: light-dark(#1f2328, #ffffff); }
`;

let sheet: CSSStyleSheet | undefined;

/** Adds the defaults to the document or shadow root `el` is in, once. */
export function adoptStyles(el: Element) {
  sheet ??= new CSSStyleSheet();
  if (sheet.cssRules.length === 0) sheet.replaceSync(CSS_TEXT);
  const root = el.getRootNode();
  if (!(root instanceof Document || root instanceof ShadowRoot)) throw new Error("fearnought: put the element in the page first");
  if (!root.adoptedStyleSheets.includes(sheet)) root.adoptedStyleSheets.push(sheet);
}
