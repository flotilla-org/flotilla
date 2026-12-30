// One message, opened by its address: what it says and whether it still waits,
// above the conversation it belongs to, and below that what can be done with it.
import type { ActField, InboxAct, MessageView, Page } from "./core/wheelhouse_wasm";
import { button, element, place, say, sendsOnEnter } from "./dom";

type Input = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;
function inputFor(field: ActField): Input {
  if (field.kind === "text") return element("textarea");
  if (field.kind === "choice") return element("select");
  const input = element("input");
  if (field.kind === "number") input.inputMode = "decimal";
  return input;
}

/// An act's form. What is typed in it stays, however the message changes,
/// until the act has run.
function createForm(page: Page, acted: () => void) {
  const at = element("form", "act");
  const run = element("button");
  const wrong = element("p", "error");
  let act: InboxAct;
  let ran = false;
  let wrongly = "";
  let inputs: { field: ActField; label: HTMLElement; input: Input }[] = [];
  const clear = () => inputs.forEach(({ field, input }) => (input.value = field.default));
  // A press leaves the focus where it is: on a phone what shows follows it, and
  // the button would move from under the finger.
  run.addEventListener("mousedown", (event) => event.preventDefault());
  at.addEventListener("submit", (event) => {
    event.preventDefault();
    if (act.confirm && !window.confirm(act.confirm)) return;
    const refused = page.act(act.index, inputs.map(({ input }) => input.value));
    wrongly = refused ?? "";
    say(wrong, wrongly);
    ran ||= refused === undefined;
    if (ran) run.disabled = true;
    acted();
  });
  return {
    at,
    written: () => ran || inputs.some(({ field, input }) => input.value !== field.default),
    draw(now: InboxAct, { pending, failed, says }: MessageView) {
      act = now;
      inputs = act.fields.map((field) => {
        const before = inputs.find((made) => made.field.name === field.name);
        if (before && JSON.stringify(before.field) === JSON.stringify(field)) return before;
        const [label, text, input] = [element("label"), element("span", "", field.label), inputFor(field)];
        if (input instanceof HTMLSelectElement) {
          const options = field.required ? field.options : ["", ...field.options];
          input.append(...options.map((option) => new Option(option, option)));
        }
        input.value = before && before.input.value !== before.field.default ? before.input.value : field.default;
        input.required = field.required;
        if (act.fields.length === 1 && input instanceof HTMLTextAreaElement) sendsOnEnter(input, run);
        label.append(text, input);
        return { field, label, input };
      });
      if (ran && !pending) {
        if (!failed) clear();
        ran = false;
      }
      say(run, act.label);
      run.disabled = pending || act.unavailable !== "";
      run.title = act.unavailable || act.help;
      at.classList.toggle("bare", inputs.length === 0);
      say(wrong, act.unavailable && act.unavailable !== says ? act.unavailable : wrongly);
      place(at, [...inputs.map(({ label }) => label), run, wrong]);
    },
  };
}

type Form = ReturnType<typeof createForm>;

export function createMessage(letter: HTMLElement, answer: HTMLElement, page: Page, openSubject: (address: string) => void, acted: () => void) {
  const [title, line, stands, text] = [element("h1"), element("p", "says"), element("p", "stands"), element("div", "text")];
  const [links, alone] = [element("nav", "links"), element("p", "says")];
  stands.setAttribute("role", "status");
  const outcome = element("output", "outcome");
  const acts = element("div", "acts");
  const more = element("details");
  const [others, apart] = [element("div", "acts"), element("p", "says", "These act on what the message is about. None of them answers it.")];
  more.append(element("summary", "", "More"), apart, others);

  /// Each message's forms by verb, though another is shown.
  const written = new Map<string, Map<string, Form>>();
  let shown: string | undefined;
  let running = false;
  let body = "";

  function leave() {
    const forms = written.get(shown ?? "");
    if (forms && ![...forms.values()].some((form) => form.written())) written.delete(shown!);
    shown = undefined;
    letter.replaceChildren();
    answer.replaceChildren();
  }

  function draw(view: MessageView) {
    if (view.address !== shown) {
      leave();
      shown = view.address;
      more.open = running = false;
      say(outcome, "");
      links.replaceChildren();
    }
    const forms = written.get(view.address) ?? new Map<string, Form>();
    written.set(view.address, forms);
    const drawn = (act: InboxAct) => {
      const form = forms.get(act.verb) ?? createForm(page, acted);
      forms.set(act.verb, form);
      form.draw(act, view);
      return form;
    };

    letter.dataset.stands = view.stands;
    say(title, view.title || "Message");
    say(line, [view.line, view.time].filter(Boolean).join(" · "));
    say(stands, view.says);
    if (view.text !== body) {
      text.innerHTML = body = view.text;
      for (const link of text.querySelectorAll("a")) [link.target, link.rel] = ["_blank", "noopener noreferrer"];
    }
    say(alone, view.alone);
    const { conversation } = view;
    const leads = conversation ? [[conversation, "Open this conversation"]] : [];
    for (const address of new Set(view.about)) if (address !== conversation) leads.push([address, address]);
    if (links.dataset.to !== JSON.stringify(leads) || !links.children.length) {
      links.dataset.to = JSON.stringify(leads);
      links.replaceChildren(...leads.map(([address, says]) => button("link", says, () => openSubject(address))));
    }
    place(letter, [title, line, stands, ...(view.text ? [text] : []), ...(leads.length ? [links] : []), ...(view.alone ? [alone] : [])]);

    // Once it waits no more there is nothing to send; what was typed stays.
    const mine = view.acts.map(drawn).filter((form) => view.stands !== "over" || form.written());
    place(acts, mine.map((form) => form.at));
    place(others, view.others.map((act) => drawn(act).at));
    if (view.pending) say(outcome, "Sending…");
    else if (view.failed) say(outcome, `Failed: ${view.failed}`);
    else if (running) say(outcome, "Sent");
    outcome.classList.toggle("error", !view.pending && view.failed !== "");
    running = view.pending;
    place(answer, [acts, outcome, ...(view.others.length ? [more] : [])]);
  }

  return { draw, leave };
}
