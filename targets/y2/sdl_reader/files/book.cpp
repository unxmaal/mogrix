/* Part of the mogrix port of SDL Reader; AGPL-3.0. See book.h.

   MuPDF leaves a failed call with longjmp, which passes C++ destructors by.
   So each fz_try here is in a function that owns the objects it uses, and
   nothing with a destructor is made inside one. */
#include "book.h"

#include "sources.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <malloc.h>
#include <sys/stat.h>
#include <thread>

namespace
{
constexpr size_t kStore = 32u << 20;
/* What MuPDF may hold in all. A book that needs more gets a message, and does
   not take the player down with it. */
constexpr size_t kMemory = 160u << 20;
constexpr int64_t kLongestText = 32 << 20;
/* The most blank margin that is cut off a PDF's page, each side. */
constexpr float kTrim = 0.15f;
/* How much of the height of the screen a click moves a PDF. */
constexpr float kStep = 0.5f;

const char kLost[] = "This book can't be read any more.\n\n"
                     "Is the memory card still in the player? "
                     "Leave, and open the book again.";
const char kDamaged[] = "This book is damaged, or is not a kind of book "
                        "that Reader knows.";
const char kEmpty[] = "This book is empty.";
const char kLocked[] = "This book is locked with a password or a copy "
                       "protection, and can't be opened here.";
const char kLarge[] = "This book is too large for the player's memory.";
const char kBadPage[] = "This page is damaged and can't be shown.\n\n"
                        "The pages after it may be fine.";

size_t g_held = 0; /* by MuPDF; only its thread touches this */
bool g_full = false;

void* resize(void*, void* old, size_t size)
{
    const size_t before = old ? malloc_usable_size(old) : 0;
    if (size > before && g_held + size - before > kMemory)
    {
        g_full = true;
        return nullptr;
    }
    void* now = realloc(old, size);
    if (now)
        g_held += malloc_usable_size(now) - before;
    return now;
}

void* reserve(void* user, size_t size)
{
    return resize(user, nullptr, size);
}

void release(void*, void* old)
{
    g_held -= old ? malloc_usable_size(old) : 0;
    free(old);
}

const fz_alloc_context kAllocator = {nullptr, reserve, resize, release};

std::string ending(const std::string& name)
{
    const size_t dot = name.rfind('.');
    std::string end = dot == std::string::npos ? "" : name.substr(dot + 1);
    for (char& c : end)
        c = c >= 'A' && c <= 'Z' ? c + 32 : c;
    return end;
}

uint32_t sum(const Look& look, int width, int height)
{
    uint32_t hash = 2166136261u;
    const std::string all = look.css + '|' + std::to_string(look.size) + '|' +
                            std::to_string(width) + 'x' + std::to_string(height);
    for (unsigned char c : all)
        hash = (hash ^ c) * 16777619u;
    return hash;
}
} // namespace

struct Book::Work
{
    fz_context* ctx = nullptr;
    int fd = -1;
    int64_t size = 0;
    int width = 0, height = 0;
    std::string kind;
    bool broken = false;
    Look look;

    fz_document* doc = nullptr;
    bool flows = false; /* laid out for this screen, as a PDF is not */
    bool locked = false;
    int chapters = 0;
    std::vector<int> counts; /* pages of each chapter, or -1 */

    int chapter = 0, page = 0;
    int64_t mark = 0;
    float top = 0; /* in a PDF, pixels above the screen */

    /* The page now shown. As long as it is held, so is its chapter's layout,
       however much else is laid out to count its pages. */
    fz_page* held = nullptr;
    int heldChapter = -1, heldPage = -1;
    fz_rect box{};      /* what of a PDF's page is shown */
    float scale = 1;    /* and how large */
    float tall = 0;     /* and its height in pixels */

    bool isFatal() const;
    void open();
    void drop();
    void layOut();
    int count(int chapter);
    bool counted() const;
    void hold();
    void turn(int pages);
    void turnFlowing(int pages);
    void turnScrolling(int clicks);
    void go(double part);
    void find(const Place& place);
    void note();
    Progress progress() const;
    void draw(Picture& picture, bool wantStart);
};

/* In fz_catch: whether the whole book is lost, and not only this page. */
bool Book::Work::isFatal() const
{
    return broken || g_full || strstr(fz_caught_message(ctx), "encrypted");
}

