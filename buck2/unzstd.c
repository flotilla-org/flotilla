/* unzstd IN OUT: decompresses a zstd file. buck2/fetch-tools.sh builds it from
 * zstd's pinned source with the host's C compiler where no zstd is installed. */
#include <stdio.h>
#include <stdlib.h>
#include "zstd.h"

int main(int argc, char **argv) {
  if (argc != 3) {
    fprintf(stderr, "usage: unzstd IN OUT\n");
    return 2;
  }
  FILE *in = fopen(argv[1], "rb");
  FILE *out = fopen(argv[2], "wb");
  if (!in || !out) {
    perror("unzstd");
    return 1;
  }
  size_t in_size = ZSTD_DStreamInSize(), out_size = ZSTD_DStreamOutSize();
  void *in_buf = malloc(in_size), *out_buf = malloc(out_size);
  ZSTD_DCtx *dctx = ZSTD_createDCtx();
  if (!in_buf || !out_buf || !dctx) {
    fprintf(stderr, "unzstd: out of memory\n");
    return 1;
  }
  size_t read, last = 0;
  while ((read = fread(in_buf, 1, in_size, in)) > 0) {
    ZSTD_inBuffer input = {in_buf, read, 0};
    while (input.pos < input.size) {
      ZSTD_outBuffer output = {out_buf, out_size, 0};
      last = ZSTD_decompressStream(dctx, &output, &input);
      if (ZSTD_isError(last)) {
        fprintf(stderr, "unzstd: %s\n", ZSTD_getErrorName(last));
        return 1;
      }
      if (fwrite(out_buf, 1, output.pos, out) != output.pos) {
        perror("unzstd");
        return 1;
      }
    }
  }
  if (ferror(in) || last != 0) {
    fprintf(stderr, "unzstd: %s is truncated or unreadable\n", argv[1]);
    return 1;
  }
  if (fclose(out) != 0) {
    perror("unzstd");
    return 1;
  }
  return 0;
}
