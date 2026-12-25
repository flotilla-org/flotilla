import { expect, test } from "@playwright/test";
import { command, drawn, HELLO, open, scroller, scrollTo, show } from "./demo";

test.use({ viewport: { width: 900, height: 1800 } });

test("Markdown is drawn as the elements a page would use", async ({ page }) => {
  await open(page, "long");
  const answer = page.getByRole("article", { name: "Assistant" }).last();
  await expect(answer.getByRole("heading", { level: 2 })).toHaveText("How a line is read");
  await expect(answer.locator("ol > li").nth(1).locator("ul > li")).toHaveCount(3);
  await expect(answer.locator("strong").first()).toHaveText("two stages");
  await expect(answer.locator("blockquote")).toContainText("The tokeniser never fails");
  await expect(answer.locator("pre")).toContainText("    let words = tokenise(line);\n");

  const table = answer.getByRole("table");
  await expect(table.getByRole("columnheader")).toHaveText(["Stage", "File", "Tests", "Time per line"]);
  await expect(table.getByRole("row").nth(2).getByRole("cell")).toHaveText(["Builder", "src/builder.rs", "28", "1.1 µs"]);

  await expect(answer.getByRole("checkbox", { name: "Done" })).toBeChecked();
  await expect(answer.getByRole("checkbox", { name: "To do" })).toHaveCount(2);
});

test("a web link is a link, and a file goes to the host to open", async ({ page }) => {
  await open(page, "long");
  const web = page.getByRole("link", { name: "the edit distance" });
  await expect(web).toHaveAttribute("href", "https://example.com/edit-distance");
  await expect(web).toHaveAttribute("rel", /noopener/);
  const file = page.getByRole("link", { name: "src/script.rs" });
  await expect(file).not.toHaveAttribute("href");
  await file.press("Enter");
  await expect(page.locator("#said")).toHaveText('Open {"kind":"path","path":"src/script.rs"}');
});

// Text comes from an agent, which reads what anyone wrote: none of it is
// markup, and no link runs a script.
test("nothing in a conversation becomes markup or script", async ({ page }) => {
  await open(page, "tools");
  await page.evaluate(async () => {
    const { ConversationWidget, jsonl, widget } = window.demo;
    widget()!.destroy();
    const delta = "<img src=x onerror='window.hit=1'> [a](javascript:window.hit=1) `<script>window.hit=1</script>`\n\n<b id=raw>raw</b>";
    const log = jsonl([
      { type: "Hello", contract: 2 },
      { type: "TextMessageStart", threadId: "t", seq: 1, messageId: "m", role: "assistant" },
      { type: "TextMessageContent", threadId: "t", seq: 2, messageId: "m", delta },
    ]);
    await ConversationWidget.create(document.querySelector("main")!, { log });
  });
  const article = page.getByRole("article");
  await expect(article).toContainText("<script>window.hit=1</script>");
  await expect(article.locator("img, script, #raw, a[href]")).toHaveCount(0);
  expect(await page.evaluate(() => "hit" in window)).toBe(false);
});

test("only what is near the screen is on the page, wherever it is scrolled to", async ({ page }) => {
  await open(page, "long");
  const elements = () => page.locator(".fearnought *").count();
  const last = page.getByText("What is left to do:");
  expect(await elements()).toBeLessThan(1500);
  await expect(last.last()).toBeInViewport();
  await scrollTo(page, "Home");
  await expect(page.getByText("Run the benchmarks and the watcher in the background.").first()).toBeInViewport();
  expect(await elements()).toBeLessThan(1500);
  await scrollTo(page, "End");
  await expect(last.last()).toBeInViewport();
});

test("the page that hosts it sets the look, by variables and by its own rules", async ({ page }) => {
  await open(page, "tools", "&theme=dark");
  const article = page.getByRole("article").first();
  const style = (name: string) => article.evaluate((el, name) => getComputedStyle(el).getPropertyValue(name), name);
  expect(await style("color")).toBe("rgb(230, 230, 227)");
  await page.addStyleTag({ content: ":root { --fearnought-text: rgb(1, 2, 3); --fearnought-size: 20px } article { letter-spacing: 1px }" });
  await drawn(page);
  expect([await style("color"), await style("font-size"), await style("letter-spacing")]).toEqual(["rgb(1, 2, 3)", "20px", "1px"]);
});

test("destroy takes everything off the page", async ({ page }) => {
  await open(page, "long");
  await page.evaluate(() => window.demo.widget()!.destroy());
  await expect(page.locator("main > *")).toHaveCount(0);
});

test("terminal output has the host's colours, and swaps them in reverse video", async ({ page }) => {
  await open(page, "tools", "&theme=light");
  await show(page, [HELLO, ...command("paint", 1, "\x1b[31mred\x1b[0m \x1b[32mgreen\x1b[0m \x1b[7mreversed\x1b[0m")]);
  await page.getByRole("button", { name: /paint/ }).click();
  const color = (text: string, property: string) =>
    page.getByText(text, { exact: true }).evaluate((el, property) => getComputedStyle(el).getPropertyValue(property), property);
  expect(await color("red", "color")).toBe("rgb(207, 34, 46)");
  const [text, background] = await page
    .locator(".fearnought")
    .evaluate((el) => [getComputedStyle(el).color, getComputedStyle(el).backgroundColor]);
  expect([await color("reversed", "color"), await color("reversed", "background-color")]).toEqual([background, text]);

  await page.evaluate(() => document.documentElement.style.setProperty("--fearnought-ansi-1", "rgb(1, 2, 3)"));
  expect(await color("red", "color")).toBe("rgb(1, 2, 3)");
  expect(await color("green", "color")).toBe("rgb(17, 99, 41)");
});
