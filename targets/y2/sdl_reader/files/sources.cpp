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

/* Plain text. */

namespace
{
/* A new chapter begins at a heading after this much text, and at any
   paragraph after that much. A chapter begins on a new page. */
constexpr size_t kChapterAtHeading = 24 * 1024;
constexpr size_t kChapterAnywhere = 96 * 1024;
constexpr size_t kHeadingLength = 60;

void addRune(std::string& out, unsigned rune)
{
    char bytes[8];
    out.append(bytes, fz_runetochar(bytes, static_cast<int>(rune)));
}

bool isUtf8(const std::string& in)
{
    for (size_t i = 0; i < in.size();)
    {
        const unsigned char c = in[i];
        const size_t more = c < 0x80 ? 0 : (c & 0xe0) == 0xc0 ? 1
            : (c & 0xf0) == 0xe0 ? 2 : (c & 0xf8) == 0xf0 ? 3 : 9;
        if (more == 9)
            return false;
        for (size_t k = 1; k <= more; ++k)
            /* The end of a file that was cut short may be cut in a letter. */
            if (i + k < in.size() && (in[i + k] & 0xc0) != 0x80)
                return false;
        i += more + 1;
    }
    return true;
}

/* From one of the two most common encodings of one byte a letter: Windows'
   Cyrillic if most letters are high bytes, and else its Western one. */
std::string fromWindows(const std::string& in)
{
    static const unsigned short high[32] = {
        0x20ac, 0xfffd, 0x201a, 0x0192, 0x201e, 0x2026, 0x2020, 0x2021,
        0x02c6, 0x2030, 0x0160, 0x2039, 0x0152, 0xfffd, 0x017d, 0xfffd,
        0xfffd, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014,
        0x02dc, 0x2122, 0x0161, 0x203a, 0x0153, 0xfffd, 0x017e, 0x0178};
    static const unsigned short cyrillic[][2] = {
        {0xa5, 0x490}, {0xa8, 0x401}, {0xaa, 0x404}, {0xaf, 0x407},
        {0xb2, 0x406}, {0xb3, 0x456}, {0xb4, 0x491}, {0xb8, 0x451},
        {0xb9, 0x2116}, {0xba, 0x454}, {0xbf, 0x457}, {0xa1, 0x40e},
        {0xa2, 0x45e}};
    size_t letters = 0, highLetters = 0;
    std::string out;

    for (unsigned char c : in)
    {
        letters += (c | 0x20) >= 'a' && (c | 0x20) <= 'z';
        highLetters += c >= 0xc0;
    }
    const bool isCyrillic = highLetters > letters;
    out.reserve(in.size() * 2);
    for (unsigned char c : in)
    {
        unsigned rune = c >= 0x80 && c < 0xa0 ? high[c - 0x80] : c;
        if (isCyrillic && c >= 0xc0)
            rune = 0x410 + (c - 0xc0);
        else if (isCyrillic && c >= 0xa0)
            for (const auto& pair : cyrillic)
                if (pair[0] == c)
                    rune = pair[1];
        addRune(out, rune);
    }
    return out;
}

std::string fromUtf16(const std::string& in, bool bigEndian)
{
    std::string out;
    auto unit = [&](size_t i) -> unsigned
    {
        const unsigned char a = in[i], b = in[i + 1];
        return bigEndian ? a << 8 | b : b << 8 | a;
    };
    for (size_t i = 2; i + 1 < in.size(); i += 2)
    {
        unsigned rune = unit(i);
        if (rune >= 0xd800 && rune < 0xdc00 && i + 3 < in.size())
        {
            const unsigned low = unit(i + 2);
            if (low >= 0xdc00 && low < 0xe000)
            {
                rune = 0x10000 + ((rune - 0xd800) << 10) + (low - 0xdc00);
                i += 2;
            }
        }
        addRune(out, rune >= 0xd800 && rune < 0xe000 ? 0xfffd : rune);
    }
    return out;
}

std::string toUtf8(std::string in)
{
    if (in.compare(0, 3, "\xef\xbb\xbf") == 0)
        in.erase(0, 3);
    else if (in.compare(0, 2, "\xff\xfe") == 0)
        return fromUtf16(in, false);
    else if (in.compare(0, 2, "\xfe\xff") == 0)
        return fromUtf16(in, true);
    return isUtf8(in) ? in : fromWindows(in);
}

size_t runes(const std::string& text)
{
    return std::count_if(text.begin(), text.end(),
                         [](char c) { return (c & 0xc0) != 0x80; });
}

/* The text's lines, without what is blank at their ends. */
std::vector<std::string> toLines(const std::string& text)
{
    std::vector<std::string> lines(1);
    for (size_t i = 0; i < text.size(); ++i)
    {
        const unsigned char c = text[i];
        if (c == '\n' || c == '\r' || c == '\f')
        {
            if (c == '\r' && i + 1 < text.size() && text[i + 1] == '\n')
                ++i;
            lines.emplace_back();
        }
        else
            lines.back() += c == '\t' || c >= 0x20 ? static_cast<char>(c) : ' ';
    }
    for (std::string& line : lines)
        line.erase(line.find_last_not_of(" \t") + 1);
    return lines;
}

/* The width at which the text's lines were broken, or 0 if each line is a
   paragraph of its own. */
size_t wrapWidth(const std::vector<std::string>& lines)
{
    std::vector<size_t> lengths;
    for (const std::string& line : lines)
        if (!line.empty())
            lengths.push_back(runes(line));
    if (lengths.empty())
        return 0;
    std::sort(lengths.begin(), lengths.end());
    const size_t most = lengths[lengths.size() * 49 / 50];
    return most >= 40 && most <= 100 ? most : 0;
}

/* Whether a line was ended only because the next word did not fit. */
bool wasWrapped(const std::string& line, const std::string& next, size_t width)
{
    if (!width || next.empty() || next[0] == ' ' || next[0] == '\t')
        return false;
    return runes(line) + 1 + runes(next.substr(0, next.find(' '))) + 3 > width;
}

void addEscaped(std::string& out, const std::string& line)
{
    for (char c : line)
    {
        if (c == '&')
            out += "&amp;";
        else if (c == '<')
            out += "&lt;";
        else if (c == '>')
            out += "&gt;";
        else
            out += c;
    }
}

std::vector<std::string> toChapters(const std::string& text)
{
    const std::vector<std::string> lines = toLines(text);
    const size_t width = wrapWidth(lines);
    std::vector<std::string> chapters;
    size_t blank = 0;

    for (size_t i = 0; i < lines.size();)
    {
        if (lines[i].empty())
        {
            ++blank;
            ++i;
            continue;
        }
        size_t end = i + 1;
        /* With no blank lines between them, long lines are paragraphs. */
        while (end < lines.size() && !lines[end].empty() && width)
            ++end;
        const bool heading = blank >= 2 && end - i <= 2 &&
                             runes(lines[i]) <= kHeadingLength;
        const size_t length = chapters.empty() ? 0 : chapters.back().size();
        if (chapters.empty() || length > kChapterAnywhere ||
            (heading && length > kChapterAtHeading))
            chapters.emplace_back();
        std::string& out = chapters.back();
        out += heading ? "<h3>" : "<p>";
        for (; i < end; ++i)
        {
            addEscaped(out, lines[i].substr(lines[i].find_first_not_of(" \t")));
            if (i + 1 < end)
                out += wasWrapped(lines[i], lines[i + 1], width) ? " " : "<br/>";
        }
        out += heading ? "</h3>\n" : "</p>\n";
        blank = 0;
    }
    return chapters;
}

struct Text
{
    fz_archive super;
    std::vector<std::string>* names;
    std::vector<std::string>* parts;
};

int countParts(fz_context*, fz_archive* archive)
{
    return static_cast<int>(reinterpret_cast<Text*>(archive)->names->size());
}

const char* listPart(fz_context*, fz_archive* archive, int number)
{
    return (*reinterpret_cast<Text*>(archive)->names)[number].c_str();
}

const std::string* findPart(fz_archive* archive, const char* name)
{
    const Text* text = reinterpret_cast<Text*>(archive);
    for (size_t i = 0; i < text->names->size(); ++i)
        if ((*text->names)[i] == name)
            return &(*text->parts)[i];
    return nullptr;
}

int hasPart(fz_context*, fz_archive* archive, const char* name)
{
    return findPart(archive, name) != nullptr;
}

fz_buffer* readPart(fz_context* ctx, fz_archive* archive, const char* name)
{
    const std::string* part = findPart(archive, name);
    if (!part)
        return nullptr;
    return fz_new_buffer_from_copied_data(
        ctx, reinterpret_cast<const unsigned char*>(part->data()), part->size());
}

fz_stream* openPart(fz_context* ctx, fz_archive* archive, const char* name)
{
    fz_buffer* buffer = readPart(ctx, archive, name);
    fz_stream* stream = nullptr;
    if (!buffer)
        return nullptr;
    fz_var(stream);
    fz_try(ctx)
        stream = fz_open_buffer(ctx, buffer);
    fz_always(ctx)
        fz_drop_buffer(ctx, buffer);
    fz_catch(ctx)
        fz_rethrow(ctx);
    return stream;
}

void dropText(fz_context*, fz_archive* archive)
{
    delete reinterpret_cast<Text*>(archive)->names;
    delete reinterpret_cast<Text*>(archive)->parts;
}
} // namespace

