// Writes stb-reference.txt: what stb_image v2.29, configured as Wheelhouse's
// native build configured it, decoded from each PNG in the corpus. stb left
// the tree with wh_image_decode (#5114); tests/image.rs holds the Rust
// decoder to this record. To rerun, fetch stb_image.h v2.29 and, from
// wheelhouse/:
//   cc -O1 -I<dir holding stb_image.h> crates/wheelhouse-ffi/tests/image/stb_reference.c -lm -o stb_reference
//   ./stb_reference $(cat crates/wheelhouse-ffi/tests/image/corpus.txt) > crates/wheelhouse-ffi/tests/image/stb-reference.txt
#define STB_IMAGE_IMPLEMENTATION
#define STBI_ONLY_PNG
#define STBI_ONLY_BMP
#include "stb_image.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static uint64_t fnv1a(uint64_t h, const unsigned char *p, size_t n)
{
  for(size_t i = 0; i < n; i++) { h ^= p[i]; h *= 0x100000001b3ull; }
  return h;
}

static void decode(const char *name, size_t offset, const unsigned char *p, size_t n)
{
  int w = 0, h = 0, comp = 0;
  unsigned char *rgba = stbi_load_from_memory(p, (int)n, &w, &h, &comp, 4);
  if(offset == (size_t)-1) { printf("%s", name); } else { printf("%s#%zu", name, offset); }
  if(rgba == 0) { printf(" refused\n"); return; }
  printf(" %dx%d %016llx\n", w, h, (unsigned long long)fnv1a(0xcbf29ce484222325ull, rgba, (size_t)w*(size_t)h*4));
  stbi_image_free(rgba);
}

static uint32_t be32(const unsigned char *p) { return ((uint32_t)p[0]<<24)|((uint32_t)p[1]<<16)|((uint32_t)p[2]<<8)|p[3]; }

// Must find the same streams as embedded_pngs in tests/image.rs.
static void scan(const char *name, const unsigned char *d, size_t n)
{
  static const unsigned char sig[8] = {0x89,'P','N','G','\r','\n',0x1a,'\n'};
  for(size_t at = 0; at + 8 <= n; at++)
  {
    if(memcmp(d+at, sig, 8) != 0) { continue; }
    size_t pos = at + 8;
    for(;;)
    {
      if(pos + 12 > n) { pos = 0; break; }
      uint32_t len = be32(d+pos);
      int iend = memcmp(d+pos+4, "IEND", 4) == 0;
      if((uint64_t)len + 12 > n - pos) { pos = 0; break; }
      pos += 12 + (size_t)len;
      if(iend) { break; }
    }
    if(pos != 0) { decode(name, at, d+at, pos-at); at = pos - 1; }
  }
}

int main(int argc, char **argv)
{
  for(int i = 1; i < argc; i++)
  {
    FILE *f = fopen(argv[i], "rb");
    if(f == 0) { fprintf(stderr, "cannot open %s\n", argv[i]); return 1; }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    unsigned char *d = malloc((size_t)n);
    if(fread(d, 1, (size_t)n, f) != (size_t)n) { return 1; }
    fclose(f);
    size_t len = strlen(argv[i]);
    if(len > 4 && strcmp(argv[i]+len-4, ".png") == 0) { decode(argv[i], (size_t)-1, d, (size_t)n); }
    else { scan(argv[i], d, (size_t)n); }
    free(d);
  }
  return 0;
}
