export const log = [
  { type: "Hello", contract: 2 },
  { type: "TextMessageStart", threadId: "t", seq: 1, messageId: "m", role: "assistant" },
  { type: "TextMessageContent", threadId: "t", seq: 2, messageId: "m", delta: "Ready **when** you are." },
]
  .map((event) => `${JSON.stringify(event)}\n`)
  .join("");