void Book::Work::drop()
{
    fz_drop_page(ctx, held);
    held = nullptr;
    heldChapter = heldPage = -1;
    fz_drop_document(ctx, doc);
    doc = nullptr;
}

/* Opens the book, with the look's CSS. Throws. */
void Book::Work::open()
{
    fz_stream* stream = nullptr;
    fz_buffer* text = nullptr;
    fz_archive* parts = nullptr;
    const bool plain = kind == "txt" || kind == "text";

    drop();
    fz_empty_store(ctx);
    fz_set_user_css(ctx, look.css.c_str());
    fz_var(stream);
    fz_var(text);
    fz_var(parts);
    fz_try(ctx)
    {
        stream = openDescriptor(ctx, fd, size, &broken);
        if (plain)
        {
            text = fz_read_all(ctx, stream, static_cast<size_t>(size) + 1);
            parts = openText(ctx, text);
            fz_drop_buffer(ctx, text);
            text = nullptr;
            doc = fz_open_document_with_stream_and_dir(
                ctx, "application/epub+zip", nullptr, parts);
        }
        else
            doc = fz_open_document_with_stream(ctx, kind.c_str(), stream);
        locked = fz_needs_password(ctx, doc);
        if (locked)
            fz_throw(ctx, FZ_ERROR_UNSUPPORTED, "it needs a password");
        flows = fz_is_document_reflowable(ctx, doc);
    }
    fz_always(ctx)
    {
        fz_drop_archive(ctx, parts);
        fz_drop_buffer(ctx, text);
        fz_drop_stream(ctx, stream);
    }
    fz_catch(ctx)
        fz_rethrow(ctx);
    layOut();
}

void Book::Work::layOut()
{
    fz_drop_page(ctx, held);
    held = nullptr;
    heldChapter = heldPage = -1;
    if (flows)
        fz_layout_document(ctx, doc, width, height, look.size);
    chapters = fz_count_chapters(ctx, doc);
    counts.assign(std::max(chapters, 0), -1);
}

/* The pages of a chapter. One that is damaged has one page, which says so. */
int Book::Work::count(int number)
{
    if (counts[number] < 0)
    {
        int pages = 1;
        fz_var(pages);
        fz_try(ctx)
            pages = std::max(1, fz_count_chapter_pages(ctx, doc, number));
        fz_catch(ctx)
        {
            if (isFatal())
                fz_rethrow(ctx);
            fz_report_error(ctx);
        }
        counts[number] = pages;
    }
    return counts[number];
}

bool Book::Work::counted() const
{
    return std::find(counts.begin(), counts.end(), -1) == counts.end();
}

/* Loads the page at this place, and for a PDF finds how it is shown. */
void Book::Work::hold()
{
    fz_device* device = nullptr;
    fz_rect full, inked = fz_empty_rect;
    fz_page* loaded;

    if (held && heldChapter == chapter && heldPage == page)
        return;
    loaded = fz_load_chapter_page(ctx, doc, chapter, page);
    fz_drop_page(ctx, held);
    held = loaded;
    heldChapter = chapter;
    heldPage = page;
    if (flows)
        return;

    full = fz_bound_page(ctx, held);
    fz_var(device);
    fz_try(ctx)
    {
        device = fz_new_bbox_device(ctx, &inked);
        fz_run_page_contents(ctx, held, device, fz_identity, nullptr);
        fz_close_device(ctx, device);
    }
    fz_always(ctx)
        fz_drop_device(ctx, device);
    fz_catch(ctx)
    {
        if (isFatal())
            fz_rethrow(ctx);
        fz_report_error(ctx);
        inked = full;
    }
    if (fz_is_empty_rect(inked) || !fz_is_valid_rect(inked))
        inked = full;
    const float w = std::max(1.0f, full.x1 - full.x0);
    const float h = std::max(1.0f, full.y1 - full.y0);
    const float edge = w / 60;
    box.x0 = std::clamp(inked.x0 - edge, full.x0, full.x0 + w * kTrim);
    box.x1 = std::clamp(inked.x1 + edge, full.x1 - w * kTrim, full.x1);
    box.y0 = std::clamp(inked.y0 - edge, full.y0, full.y0 + h * kTrim);
    box.y1 = std::clamp(inked.y1 + edge, full.y1 - h * kTrim, full.y1);
    scale = width / (box.x1 - box.x0);
    tall = (box.y1 - box.y0) * scale;
}

