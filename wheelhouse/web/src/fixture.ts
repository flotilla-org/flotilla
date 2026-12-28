import type { Core, Effect } from "./core/wheelhouse_wasm";
import { createSidebar } from "./sidebar";
import facts from "../../data/sidebar/fixture.jsonl?raw";

const PROVIDER = "fixture";

/// The daily driver declares no control, so its projects' heading gets one here.
export const withControl = (config: string) =>
  `${config.replace('value="Projects"', '$&\n  control "display-variable" variable="fixture"')}
display-variable "fixture" type="bool" default=false label="Fixture" icon="F" persist=false\n`;

/// The sidebar over the recorded fleet, applied at time 0 and never ticked.
export async function fixture(core: Core, root: HTMLElement) {
  const carryOut = (effect: Effect) => {
    switch (effect.effect) {
      case "focus":
        core.complete(effect.request, undefined, undefined);
        break;
      case "materialize":
        core.complete(effect.request, undefined, "the browser can't open workspaces yet");
        break;
      case "open-url":
        window.open(effect.url, "_blank", "noopener");
        break;
      case "copy-url":
        void navigator.clipboard?.writeText(effect.url);
        break;
      case "invoke-verb":
        core.complete(effect.request, undefined, "a recorded fleet runs nothing");
        break;
    }
  };
  root.className = "sidebar";
  const sidebar = createSidebar(root, core, carryOut);
  core.apply(0, PROVIDER, facts);
  sidebar.follow();

  // For tests: the page's model, and a fresh view to compare it with.
  Object.assign(window, {
    wheelhouse: {
      model: sidebar.view,
      fresh: () => core.view(),
      apply: (now: number, jsonl: string) => {
        core.apply(now, PROVIDER, jsonl);
        sidebar.follow();
      },
      intend: sidebar.intend,
      forget: sidebar.forget,
    },
  });
}
