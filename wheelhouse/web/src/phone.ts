// What a phone's page needs that a style sheet can't say.

/// The page shows one thing at a time. `style.css` says the same.
export const narrow = matchMedia("(max-width: 700px)");

/// Keeps `root` in the part of the screen an on-screen keyboard leaves, where
/// the browser lays the page out behind it (iOS).
export function fitted(root: HTMLElement) {
  const seen = window.visualViewport;
  if (!seen) return;
  const fit = () => {
    // Zoomed in, the reader looks at a part of the page as it is.
    if (Math.abs(seen.scale - 1) > 0.01) return;
    root.style.setProperty("--seen", `${seen.height}px`);
    root.style.setProperty("--seen-top", `${seen.offsetTop}px`);
  };
  seen.addEventListener("resize", fit);
  seen.addEventListener("scroll", fit);
  fit();
}
