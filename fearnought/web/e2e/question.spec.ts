import { expect, test } from "@playwright/test";
import { open } from "./demo";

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
