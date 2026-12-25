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
/** The tag's value for an image that declares no user. */
const NONE = "_";

/** The users images declare, each read from its registry once. */
export class ImageUsers {
  /** By pinned reference and platform: content that cannot change. */
  private known = new Map<string, string>();
  constructor(private fetcher: Fetch) {}

  /**
   * The user the image `reference` declares for `platform`, as it writes it,
   * empty when it declares none; undefined when its config cannot be read.
   * Read at prepare, which alone is given `pull`, the login to a private
   * image's registry; the prepared form carries it to the provision.
   */
  async read(
    reference: string,
    platform: Types["Platform"],
    pull?: RegistryCredential,
  ): Promise<string | undefined> {
    const key = JSON.stringify([reference, platform.os, platform.architecture]);
    const known = this.known.get(key);
    if (known !== undefined) return known;
    try {
      const image = parseImageRef(reference);
      const registry = new Registry(image.registry, pull, this.fetcher);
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
 * `user` as a tag value, as it is. Undefined when it is not known, takes more
 * than the vendor's `limit` bytes, or would read back as "declares none".
 */
export function imageUserTag(
  user: string | undefined,
  limit: number,
): string | undefined {
  if (user === undefined || user === NONE) return undefined;
  const value = user || NONE;
  return Buffer.byteLength(value) <= limit ? value : undefined;
}

/** The user `imageUserTag` made `value` of. */
export function taggedImageUser(value: string | undefined): string | undefined {
  return value === NONE ? "" : value;
}