void Book::Work::turnFlowing(int pages)
{
    page += pages;
    while (page >= count(chapter))
    {
        if (chapter + 1 == chapters)
        {
            page = count(chapter) - 1;
            break;
        }
        page -= count(chapter);
        ++chapter;
    }
    while (page < 0)
    {
        if (chapter == 0)
        {
            page = 0;
            break;
        }
        --chapter;
        page += count(chapter);
    }
}

void Book::Work::turnScrolling(int clicks)
{
    const float step = height * kStep;
    for (; clicks > 0; --clicks)
    {
        hold();
        const float last = std::max(0.0f, tall - height);
        if (top < last - 1)
            top = std::min(last, top + step);
        else if (page + 1 < count(0))
        {
            ++page;
            top = 0;
        }
        else
            break;
    }
    for (; clicks < 0; ++clicks)
    {
        hold();
        if (top > 1)
            top = std::max(0.0f, top - step);
        else if (page > 0)
        {
            --page;
            hold();
            top = std::max(0.0f, tall - height);
        }
        else
            break;
    }
}

void Book::Work::turn(int pages)
{
    if (flows)
        turnFlowing(pages);
    else
        turnScrolling(pages);
    note();
}

Progress Book::Work::progress() const
{
    Progress result;
    double known = 0, before = 0;
    int counted = 0;

    for (int pages : counts)
        if (pages >= 0)
        {
            known += pages;
            ++counted;
        }
    /* A chapter that is not counted yet is taken to be like the others. */
    const double usual = counted ? known / counted : 1;
    for (int i = 0; i < chapter; ++i)
        before += counts[i] >= 0 ? counts[i] : usual;
    const double all = known + usual * (chapters - counted);
    const double down = flows || tall <= 0 ? 0 : top / tall;
    result.part = all > 1 ? std::min(1.0, (before + page + down) / (all - 1)) : 1;
    if (counted == chapters)
    {
        result.page = static_cast<int>(before) + page;
        result.pages = static_cast<int>(known);
    }
    return result;
}

void Book::Work::go(double part)
{
    double known = 0;
    int counted = 0;

    count(chapter);
    for (int pages : counts)
        if (pages >= 0)
        {
            known += pages;
            ++counted;
        }
    const double usual = known / counted;
    const double all = known + usual * (chapters - counted);
    double left = std::round(std::clamp(part, 0.0, 1.0) * (all - 1));
    int to = 0;
    for (; to + 1 < chapters; ++to)
    {
        const double pages = counts[to] >= 0 ? counts[to] : usual;
        if (left < pages)
            break;
        left -= pages;
    }
    const double guessed = counts[to] >= 0 ? counts[to] : usual;
    chapter = to;
    page = std::clamp(static_cast<int>(left * count(to) / guessed + 0.001), 0,
                      count(to) - 1);
    top = 0;
    note();
}

/* Notes where this page starts. This is not done when only the look changes,
   so that trying out sizes does not move the place back bit by bit. */
void Book::Work::note()
{
    fz_try(ctx)
        mark = flows ? fz_make_bookmark(ctx, doc, fz_make_location(chapter, page))
                     : page;
    fz_catch(ctx)
    {
        if (isFatal())
            fz_rethrow(ctx);
        fz_report_error(ctx);
        mark = static_cast<int64_t>(chapter) << 32;
    }
}

void Book::Work::find(const Place& place)
{
    fz_location at = fz_make_location(0, 0);

    mark = std::max<int64_t>(0, place.mark);
    fz_var(at);
    if (flows)
    {
        fz_try(ctx)
            at = fz_lookup_bookmark(ctx, doc, mark);
        fz_catch(ctx)
        {
            if (isFatal())
                fz_rethrow(ctx);
            fz_report_error(ctx);
            at = fz_make_location(static_cast<int>(mark >> 32), 0);
        }
    }
    else
        at.page = static_cast<int>(std::min<int64_t>(mark, INT32_MAX));
    chapter = std::clamp(at.chapter, 0, chapters - 1);
    page = std::clamp(at.page, 0, count(chapter) - 1);
    top = 0;
    if (!flows && place.down > 0)
    {
        hold();
        top = std::clamp(static_cast<float>(place.down) * tall, 0.0f,
                         std::max(0.0f, tall - height));
    }
}

