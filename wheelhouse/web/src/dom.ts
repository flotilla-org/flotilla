/// A `tag` element of class `name`, saying `text`.
export function element<K extends keyof HTMLElementTagNameMap>(tag: K, name = "", text = ""): HTMLElementTagNameMap[K] {
  const made = document.createElement(tag);
  if (name) made.className = name;
  if (text) made.textContent = text;
  return made;
}

export function button(name: string, text: string, press: () => void): HTMLButtonElement {
  const made = element("button", name, text);
  made.type = "button";
  made.addEventListener("click", press);
  return made;
}

/// Makes `parent`'s children `wanted`, moving only those out of place, so
/// what stays keeps its focus and its scroll.
export function place(parent: Element, wanted: readonly Element[]) {
  const keep = new Set(wanted);
  for (const child of [...parent.children]) if (!keep.has(child)) child.remove();
  wanted.forEach((child, at) => {
    if (parent.children[at] !== child) parent.insertBefore(child, parent.children[at] ?? null);
  });
}

/// Sets text that a repeat would only select away from.
export function say(at: Element, text: string) {
  if (at.textContent !== text) at.textContent = text;
}
