// The user an image declares (its config's `User`), for vendors that do not
// state it, as the Rust host's kit/image_user.rs: read from the image's own
// config in its registry, and kept with the environment as a tag, so a later
// row states it without another read. A user that cannot be read is not known:
// nothing is recorded or reported, and nothing fails for it.
import {
  parseImageRef,
  Registry,
  type Fetch,
  type RegistryCredential,
} from "./oci.js";
import type { Types } from "./provider.js";

/** The tag an environment keeps its image's declared user under. */
export const IMAGE_USER = "drydock.image-user";
/** The tag's value for an image that declares no user; no user encodes to it. */
const NONE = "_";
/** The longest one read may hold up a prepare or a provision. */
const LIMIT_MS = 15_000;

/** The users images declare, each read from its registry once. */
export class ImageUsers {
  /** By pinned reference and platform: content that cannot change. */
  private known = new Map<string, string>();
  constructor(private fetcher: Fetch) {}

  /**
   * The user the image `reference` declares for `platform`, as it writes it,
   * empty when it declares none; undefined when its config cannot be read.
   * Only a prepare is given `pull`, the login to a private image's registry;
   * the provision after it finds what it read.
   */
  async read(
    reference: string,
    platform: Types["Platform"],
    pull?: RegistryCredential,
  ): Promise<string | undefined> {
    const key = JSON.stringify([reference, platform.os, platform.architecture]);
    const known = this.known.get(key);
    if (known !== undefined) return known;
    const signal = AbortSignal.timeout(LIMIT_MS);
    const fetcher: Fetch = (url, init) =>
      this.fetcher(url, { ...init, signal });
    try {
      const image = parseImageRef(reference);
      const registry = new Registry(image.registry, pull, fetcher);
      const manifest = await registry.platformManifest(image, platform);
      const bytes = await registry.config(image.repository, manifest);
      const user = declared(JSON.parse(bytes.toString("utf8")));
      this.known.set(key, user);
      return user;
    } catch {
      return undefined;
    }
  }
}

/** The `User` of an image config, empty when it has none. */
function declared(config: any): string {
  if (typeof config !== "object" || config === null || Array.isArray(config))
    throw new Error("the image config is not an object");
  const user = config.config?.User ?? "";
  if (typeof user !== "string")
    throw new Error("the image config's User is not text");
  return user;
}

/**
 * `user` as a tag value: letters, digits, `.` and `-` as they are, any other
 * byte as `_` and two hex digits. Undefined when it is not known, or takes
 * more than the vendor's `limit` bytes.
 */
export function imageUserTag(
  user: string | undefined,
  limit: number,
): string | undefined {
  if (user === undefined) return undefined;
  const encoded = [...Buffer.from(user)].map((byte) => {
    const character = String.fromCharCode(byte);
    return /[A-Za-z0-9.-]/.test(character)
      ? character
      : `_${byte.toString(16).padStart(2, "0")}`;
  });
  const value = encoded.join("") || NONE;
  return value.length <= limit ? value : undefined;
}

/** The user `imageUserTag` made `value` of; undefined for a value it never makes. */
export function taggedImageUser(value: string | undefined): string | undefined {
  if (value === undefined) return undefined;
  if (value === NONE) return "";
  const bytes = [...value.matchAll(/_([0-9a-f]{2})|([^_])/gs)].map((match) =>
    match[1] ? parseInt(match[1], 16) : match[2].charCodeAt(0),
  );
  const user = Buffer.from(bytes).toString("utf8");
  return user && imageUserTag(user, Infinity) === value ? user : undefined;
}