void Book::Work::draw(Picture& picture, bool wantStart)
{
    fz_pixmap* pixmap = nullptr;
    fz_device* device = nullptr;
    fz_buffer* text = nullptr;
    fz_stext_page* words = nullptr;
    const int paper = flows ? look.paper : 0xffffff;

    picture.width = width;
    picture.height = height;
    picture.rgba.resize(static_cast<size_t>(width) * height * 4);
    for (size_t i = 0; i < picture.rgba.size(); i += 4)
    {
        picture.rgba[i] = static_cast<uint8_t>(paper >> 16);
        picture.rgba[i + 1] = static_cast<uint8_t>(paper >> 8);
        picture.rgba[i + 2] = static_cast<uint8_t>(paper);
        picture.rgba[i + 3] = 255;
    }
    picture.chapter = chapter;
    picture.page = page;

    fz_var(pixmap);
    fz_var(device);
    fz_var(text);
    fz_var(words);
    fz_try(ctx)
    {
        fz_matrix matrix = fz_identity;
        hold();
        if (!flows)
        {
            const float gap = std::max(0.0f, (height - tall) / 2);
            top = std::clamp(top, 0.0f, std::max(0.0f, tall - height));
            matrix = fz_pre_translate(fz_make_matrix(scale, 0, 0, scale, 0, gap - top),
                                      -box.x0, -box.y0);
        }
        pixmap = fz_new_pixmap_with_data(ctx, fz_device_rgb(ctx), width, height,
                                         nullptr, 1, width * 4,
                                         picture.rgba.data());
        device = fz_new_draw_device(ctx, matrix, pixmap);
        fz_run_page(ctx, held, device, fz_identity, nullptr);
        fz_close_device(ctx, device);
        if (!flows && (look.paper != 0xffffff || look.ink != 0))
            fz_tint_pixmap(ctx, pixmap, look.ink, look.paper);
        if (wantStart)
        {
            const char* found;
            words = fz_new_stext_page_from_page(ctx, held, nullptr);
            text = fz_new_buffer_from_stext_page(ctx, words);
            found = fz_string_from_buffer(ctx, text);
            picture.start.assign(found, std::min<size_t>(strlen(found), 4000));
        }
    }
    fz_always(ctx)
    {
        fz_drop_buffer(ctx, text);
        fz_drop_stext_page(ctx, words);
        fz_drop_device(ctx, device);
        fz_drop_pixmap(ctx, pixmap);
    }
    fz_catch(ctx)
    {
        if (isFatal())
            fz_rethrow(ctx);
        fz_report_error(ctx);
        picture.trouble = kBadPage;
    }
}

Book::Book(int fd, std::string name, Place place, Look look, int width,
           int height, bool wantStart, std::function<void()> wake)
    : m_fd(fd), m_name(std::move(name)), m_width(width), m_height(height),
      m_wantStart(wantStart), m_wake(std::move(wake)), m_look(std::move(look)),
      m_place(std::move(place)), m_work(new Work)
{
    /* Never joined: the program ends with _exit, whatever goes on here. */
    std::thread(&Book::run, this).detach();
}

void Book::setLook(const Look& look)
{
    std::lock_guard<std::mutex> lock(m_lock);
    m_look = look;
    m_newLook = m_busy = true;
    m_wished.notify_one();
}

void Book::turn(int pages)
{
    std::lock_guard<std::mutex> lock(m_lock);
    m_turn += pages;
    m_busy = true;
    m_wished.notify_one();
}

void Book::go(double part)
{
    std::lock_guard<std::mutex> lock(m_lock);
    m_go = part;
    m_turn = 0;
    m_busy = true;
    m_wished.notify_one();
}

void Book::rest(bool resting)
{
    std::lock_guard<std::mutex> lock(m_lock);
    m_resting = resting;
    m_wished.notify_one();
}

Book::State Book::state()
{
    std::lock_guard<std::mutex> lock(m_lock);
    return m_state;
}

std::string Book::failure()
{
    std::lock_guard<std::mutex> lock(m_lock);
    return m_failure;
}

bool Book::busy()
{
    std::lock_guard<std::mutex> lock(m_lock);
    return m_busy && m_state != State::Failed;
}

