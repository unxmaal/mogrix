/* Where MuPDF reads from: the descriptor that the player opened, and plain
   text made into chapters. */
#ifndef MOGRIX_SOURCES_H
#define MOGRIX_SOURCES_H

extern "C"
{
#include <mupdf/fitz.h>
}

/* A stream over `fd` that reads with pread, so that no offset is shared and
   the descriptor is never opened again. `*broken` is set for good when a read
   fails or the file ends too early, because MuPDF passes over some errors. */
fz_stream* openDescriptor(fz_context* ctx, int fd, int64_t size, bool* broken);

/* The text in `text` as the parts of an EPUB, for MuPDF's own EPUB reader,
   which lays out one chapter at a time. As one document, a long text would be
   laid out whole before its first page and be in memory whole. */
fz_archive* openText(fz_context* ctx, fz_buffer* text);

#endif
