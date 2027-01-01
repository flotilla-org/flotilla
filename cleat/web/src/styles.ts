// In a cascade layer, so that any rule of the host's wins.

const CSS_TEXT = `
@layer cleat-terminal {
  .cleat-terminal {
    position: relative;
    overflow: hidden;
    width: 100%;
    height: 100%;
    cursor: text;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
  }
  .cleat-terminal > * { position: absolute; }
  .cleat-terminal > canvas { inset: 0 auto auto 0; display: block; }
  .cleat-terminal > textarea {
    width: 1px;
    margin: 0;
    padding: 0;
    border: 0;
    outline: 0;
    resize: none;
    overflow: hidden;
    white-space: pre;
    opacity: 0;
    pointer-events: none;
  }
  .cleat-terminal > textarea.composing { opacity: 1; text-decoration: underline; }
  .cleat-terminal > .screen {
    inset: 0;
    overflow: hidden;
    white-space: pre;
    color: transparent;
    pointer-events: none;
  }
  .cleat-terminal > [role="tooltip"] {
    max-width: min(100%, 40em);
    box-sizing: border-box;
    padding: 0.3em 0.6em;
    border-radius: 4px;
    font: 12px/1.4 system-ui, sans-serif;
    white-space: pre-line;
    overflow-wrap: anywhere;
    pointer-events: none;
    color: light-dark(#1f2328, #e6e6e3);
    background: light-dark(#ffffff, #222427);
    box-shadow: 0 1px 6px rgb(0 0 0 / 0.4);
  }
  .cleat-terminal > [role="tooltip"][hidden] { display: none; }
}`;

let sheet: CSSStyleSheet | undefined;

/** Once for each document or shadow root. */
export function adoptStyles(root: Document | ShadowRoot) {
  if (!sheet) {
    sheet = new CSSStyleSheet();
    sheet.replaceSync(CSS_TEXT);
  }
  if (!root.adoptedStyleSheets.includes(sheet)) root.adoptedStyleSheets.push(sheet);
}
