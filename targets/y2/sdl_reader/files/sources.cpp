/* Part of the mogrix port of SDL Reader; AGPL-3.0. See sources.h. */
#include "sources.h"

#include <algorithm>
#include <cerrno>
#include <cstdio>
#include <cstring>
#include <string>
#include <unistd.h>
#include <vector>

/* The descriptor. */

namespace
{
struct Descriptor
{
    int fd;
    int64_t size;
    bool* broken;
    unsigned char buffer[16384];
};

int nextBytes(fz_context* ctx, fz_stream* stream, size_t)
{
    Descriptor* from = static_cast<Descriptor*>(stream->state);
    ssize_t got;

    if (stream->pos >= from->size)
        return EOF;
    do
        got = pread(from->fd, from->buffer, sizeof(from->buffer), stream->pos);
    while (got < 0 && errno == EINTR);
    if (got <= 0)
    {
        *from->broken = true;
        fz_throw(ctx, FZ_ERROR_SYSTEM, "cannot read the book: %s",
                 got < 0 ? strerror(errno) : "it ends too early");
    }
    stream->rp = from->buffer;
    stream->wp = from->buffer + got;
    stream->pos += got;
    return *stream->rp++;
}

void seekBytes(fz_context* ctx, fz_stream* stream, int64_t offset, int whence)
{
    Descriptor* from = static_cast<Descriptor*>(stream->state);

    if (whence == SEEK_END)
        offset += from->size;
    if (offset < 0)
        fz_throw(ctx, FZ_ERROR_FORMAT, "a place before the start of the file");
    stream->pos = offset;
    stream->rp = stream->wp = from->buffer;
}

void dropDescriptor(fz_context* ctx, void* state)
{
    fz_free(ctx, state);
}
} // namespace

fz_stream* openDescriptor(fz_context* ctx, int fd, int64_t size, bool* broken)
{
    Descriptor* from =
        static_cast<Descriptor*>(fz_malloc(ctx, sizeof(Descriptor)));
    fz_stream* stream;

    from->fd = fd;
    from->size = size;
    from->broken = broken;
    stream = fz_new_stream(ctx, from, nextBytes, dropDescriptor);
    stream->seek = seekBytes;
    return stream;
}
