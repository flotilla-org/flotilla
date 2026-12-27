// As much CBOR as a table's messages need.
export type Item = null | boolean | number | string | Item[] | { [key: string]: Item };

export function encode(item: Item): number[] {
  const head = (major: number, n: number): number[] => {
    if (n < 24) return [(major << 5) | n];
    if (n < 0x100) return [(major << 5) | 24, n];
    if (n < 0x10000) return [(major << 5) | 25, n >> 8, n & 0xff];
    return [(major << 5) | 26, n >>> 24, (n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff];
  };
  if (item === null) return [0xf6];
  if (typeof item === "boolean") return [item ? 0xf5 : 0xf4];
  if (typeof item === "number") return head(item < 0 ? 1 : 0, item < 0 ? -1 - item : item);
  if (typeof item === "string") {
    const bytes = new TextEncoder().encode(item);
    return [...head(3, bytes.length), ...bytes];
  }
  if (Array.isArray(item)) return [...head(4, item.length), ...item.flatMap(encode)];
  const entries = Object.entries(item);
  return [...head(5, entries.length), ...entries.flatMap(([key, value]) => [...encode(key), ...encode(value)])];
}

export function decode(bytes: Uint8Array): Item {
  let at = 0;
  const read = (): Item => {
    const first = bytes[at++];
    const [major, low] = [first >> 5, first & 31];
    if (major === 7) return low === 22 ? null : low === 21;
    let n = low;
    if (low >= 24) {
      n = 0;
      for (let left = 1 << (low - 24); left > 0; left--) n = n * 256 + bytes[at++];
    }
    if (major === 0) return n;
    if (major === 1) return -1 - n;
    if (major === 3) return new TextDecoder().decode(bytes.subarray(at, (at += n)));
    if (major === 4) return Array.from({ length: n }, read);
    if (major === 5) return Object.fromEntries(Array.from({ length: n }, () => [read() as string, read()]));
    throw new Error(`CBOR major type ${major}`);
  };
  return read();
}
