// One message opened by its address, on a phone and on a desktop.
import { expect, test, type Locator, type Page, type Route } from "@playwright/test";
import { conversations, recorded, said } from "./conversations";
import { CODER, CONVOY, flotillad, REVIEWER, text, verb, type Row, type Tables } from "./flotillad";

const SEAT = `${CONVOY}/role:coder`;
const at = (name: string) => `project:p/role:owner/message:message-${name}`;
const BODY = "The north berth is free until six and the east one until noon.\n\nWhich should the barge take? `berths/2031/december/north-and-east-quays/allocations-as-agreed.toml` lists both. <b>Soon</b>, [if you can](javascript:alert(1)): see [the plan](https://example.org/plan).";
const message = (name: string, more: Row = {}): Row => ({
  home: "h",
  address: at(name),
  state: "waiting",
  kind: "question",
  title: "Which berth should the barge take?",
  place: "Berths · coder",
  subject: null,
  convoy: CONVOY,
  sender: SEAT,
  receiver: "project:p/role:owner",
  from: SEAT,
  to: "person:me",
  to_person: true,
  answerable: true,
  waits_on: "person:me",
  ended: null,
  at: "2026-01-05T09:00:00Z",
  body: BODY,
  ...more,
});
const over = (ended: string | null): Row => ({ state: "over", waits_on: null, ended });

// flotillad's `inbox`, as `flotilla-engine-messages` describes it, and its
// message verbs.
const flag = (name: string): Row => ({ name, type: "boolean" });
const tables = (rows: Row[]): Tables => ({
  inbox: {
    schema: {
      fields: [
        text("home"),
        text("address"),
        text("state", { roles: ["badge"] }),
        text("kind", { roles: ["badge"] }),
        text("title", { roles: ["caption"] }),
        text("place", { roles: ["place"] }),
        text("subject"),
        text("convoy"),
        text("sender"),
        text("receiver"),
        text("from"),
        text("to"),
        flag("to_person"),
        flag("answerable"),
        text("waits_on"),
        text("ended"),
        { name: "at", type: "datetime", roles: ["past"] },
        text("body", { roles: ["body"] }),
      ],
      primaryKey: ["home", "address"],
      subject: { kind: "message", field: "address" },
      about: [{ field: "convoy", kind: "convoy", fills: { role: { field: "subject", segment: "role" } } }],
    },
    rows,
  },
  verbs: {
    schema: {
      fields: [text("name"), text("subject"), text("label"), flag("default"), text("effect"), flag("idempotent"), text("picks"), { name: "when", type: "array", items: { type: "string" } }, { name: "reads", type: "array", items: { type: "string" } }, text("source")],
      primaryKey: ["name"],
    },
    rows: [
      { name: "convoy.resolve_stall", subject: "convoy", label: "Resolve a stalled crew", ...verb },
      { name: "message.acknowledge", subject: "message", label: "Acknowledge", ...verb },
      { name: "message.answer", subject: "message", label: "Answer", ...verb },
      { name: "message.send", subject: "role", label: "Send", ...verb },
    ],
  },
  verbs_params: {
    schema: { fields: [text("verb"), text("name"), text("label"), text("type"), flag("required")], primaryKey: ["verb", "name"] },
    rows: [
      { verb: "convoy.resolve_stall", name: "message", label: "Message", type: "text", required: true },
      { verb: "message.answer", name: "text", label: "Text", type: "text", required: true },
      { verb: "message.send", name: "text", label: "Text", type: "text", required: true },
    ],
  },
});

const link = (address: string) => `/?subject=${encodeURIComponent(address)}`;
const talks = (page: Page) =>
  conversations(page, {
    [CODER.address as string]: [...recorded(["parallel-tools", "edit-patch"]), ...said("q", "assistant", "I have asked which berth the barge should take.", 9_000)],
    [REVIEWER.address as string]: said("r", "assistant", "The reviewer's own words.", 20),
  });

/// Nothing of the page is cut off at its sides, or scrolls sideways.
async function fits(page: Page) {
  const wide = await page.evaluate(() => {
    const over = [...document.querySelectorAll<HTMLElement>("body *")].filter((at) => {
      const box = at.getBoundingClientRect();
      // What a conversation's code and tables hold scrolls inside them.
      return box.width > 0 && box.right > innerWidth + 0.5 && !at.closest(".fearnought");
    });
    return [document.documentElement.scrollWidth - innerWidth, ...over.map((at) => at.className || at.tagName)];
  });
  expect(wide).toEqual([0]);
}

