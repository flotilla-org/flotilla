"""Playwright's browsers as a pinned input (#5004).

`playwright_browsers` lays pinned browser archives out as Playwright's own
cache directory, `<browser>-<revision>/...`, for PLAYWRIGHT_BROWSERS_PATH
(https://playwright.dev/docs/browsers#managing-browser-binaries), so
`playwright install` and its download never run. The revision is the one the
project's playwright-core names in its browsers.json; the archive is the one
its registry downloads for the host (lib/coreBundle.js, DOWNLOAD_PATHS).
"""

def _playwright_browsers_impl(ctx):
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir(
        "browsers",
        {name: dep[DefaultInfo].default_outputs[0] for name, dep in ctx.attrs.browsers.items()},
    ))]

playwright_browsers = rule(
    impl = _playwright_browsers_impl,
    attrs = {"browsers": attrs.dict(attrs.string(), attrs.dep(), doc = "Playwright's directory name (`chromium_headless_shell-1248`) to the unpacked archive.")},
)
