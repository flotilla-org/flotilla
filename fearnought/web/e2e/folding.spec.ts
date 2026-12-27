import { expect, test } from "@playwright/test";
import { open, rest, scroller, top } from "./demo";

test("tool calls come folded, and unfold where they are", async ({ page }) => {
  await open(page, "tools");
  const run = page.getByRole("button", { name: /Ran 1 command/ });
  const call = page.getByRole("button", { name: /shell Run the tests failed/ });
  await expect(run).toHaveAttribute("aria-expanded", "false");
  await expect(call).toHaveCount(0);

  const at = await top(run);
  await run.click();
  await expect(run).toHaveAttribute("aria-expanded", "true");
  expect(Math.abs((await top(run)) - at)).toBeLessThan(1);

  await call.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByText("1 test failed")).toBeVisible();
  await expect(call).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByText("1 test failed")).toHaveCount(0);

  await run.click();
  await expect(call).toHaveCount(0);
});

test("reasoning is folded under its own header", async ({ page }) => {
  await open(page, "long");
  const thinking = page.getByRole("button", { name: "Thinking" }).last();
  await scroller(page).hover();
  await expect(async () => {
    await page.mouse.wheel(0, -200);
    await rest(page);
    await expect(thinking).toBeInViewport({ timeout: 1 });
  }).toPass();
  await thinking.click();
  await expect(page.getByText("They want an overview.")).toBeVisible();
});

test("a subagent's conversation opens through the host", async ({ page }) => {
  await open(page, "tools");
  await page.evaluate(async () => {
    const { ConversationWidget, widget, jsonl } = window.demo;
    widget()!.destroy();
    const log = jsonl([
      { type: "Hello", contract: 2 },
      { type: "RunStarted", threadId: "t", seq: 1, runId: "r" },
      { type: "ToolCallStart", threadId: "t", seq: 2, toolCallId: "c", toolCallName: "Task", title: "Survey", kind: "agent" },
      { type: "RunStarted", threadId: "s", seq: 1, runId: "q", parent: { threadId: "t", toolCallId: "c" } },
      { type: "TextMessageStart", threadId: "s", seq: 2, messageId: "m", role: "assistant" },
      { type: "TextMessageContent", threadId: "s", seq: 3, messageId: "m", delta: "Two crates." },
    ]);
    await ConversationWidget.create(document.querySelector("main")!, {
      log,
      onOpen: (target) => (document.querySelector("#said")!.textContent = JSON.stringify(target)),
    });
  });
  for (const fold of [/Survey/, /Subagent/]) {
    const header = page.getByRole("button", { name: fold, expanded: false }).first();
    if (await header.isVisible()) await header.click();
  }
  await page.getByRole("button", { name: /^Open/ }).click();
  await expect(page.locator("#said")).toHaveText('{"kind":"thread","thread":"s"}');
});
