import type { ConversationWidget } from "../src/index";
import type { conversations, events, items, jsonl } from "../demo/recordings";

declare global {
  interface Window {
    demo: {
      ConversationWidget: typeof ConversationWidget;
      conversations: typeof conversations;
      events: typeof events;
      items: typeof items;
      jsonl: typeof jsonl;
      widget: () => ConversationWidget | undefined;
    };
  }
}
