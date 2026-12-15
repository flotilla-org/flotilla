// Time zones an `interval` bucket names, resolved through `Intl`: the
// sources hand `intlZone` to wasm, which asks it for each name beside the
// built-in `UTC` and fixed offsets.

const PARTS: Intl.DateTimeFormatOptions = {
  hourCycle: "h23",
  year: "numeric",
  month: "numeric",
  day: "numeric",
  hour: "numeric",
  minute: "numeric",
  second: "numeric",
};

/**
 * The zone `name` names (an IANA name such as `Europe/Paris`), as a function
 * from ms since the Unix epoch to seconds east of UTC there; `undefined` if
 * `Intl` does not know it.
 */
export function intlZone(name: string): ((ms: number) => number) | undefined {
  let format: Intl.DateTimeFormat;
  try {
    format = new Intl.DateTimeFormat("en-US", { ...PARTS, timeZone: name });
  } catch {
    return undefined;
  }
  return (ms) => {
    const part: Record<string, number> = {};
    for (const p of format.formatToParts(new Date(ms))) part[p.type] = Number(p.value);
    const local = Date.UTC(part.year!, part.month! - 1, part.day!, part.hour!, part.minute!, part.second!);
    return Math.round((local - Math.floor(ms / 1000) * 1000) / 1000);
  };
}
