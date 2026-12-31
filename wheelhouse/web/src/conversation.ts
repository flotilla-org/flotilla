// A crew's conversation, with who else is in the crew and the box that
// replies. Whose it is, how its stream stands and what sending takes are the
// wasm's; fearnought/web draws the conversation, on the page's one module.
import { ConversationWidget } from "@flotilla-org/fearnought/component";
import * as core from "./core/wheelhouse_wasm";
import type { ConversationView, CrewMember, Follow, Page, ReplyBox } from "./core/wheelhouse_wasm";
import { button, element, place, say } from "./dom";
import { Refused, type Streams } from "./streams";

const UNLOADED = "Earlier messages couldn't be loaded";

interface Draft {
  text: string;
  /// It is on its way: it goes once it is accepted.
  sent: boolean;
}

interface Shown {
  session: string;
  label: string;
  widget: ConversationWidget;
  leave?: () => void;
}

export function createConversation(root: HTMLElement, page: Page, streams: Streams, openSubject: (address: string) => void, acted: () => void) {
  const [head, title, role, crew] = [element("header"), element("h1"), element("span", "role"), element("nav", "crew")];
  const body = element("div", "events");
  const [follows, says] = [element("p", "follows"), element("output")];
  const again = button("again", "Try again", () => {
    page.streamRetry(performance.now());
    acted();
  });
  const [unloaded, unloadedWhy] = [element("p", "unloaded"), element("output")];
  const afresh = button("again", "Open again", () => {
    if (!shown) return;
    open(shown.session, shown.label);
    page.streamReopen(performance.now());
    acted();
  });
  const [form, words, send, note] = [element("form", "reply"), element("textarea"), element("button", "send"), element("output", "note")];
  crew.setAttribute("aria-label", "Crew");
  words.rows = 1;
  head.append(title, role, crew);
  follows.append(says, again);
  unloaded.append(unloadedWhy, afresh);
  unloaded.hidden = true;
  form.append(words, send, note);
  root.replaceChildren(head, body, unloaded, follows, form);

  let shown: Shown | undefined;
  function close() {
    shown?.leave?.();
    shown?.widget.destroy();
    shown = undefined;
    unloaded.hidden = true;
    delete root.dataset.read;
  }

  function open(session: string, label: string) {
    close();
    const mine: Shown = {
      session,
      label,
      widget: new ConversationWidget(body, core, {
        label,
        onLoadEarlier(request) {
          streams.earlier(session, request.before).then(
            (part) => {
              if (shown !== mine) return;
              mine.widget.loadedEarlier(request, part);
              unloaded.hidden = true;
            },
            (error: unknown) => {
              if (shown !== mine) return;
              // Told of it, the widget asks again at the reader's next scroll.
              if (!(error instanceof Refused) || error.mayPass) mine.widget.loadEarlierFailed(request);
              say(unloadedWhy, `${UNLOADED}: ${error instanceof Error ? error.message : error}`);
              unloaded.hidden = false;
            },
          );
        },
        onAnswer(input) {
          mine.widget.answerFailed(input);
          say(note, "A question asked in the conversation can't be answered here yet.");
        },
      }),
    };
    shown = mine;
  }

  const members = new Map<string, HTMLElement>();
  function drawCrew(all: CrewMember[]) {
    const keys = new Set(all.map(({ address }) => address));
    for (const key of members.keys()) if (!keys.has(key)) members.delete(key);
    const wanted = all.map(({ address, label, running, shown }) => {
      const made = members.get(address) ?? button("", "", () => openSubject(address));
      members.set(address, made);
      say(made, running ? label : `${label} (finished)`);
      made.setAttribute("aria-pressed", String(shown));
      return made;
    });
    // One alone, and shown, is named beside the title.
    place(crew, all.length > 1 || all.some((member) => !member.shown) ? wanted : []);
  }

  /// What is written to each inbox, though another is shown.
  const drafts = new Map<string, Draft>();
  let inbox: string | undefined;
  function drawReply(reply: ReplyBox | undefined) {
    if (inbox !== reply?.inbox) {
      inbox = reply?.inbox;
      words.value = drafts.get(inbox ?? "")?.text ?? "";
      say(note, "");
    }
    form.hidden = !reply;
    if (!reply) return;
    const draft = drafts.get(reply.inbox);
    const pending = reply.sent === "pending";
    if (draft?.sent && !pending) {
      draft.sent = false;
      if (reply.sent === "idle") words.value = draft.text = "";
      say(note, reply.failed || "Sent");
    }
    words.placeholder = reply.prompt;
    words.setAttribute("aria-label", reply.prompt);
    words.readOnly = pending;
    send.disabled = pending || !reply.offered;
    say(send, pending ? "Sending…" : reply.button);
  }
  words.addEventListener("input", () => {
    if (inbox !== undefined) drafts.set(inbox, { text: words.value, sent: false });
    say(note, "");
  });
  words.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
    event.preventDefault();
    form.requestSubmit();
  });
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const draft = drafts.get(inbox ?? "");
    if (send.disabled || !draft?.text.trim()) return;
    const refused = page.reply(draft.text);
    draft.sent = refused === undefined;
    say(note, refused ?? "");
    if (draft.sent) send.disabled = true;
    acted();
  });

  return {
    close,

    draw(view: ConversationView) {
      if (view.session !== shown?.session) {
        close();
        if (view.session !== undefined) open(view.session, `Conversation with ${view.role}`);
      }
      say(title, view.title || view.role || "Conversation");
      say(role, view.title && !view.crew.some((member) => !member.shown) ? view.role : "");
      drawCrew(view.crew);
      root.dataset.follows = view.follows;
      say(says, view.says);
      follows.hidden = !view.says;
      again.hidden = view.follows !== "refused" && view.follows !== "lost";
      drawReply(view.reply ?? undefined);
    },

    follow({ stream, session }: Follow) {
      if (shown?.session !== session) return;
      const { widget } = shown;
      shown.leave?.();
      shown.leave = streams.follow(session, widget.dropped(), {
        opened() {
          page.streamOpened(stream, performance.now());
          acted();
        },
        came(events) {
          widget.append(events);
          root.dataset.read = "";
        },
        refused(status, why) {
          page.streamRefused(stream, status, why, performance.now());
          acted();
        },
        ended(last, why) {
          page.streamEnded(stream, why, last, performance.now());
          acted();
        },
      });
    },
  };
}
