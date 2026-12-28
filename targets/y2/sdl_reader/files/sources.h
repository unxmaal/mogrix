/* Where MuPDF reads from: the descriptor that the player opened. */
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

#endif