/// Each is big enough for a finger.
async function touchable(targets: Locator) {
  await expect(targets.first()).toBeVisible();
  for (const target of await targets.all()) {
    if (!(await target.isVisible())) continue;
    const box = (await target.boundingBox())!;
    expect(Math.min(box.height, box.width), await target.innerText()).toBeGreaterThanOrEqual(44);
  }
}

for (const [device, viewport] of Object.entries({ phone: { width: 375, height: 700 }, desktop: { width: 1280, height: 800 } })) {
  const phone = device === "phone";
  test.describe(device, () => {
    test.use({ viewport, hasTouch: phone });

    // The link a push carries: the message, the conversation of who asked it
    // and not its crew's newest, and one box, which answers the message.
    test("a waiting message opens with who asked it and is answered once", async ({ page }) => {
      const errors: string[] = [];
      page.on("pageerror", (error) => errors.push(error.message));
      const fleet = await flotillad(page, tables([message("a")]));
      await talks(page);
      await page.goto(link(at("a")));
      const letter = page.locator(".letter");
      await expect(letter.getByRole("heading")).toHaveText("Which berth should the barge take?");
      await expect(letter.getByRole("status")).toHaveText("Waiting on you.");
      await expect(letter.locator(".text code")).toHaveText(/^berths.*toml$/);
      // Nothing in it is the page's own markup, or runs.
      await expect(letter.locator(".text")).toContainText("<b>Soon</b>, if you can: see the plan.");
      await expect(letter.locator(".text a")).toHaveAttribute("href", "https://example.org/plan");
      await expect(letter.locator(".says")).not.toContainText("Waiting");
      await expect(page.locator(".events .fn-scroller")).toContainText("I have asked which berth the barge should take.");
      await expect(page.locator(".grid")).toBeHidden();
      const boxes = page.locator("textarea:visible");
      await expect(boxes).toHaveCount(1);
      await fits(page);
      if (phone) {
        await touchable(page.locator(".ways button, .letter button, .answer button, .answer textarea, .answer summary, .crew button"));
        await expect(page.locator(".side")).toBeHidden();
        await expect(page.locator(".inbox")).toBeHidden();
        // As the keyboard leaves it.
        await boxes.focus();
        await page.setViewportSize({ width: 375, height: 330 });
        await expect(boxes).toBeFocused();
        await expect(boxes).toBeInViewport({ ratio: 1 });
        await expect(page.getByRole("button", { name: "Answer" })).toBeInViewport({ ratio: 1 });
        await expect(letter.getByRole("heading")).toBeInViewport({ ratio: 1 });
        await expect(letter.locator(".text p").first()).toBeInViewport({ ratio: 1 });
        for (const button of ["Acknowledge", "Open this conversation", "Inbox"]) await expect(page.getByRole("button", { name: button })).toBeHidden();
        await expect(page.locator(".answer summary")).toBeHidden();
        await fits(page);
        await page.setViewportSize(viewport);
        await boxes.blur();
        await expect(page.getByRole("button", { name: "Acknowledge" })).toBeVisible();
        await expect(page.locator(".events .fn-scroller")).toContainText("I have asked which berth the barge should take.");
      }

      await boxes.fill("The north one.");
      const answer = fleet.hold();
      await page.locator(".answer form", { has: page.locator("textarea") }).first().evaluate((form: HTMLFormElement) => {
        form.requestSubmit();
        form.requestSubmit();
      });
      await expect(page.getByRole("button", { name: "Answer" })).toBeDisabled();
      answer();
      await expect(page.locator(".outcome")).toHaveText("Sent");
      fleet.upsert("inbox", ["h", at("a")], message("a", over("answered")), 2);
      await expect(letter.getByRole("status")).toHaveText("No longer waiting: it was answered.");
      await expect(boxes).toHaveCount(0);
      expect(fleet.runs).toMatchObject([{ path: "/verbs/message.answer", body: { subjects: [at("a")], params: { text: "The north one." } } }]);
      expect(fleet.runs).toHaveLength(1);
      expect(errors).toEqual([]);
    });

    // As in the conversation's own box.
    test("Enter answers, once, and Shift+Enter starts a line", async ({ page }) => {
      const fleet = await flotillad(page, tables([message("a")]));
      await talks(page);
      await page.goto(link(at("a")));
      const words = page.getByRole("textbox", { name: "Answer" });
      await words.fill("The north one,");
      await words.press("Shift+Enter");
      await words.pressSequentially("until six.");
      // Enter that ends a composition chooses a word.
      await words.dispatchEvent("keydown", { key: "Enter", isComposing: true });
      await expect(words).toHaveValue("The north one,\nuntil six.");
      expect(fleet.runs).toHaveLength(0);

      const answer = fleet.hold();
      await words.press("Enter");
      await words.press("Enter");
      await expect(page.locator(".outcome")).toHaveText("Sending…");
      await words.press("Enter");
      await expect(words).toHaveValue("The north one,\nuntil six.");
      answer();
      await expect(page.locator(".outcome")).toHaveText("Sent");
      await expect(page.locator(".act .error:visible")).toHaveCount(0);
      expect(fleet.runs.map(({ body }) => body.params)).toEqual([{ text: "The north one,\nuntil six." }]);
    });

    test("a message that waits no more says why, and offers no box", async ({ page }) => {
      const ended = { answered: "it was answered", acknowledged: "it was acknowledged", replaced: "a newer message replaced it", withdrawn: "it was withdrawn", received: "nothing more is asked of you", undelivered: "it expired, or couldn't be delivered" };
      const old = message("old", over(null));
      await flotillad(page, tables([...Object.keys(ended).map((how) => message(how, over(how))), old]));
      await talks(page);
      for (const [how, says] of [...Object.entries(ended), ["old", "it was answered, acknowledged or replaced"]]) {
        await page.goto(link(at(how)));
        await expect(page.locator(".stands")).toHaveText(`No longer waiting: ${says}.`);
        await expect(page.locator(".events .fn-scroller")).toContainText("I have asked");
        await expect(page.locator("textarea:visible")).toHaveCount(0);
        await fits(page);
      }
    });

    test("a message nobody knows says so", async ({ page }) => {
      await flotillad(page, tables([message("a")]));
      await page.goto(link(at("gone")));
      await expect(page.locator(".stands")).toContainText("Nothing here knows this message.");
      await expect(page.locator(".conversation")).toBeHidden();
      await expect(page.locator("textarea:visible")).toHaveCount(0);
      await fits(page);
    });

    // One flotilla itself sent, which can be answered all the same.
    test("a message whose sender has no conversation says so", async ({ page }) => {
      const judge = "fleet:lab/role:stall-judge";
      await flotillad(page, tables([message("a", { sender: judge, from: judge, convoy: null })]));
      await page.goto(link(at("a")));
      await expect(page.locator(".letter")).toContainText("stall-judge sent this, and has no conversation to show.");
      await expect(page.locator(".conversation")).toBeHidden();
      await expect(page.getByRole("textbox", { name: "Answer" })).toBeEditable();
      await fits(page);
    });

    test("a refused answer says why and keeps what was typed", async ({ page }) => {
      const fleet = await flotillad(page, tables([message("a")]));
      await talks(page);
      await page.goto(link(at("a")));
      await page.getByRole("textbox", { name: "Answer" }).fill("The north one.");
      fleet.refuse("already answered as another");
      const answer = page.getByRole("button", { name: "Answer" });
      await answer.click();
      await expect(page.locator(".outcome")).toHaveText("Failed: already answered as another");
      await expect(page.getByRole("textbox", { name: "Answer" })).toHaveValue("The north one.");
      await fits(page);

      // Answered elsewhere meanwhile, what was typed can still be read.
      fleet.upsert("inbox", ["h", at("a")], message("a", over("answered")), 2);
      await expect(page.locator(".stands")).toHaveText("No longer waiting: it was answered.");
      await expect(page.getByRole("textbox", { name: "Answer" })).toHaveValue("The north one.");
      await expect(answer).toBeDisabled();
      expect(fleet.runs).toHaveLength(1);
    });

    test("an answer refused while the page is elsewhere is told on return", async ({ page }) => {
      const fleet = await flotillad(page, tables([message("a")]));
      await talks(page);
      await page.goto(link(at("a")));
      const words = page.getByRole("textbox", { name: "Answer" });
      await words.fill("The north one.");
      const answer = fleet.hold();
      fleet.refuse("already answered as another");
      await page.getByRole("button", { name: "Answer" }).click();
      await expect.poll(() => fleet.runs).toHaveLength(1);
      await words.blur();
      await page.getByRole("button", { name: "Open this conversation" }).click();
      await expect(page.locator(".letter")).toBeHidden();
      const told = page.waitForResponse("**/verbs/message.answer");
      answer();
      await told;
      for (const outcome of ["Failed: already answered as another", ""]) {
        await page.goBack();
        await expect(page.locator(".stands")).toHaveText("Waiting on you.");
        await expect(words).toHaveValue("The north one.");
        await expect(page.locator(".outcome")).toHaveText(outcome);
        await page.goForward();
        await expect(page.locator(".letter")).toBeHidden();
      }
    });

    test("a fleet that can't be followed says so wherever the page is, until it can", async ({ page }) => {
      await flotillad(page);
      const unreadable = (route: Route) => route.fulfill({ body: "not a listing" });
      await page.route("**/tables", unreadable);
      const says = page.locator(".standing");
      const again = page.locator(".retry");
      for (const shows of ["/", "/?inbox="]) {
        await page.goto(shows);
        await expect(says).toBeVisible();
        await expect(says).toContainText("list of tables couldn't be read");
        if (phone) await touchable(again);
        await fits(page);
      }
      await page.unroute("**/tables", unreadable);
      await again.click();
      await expect(page.locator("body")).toHaveAttribute("data-reading", "live");
      await expect(says).toHaveText("");
      await expect(again).toBeHidden();
      if (phone) await expect(page.locator(".table")).toBeHidden();
    });

    test("what is typed outlives the connection and a look elsewhere", async ({ page }) => {
      const fleet = await flotillad(page, tables([message("a"), message("b", { title: "And the tug?" })]));
      await talks(page);
      await page.goto(link(at("a")));
      const words = page.getByRole("textbox", { name: "Answer" });
      await words.fill("The north");
      await fleet.sockets[0].close({ code: 1001, reason: "restarting" });
      await expect(page.locator("body")).toHaveAttribute("data-reading", "old");
      await words.pressSequentially(" one");
      await expect(page.locator("body")).toHaveAttribute("data-reading", "live");
      await expect(words).toHaveValue("The north one");
      await expect(words).toBeFocused();

      if (phone) {
        // The way back returns once the box is left.
        await page.locator(".letter h1").click();
        await page.locator(".ways").getByRole("button", { name: "Inbox" }).click();
      }
      await page.locator(".inbox .message", { hasText: "And the tug?" }).click();
      await expect(page.locator(".letter h1")).toHaveText("And the tug?");
      await expect(words).toHaveValue("");
      await page.goBack();
      if (phone) {
        await expect(page.locator(".inbox")).toBeVisible();
        await page.goBack();
      }
      await expect(page.locator(".letter h1")).toHaveText("Which berth should the barge take?");
      await expect(words).toHaveValue("The north one");
      await page.getByRole("button", { name: "Answer" }).click();
      await expect.poll(() => fleet.runs.map(({ body }) => body.params)).toEqual([{ text: "The north one" }]);
    });

    // The browser's own Back and Forward go between the inbox, the message
    // and its conversation.
    test("a message opens from the inbox, and Back returns there", async ({ page }) => {
      await flotillad(page, tables([message("a")]));
      await talks(page);
      await page.goto("/?inbox");
      const row = page.locator(".inbox .message");
      await expect(row).toContainText("Which berth should the barge take?");
      await fits(page);
      if (phone) {
        await touchable(page.locator(".ways button, .inbox button"));
        const here = page.getByRole("navigation", { name: "Page" }).locator('[aria-current="page"]');
        await expect(here).toHaveText("Inbox");
        await page.getByRole("button", { name: "Fleet" }).click();
        await expect(here).toHaveText("Fleet");
        await page.goBack();
        await expect(page.locator(".side")).toBeHidden();
      }
      await row.click();
      await expect(page).toHaveURL(new RegExp(`subject=${encodeURIComponent(at("a"))}$`));
      await expect(page.locator(".stands")).toHaveText("Waiting on you.");
      await expect(row).toHaveAttribute("aria-current", "true");
      await expect(page.locator(".ways [aria-current]")).toHaveCount(0);

      await page.getByRole("button", { name: "Open this conversation" }).click();
      await expect(page.locator(".letter")).toBeHidden();
      await expect(page.locator(".conversation")).toBeVisible();
      await fits(page);
      if (phone) await touchable(page.locator(".ways button, .crew button, .reply button, .reply textarea"));
      await page.goBack();
      await expect(page.locator(".stands")).toHaveText("Waiting on you.");
      await page.goBack();
      await expect(page.locator(".letter")).toBeHidden();
      await expect(row).toBeVisible();
      await expect(row).not.toHaveAttribute("aria-current", "true");
      await page.goForward();
      await expect(page.locator(".stands")).toHaveText("Waiting on you.");
    });

    // What acts on the crew stands apart, so no other box looks like the answer.
    test("what acts on the crew says that it answers nothing", async ({ page }) => {
      await flotillad(page, tables([message("a", { subject: SEAT })]));
      await talks(page);
      await page.goto(link(at("a")));
      await expect(page.locator("textarea:visible")).toHaveCount(1);
      await page.locator(".answer summary").click();
      await expect(page.locator(".answer details")).toContainText("None of them answers it.");
      await expect(page.getByRole("button", { name: "Resolve a stalled crew" })).toBeVisible();
      await fits(page);
    });
  });
}