fz_archive* openText(fz_context* ctx, fz_buffer* buffer)
{
    unsigned char* data;
    const size_t size = fz_buffer_storage(ctx, buffer, &data);
    Text* text = fz_new_derived_archive(ctx, nullptr, Text);
    std::string items, spine;

    text->super.format = "text";
    text->super.count_entries = countParts;
    text->super.list_entry = listPart;
    text->super.has_entry = hasPart;
    text->super.read_entry = readPart;
    text->super.open_entry = openPart;
    text->super.drop_archive = dropText;
    text->names = new std::vector<std::string>{"META-INF/container.xml", "book.opf"};
    text->parts = new std::vector<std::string>(2);
    {
        std::string raw(reinterpret_cast<const char*>(data), size);
        for (std::string& chapter : toChapters(toUtf8(std::move(raw))))
        {
            const std::string number = std::to_string(text->names->size() - 1);
            items += "<item id=\"c" + number + "\" href=\"" + number +
                     ".xhtml\" media-type=\"application/xhtml+xml\"/>";
            spine += "<itemref idref=\"c" + number + "\"/>";
            text->names->push_back(number + ".xhtml");
            text->parts->push_back(
                "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title/></head>"
                "<body>" + chapter + "</body></html>");
            chapter.clear();
        }
    }
    (*text->parts)[0] =
        "<container version=\"1.0\"><rootfiles><rootfile full-path=\"book.opf\"/>"
        "</rootfiles></container>";
    (*text->parts)[1] = "<package version=\"2.0\"><manifest>" + items +
                        "</manifest><spine>" + spine + "</spine></package>";
    return &text->super;
}