Progress Book::progress()
{
    std::lock_guard<std::mutex> lock(m_lock);
    return m_progress;
}

std::unique_ptr<Picture> Book::take()
{
    std::lock_guard<std::mutex> lock(m_lock);
    return std::move(m_picture);
}

Place Book::place()
{
    std::lock_guard<std::mutex> lock(m_lock);
    return m_place;
}

void Book::fail(const std::string& why)
{
    {
        std::lock_guard<std::mutex> lock(m_lock);
        m_state = State::Failed;
        m_failure = why;
        m_picture.reset();
    }
    m_wake();
}

void Book::run()
{
    Work& work = *m_work;
    struct stat about;
    bool opened = false;

    if (fstat(m_fd, &about) != 0)
        return fail(kLost);
    if (about.st_size == 0)
        return fail(kEmpty);
    work.fd = m_fd;
    work.size = about.st_size;
    work.width = m_width;
    work.height = m_height;
    work.kind = ending(m_name);
    if (work.kind.compare(0, 3, "txt") == 0 && work.size > kLongestText)
        return fail(kLarge);
    work.ctx = fz_new_context(&kAllocator, nullptr, kStore);
    if (!work.ctx)
        return fail(kLarge);
    fz_context* ctx = work.ctx;
    /* A damaged book can cause thousands of warnings. */
    fz_set_warning_callback(ctx, nullptr, nullptr);
    fz_set_error_callback(ctx, nullptr, nullptr);

    for (;;)
    {
        Place place;
        Look look;
        bool newLook;
        int turn;
        double go;
        bool wished;
        {
            std::unique_lock<std::mutex> lock(m_lock);
            m_wished.wait(lock, [&] {
                return m_newLook || m_turn || m_go >= 0 ||
                       (opened && !m_resting && !work.counted());
            });
            newLook = m_newLook;
            turn = m_turn;
            go = m_go;
            wished = newLook || turn || go >= 0;
            m_newLook = false;
            m_turn = 0;
            m_go = -1;
            if (newLook)
                look = m_look;
            place = m_place;
        }

        std::unique_ptr<Picture> picture(wished ? new Picture : nullptr);
        fz_try(ctx)
        {
            if (newLook)
            {
                const bool sameCss = opened && look.css == work.look.css;
                work.look = look;
                if (!opened)
                {
                    fz_register_document_handlers(ctx);
                    work.look.installFonts(ctx);
                }
                if (sameCss)
                    work.layOut();
                else
                    work.open();
                if (work.chapters < 1)
                    fz_throw(ctx, FZ_ERROR_FORMAT, "it has no chapters");
                if (place.countedFor == sum(look, m_width, m_height) &&
                    place.pages.size() == work.counts.size())
                    work.counts = place.pages;
                work.find(place);
                opened = true;
            }
            if (go >= 0)
                work.go(go);
            if (turn)
                work.turn(turn);
            if (wished)
                work.draw(*picture, m_wantStart);
            else
                for (int i = 0; i < work.chapters; ++i)
                {
                    /* From here on, as those are the pages soon turned to. */
                    const int at = (work.chapter + i) % work.chapters;
                    if (work.counts[at] < 0)
                    {
                        work.count(at);
                        break;
                    }
                }
        }
        fz_catch(ctx)
        {
            const bool locked =
                work.locked || strstr(fz_caught_message(ctx), "encrypted");
            fz_ignore_error(ctx);
            return fail(work.broken ? kLost
                        : g_full    ? kLarge
                        : locked    ? kLocked
                                    : kDamaged);
        }
        if (work.broken) /* an error that MuPDF passed over */
            return fail(kLost);

        const bool counted = work.counted();
        {
            std::lock_guard<std::mutex> lock(m_lock);
            m_place.mark = work.mark;
            m_place.down = work.flows || work.tall <= 0 ? 0 : work.top / work.tall;
            if (counted)
            {
                m_place.countedFor = sum(work.look, m_width, m_height);
                m_place.pages = work.counts;
            }
            m_progress = work.progress();
            if (picture)
            {
                m_picture = std::move(picture);
                m_busy = m_newLook || m_turn || m_go >= 0;
            }
            m_state = State::Open;
        }
        if (wished || counted)
            m_wake();
    }
}
