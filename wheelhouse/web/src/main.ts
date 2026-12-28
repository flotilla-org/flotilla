// The page: a fleet's sidebar, one of its tables and the reader's inbox, live
// from the flotillad that serves its origin. `?fixture` shows the sidebar
// alone, from recorded facts that never change.
import { loadBinnacle } from "@flotilla-org/binnacle";
import { Core } from "./core/wheelhouse_wasm";
import config from "../../data/sidebar/daily-driver.kdl?raw";
import { fixture, withControl } from "./fixture";
import { live } from "./live";
import "./style.css";

// The one module: vite.config.ts gives binnacle the page's core for its own.
await loadBinnacle();
const root = document.getElementById("root")!;
if (new URLSearchParams(location.search).has("fixture")) await fixture(new Core(withControl(config)), root);
else live(new Core(config), root);
