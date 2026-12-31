// What a daemon sent to show a real session (../recordings/record.sh).

const files = import.meta.glob<string>("../recordings/*.bin.gz", { query: "?url", import: "default", eager: true });

/** One of the daemon's packet frames, and when it came, in milliseconds. */
export interface Chunk {
  at: number;
  bytes: Uint8Array;
}

export const names = Object.keys(files).map((path) => path.replace(/^.*\/(.*)\.bin\.gz$/, "$1"));

export async function load(name: string): Promise<Chunk[]> {
  const response = await fetch(files[`../recordings/${name}.bin.gz`]!);
  let bytes = new Uint8Array(await response.arrayBuffer());
  // Some servers have the browser unpack it.
  if (bytes[0] === 0x1f && bytes[1] === 0x8b) {
    const unpacked = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip"));
    bytes = new Uint8Array(await new Response(unpacked).arrayBuffer());
  }
  const view = new DataView(bytes.buffer);
  const chunks: Chunk[] = [];
  for (let at = 0; at < bytes.length; ) {
    const end = at + 8 + view.getUint32(at + 4, true);
    chunks.push({ at: view.getUint32(at, true), bytes: bytes.subarray(at + 8, end) });
    at = end;
  }
  return chunks;
}
