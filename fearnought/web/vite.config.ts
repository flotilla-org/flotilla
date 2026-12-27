import { defineConfig, searchForWorkspaceRoot } from "vite";

export default defineConfig({
  build: { target: "es2022" },
  // The demo plays the event contract's fixtures too.
  server: { fs: { allow: [searchForWorkspaceRoot(process.cwd()), "../crates/conversation-events/fixtures"] } },
});
