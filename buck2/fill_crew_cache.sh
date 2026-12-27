#!/usr/bin/env bash
# Inside the crew image (buck2/crew_image.py), with the tree at a vessel's path:
# build every target into the shared cache, then mark the salt as filled. For
# buck2.yml's crew cache job, which gives BUCK2_CACHE_AUTHORIZATION.
set -euo pipefail
. /etc/flotilla/prelude.d/40-rust.sh
buck2/fetch-tools.sh >&2
export PATH="$PWD/.tools/bin:$PATH"
server=(--address grpcs://b0.boxes.lab.flotilla.work:443 --authorization-env BUCK2_CACHE_AUTHORIZATION)
said="$(buck2/cache.sh crew "${server[@]}")"
echo "$said"
if [[ $said != *", reads and writes, "* ]]; then
  echo "::warning::$said" >&2
  exit 0
fi
status=0
buck2/cache_guard.py buck2 build //... --keep-going >&2 || status=$?
python3 buck2/timing.py --cache --since 0
# The guard drops the cache's config when it leaves the cache: nothing to mark then.
if [[ $status == 0 && -f $HOME/.buckconfig.d/flotilla-action-cache ]]; then buck2/cache.sh mark "${server[@]}"; fi
buck2 kill
exit "$status"
