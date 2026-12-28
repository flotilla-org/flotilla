import { expect, test } from "@playwright/test";
import { drawn, open } from "./demo";

test("a question is answered through its form, and an approval by its button", async ({ page }) => {
  await open(page, "question");
  const said = page.locator("#said");
  const submit = page.getByRole("button", { name: "Submit" });
  await expect(page.getByRole("status").filter({ hasText: "Waiting for your answer" })).toBeVisible();
  await expect(submit).toBeDisabled();
  await page.getByRole("radio", { name: /Two letters/ }).check();
  await expect(submit).toBeDisabled();
  await page.getByRole("checkbox", { name: /Commands/ }).check();
  // Typed a key at a time, each of which the form is drawn again for.
  const other = page.getByRole("textbox", { name: "Other" }).last();
  await other.pressSequentially("scripts");
  await expect(other).toBeFocused();
  await expect(other).toHaveValue("scripts");
  await submit.click();
  await expect(said).toHaveText(/^Answer /);
  const { resume } = JSON.parse((await said.textContent())!.slice("Answer ".length));
  expect(resume).toEqual([
    { interruptId: "toolu_1", status: "resolved", payload: { q0: "Two letters", q1: ["Commands", "scripts"] } },
  ]);
  await expect(page.getByText(/Two letters.*Commands, scripts/)).toBeVisible();
  await expect(page.getByRole("radio")).toHaveCount(0);

  // The call that asks opens by itself, since its choices are in it.
  await page.getByRole("button", { name: "Approve" }).click();
  await expect(said).toHaveText(/"payload":\{"decision":"allow"\}/);
  await expect(page.getByText("did you mean build?")).toBeVisible();
  await expect(page.getByRole("status").filter({ hasText: /Waiting|Working/ })).toHaveCount(0);
});

test("a question is answered once, or again if the answer couldn't be sent", async ({ page }) => {
  await open(page, "question");
  await page.evaluate(() => {
    const answers: string[] = [];
    Object.assign(window, { answers });
    window.demo.widget()!.update({ onAnswer: (input) => answers.push(input) });
  });
  const answers = () => page.evaluate(() => (window as unknown as { answers: string[] }).answers);
  const letters = page.getByRole("radio", { name: /Two letters/ });
  const other = page.getByRole("textbox", { name: "Other" }).last();
  const submit = page.getByRole("button", { name: "Submit" });
  await letters.check();
  await other.fill("scripts");
  await expect(submit).toBeEnabled();
  // Twice before a frame can disable it.
  await submit.evaluate((button: HTMLButtonElement) => {
    button.click();
    button.click();
  });
  await expect(submit).toBeDisabled();
  await expect(letters).toBeDisabled();
  await expect(other).toBeDisabled();
  await expect(page.getByRole("status").filter({ hasText: "Answer sent" })).toBeVisible();
  expect(await answers()).toHaveLength(1);

  await page.evaluate(([input]) => window.demo.widget()!.answerFailed(input!), await answers());
  await expect(page.getByRole("status").filter({ hasText: "Waiting for your answer" })).toBeVisible();
  await expect(letters).toBeChecked();
  await expect(other).toHaveValue("scripts");
  await submit.click();
  const [first, second, ...more] = await answers();
  expect([second, more]).toEqual([first, []]);
});

test("a question answered as the stream starts over takes no second answer", async ({ page }) => {
  await open(page, "question");
  const restart = () =>
    page.evaluate(() => {
      const { conversations, jsonl, widget } = window.demo;
      const all = conversations.question();
      const asked = all.slice(0, all.findIndex((event) => event.type === "RunFinished") + 1);
      const { threadId } = asked.at(-1)!;
      // The Hello apart, as it may be drawn before what it says is coming.
      widget()!.append(jsonl([{ type: "Hello", contract: 2, threadId, snapshot: { earlierItems: 0, oldestSeq: 1 } }]));
      return new Promise<void>((resolve) =>
        requestAnimationFrame(() => {
          widget()!.append(jsonl(asked.filter((event) => event.type !== "Hello")));
          resolve();
        }),
      );
    });
  await page.evaluate(() => {
    const answers: string[] = [];
    Object.assign(window, { answers });
    window.demo.widget()!.update({ onAnswer: (input) => answers.push(input) });
  });
  const answers = () => page.evaluate(() => (window as unknown as { answers: string[] }).answers);
  const letters = page.getByRole("radio", { name: /Two letters/ });
  await letters.check();
  await page.getByRole("textbox", { name: "Other" }).last().fill("scripts");
  await page.getByRole("button", { name: "Submit" }).click();
  await expect(page.getByRole("status").filter({ hasText: "Answer sent" })).toBeVisible();

  await restart();
  await drawn(page);
  await expect(letters).toBeDisabled();
  await expect(page.getByRole("status").filter({ hasText: "Answer sent" })).toBeVisible();

  await page.evaluate(([input]) => window.demo.widget()!.answerFailed(input!), await answers());
  await expect(letters).toBeEnabled();
  expect(await answers()).toHaveLength(1);
});

test("a host that takes no answers shows what is asked, with no way to answer it", async ({ page }) => {
  await open(page, "question");
  await page.evaluate(async () => {
    const { ConversationWidget, conversations, jsonl, widget } = window.demo;
    widget()!.destroy();
    const all = conversations.question();
    const [question, approval] = all.flatMap((event, i) => (event.type === "RunFinished" ? [i + 1] : []));
    const answers: string[] = [];
    const bare = await ConversationWidget.create(document.querySelector("main")!);
    bare.append(jsonl(all.slice(0, question)));
    Object.assign(window, {
      answers,
      answer: () => bare.append(jsonl(all.slice(question, approval))),
      take: (taken: boolean) => bare.update({ onAnswer: taken ? (input) => answers.push(input) : undefined }),
    });
  });
  type Host = { answers: string[]; answer(): void; take(taken: boolean): void };
  const take = (taken: boolean) => page.evaluate((taken) => (window as unknown as Host).take(taken), taken);
  const letters = page.getByRole("radio", { name: /Two letters/ });
  const submit = page.getByRole("button", { name: "Submit" });
  await expect(page.getByText("How far may a suggestion be from what was typed?")).toBeVisible();
  await expect(letters).toBeDisabled();
  await expect(submit).toHaveCount(0);

  await take(true);
  await letters.check();
  await expect(submit).toBeVisible();
  await take(false);
  await expect(submit).toHaveCount(0);
  await expect(letters).toBeDisabled();
  await expect(letters).toBeChecked();

  // An approval's choices are its buttons.
  await page.evaluate(() => (window as unknown as Host).answer());
  const approve = page.getByRole("button", { name: "Approve" });
  await expect(page.getByText("Run cargo test error?")).toBeVisible();
  await expect(page.getByText("Approve", { exact: true })).toBeVisible();
  await expect(approve).toHaveCount(0);
  await expect(page.getByRole("status").filter({ hasText: "Waiting for your answer" })).toBeVisible();

  await take(true);
  await approve.click();
  await expect(page.getByRole("status").filter({ hasText: "Answer sent" })).toBeVisible();
  expect(await page.evaluate(() => (window as unknown as Host).answers)).toHaveLength(1);
});
