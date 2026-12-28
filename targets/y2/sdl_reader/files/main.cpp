/* The reader's window, on a 480x360 screen with a wheel and two buttons.
   Part of the mogrix port of SDL Reader; AGPL-3.0.

   The player gives the book as an open descriptor, MOGRIX_DOCUMENT_FD, and
   its name, MOGRIX_DOCUMENT_NAME. The wheel comes as the keys Up and Down,
   Select as Return and Back as Escape.

   This thread draws and listens. It sleeps until there is something to do and
   never waits for the book (see book.h), so that it can always be told to
   close. It then has two seconds. */
#include "book.h"
#include "gui_manager.h"
#include "look.h"
#include "options_manager.h"
#include "store.h"

#include <SDL.h>
#include <SDL_ttf.h>
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <memory>
#include <string>
#include <sys/stat.h>
#include <unistd.h>

namespace
{
constexpr int kWidth = 480, kHeight = 360;
constexpr int kFooter = 24;             /* under the page: how far one has read */
constexpr int kSquares = 38;            /* in it */
constexpr int kTag = 18;                /* the height of the page number there */
constexpr Uint32 kTagMs = 1500;         /* and how long it is seen after a turn */
constexpr int kEdge = 16;               /* beside the text */
constexpr int kMessage = 408;           /* the width of one */
constexpr Uint32 kHoldMs = 500;         /* Select, for the settings */
constexpr Uint32 kSaveMs = 1500;        /* after the last turned page */
constexpr Uint32 kSlowMs = 400;         /* before it says that it is opening */

/* Paper and ink, and a square for a part that is not read yet. */
struct Theme
{
    int paper, ink, unread;
};

/* The colours that OptionsManager::generateCSS gives to text. */
Theme themeOf(ReadingStyle style)
{
    switch (style)
    {
    case ReadingStyle::PaperTexture:
        return {0xfaf8f3, 0x2c2c2c, 0xd5cfc0};
    case ReadingStyle::DarkMode:
        return {0x1e1e1e, 0xd4d4d4, 0x4a4a4a};
    default:
        return {look::kBack, look::kBone, look::kLine};
    }
}

SDL_Color colour(int rgb)
{
    return {static_cast<Uint8>(rgb >> 16), static_cast<Uint8>(rgb >> 8),
            static_cast<Uint8>(rgb), 255};
}

class Reader
{
public:
    bool start();
    [[noreturn]] void run();

private:
    void openDocument();
    Look look();
    void handle(const SDL_Event& event);
    void key(SDL_Keycode code, bool down);
    void openSettings();
    void applyConfig(FontConfig config);
    bool reading();
    void turn(int pages);
    void save();
    [[noreturn]] void leave();
    int nextTime();
    void tell(const Picture& picture);

    void draw();
    void drawFooter(const Theme& theme);
    void drawMessage(const std::string& title, const std::string& text);
    void fill(int x, int y, int w, int h, int rgb);
    int drawText(TTF_Font* font, const std::string& text, int ink, int x, int y);
    bool hasLetters(const std::string& text);
    std::string fit(TTF_Font* font, const std::string& text, int room);

    SDL_Window* m_window = nullptr;
    SDL_Renderer* m_renderer = nullptr;
    SDL_Texture* m_page = nullptr;
    TTF_Font* m_small = nullptr; /* bold, for the page number */
    TTF_Font* m_large = nullptr; /* bold, for the title of a message */
    TTF_Font* m_text = nullptr;
    Uint32 m_news = 0; /* the type of the event that the book sends */

    OptionsManager m_options;
    FontConfig m_config;
    GuiManager m_gui;

    std::string m_name, m_title;
    int64_t m_size = 0;
    Book* m_book = nullptr; /* never destroyed: its thread uses it */
    bool m_shown = false;         /* there is a page in m_page */
    std::string m_trouble;
    bool m_tell = false;

    bool m_visible = true, m_dirty = true;
    bool m_held = false; /* Select is down and has done nothing yet */
    Uint32 m_heldSince = 0;
    bool m_unsaved = false;
    Uint32 m_turnedAt = 0;
    Uint32 m_startedAt = 0;
    bool m_tagged = false; /* the page number is seen */
    Uint32 m_taggedAt = 0;
};

bool Reader::start()
{
    const char* appDir = getenv("MOGRIX_APP_DIR");
    const std::string folder = appDir ? appDir : ".";

    m_tell = getenv("READER_TELL") != nullptr;
    if (SDL_Init(SDL_INIT_VIDEO) != 0 || TTF_Init() != 0)
        return false;
    m_window = SDL_CreateWindow("Reader", SDL_WINDOWPOS_UNDEFINED,
                                SDL_WINDOWPOS_UNDEFINED, kWidth, kHeight, 0);
    m_renderer = m_window ? SDL_CreateRenderer(m_window, -1, 0) : nullptr;
    if (!m_renderer)
        return false;
    m_page = SDL_CreateTexture(m_renderer, SDL_PIXELFORMAT_ABGR8888,
                               SDL_TEXTUREACCESS_STREAMING, kWidth, kHeight - kFooter);
    m_small = TTF_OpenFont((folder + look::kBold).c_str(), 14);
    m_large = TTF_OpenFont((folder + look::kBold).c_str(), 26);
    m_text = TTF_OpenFont((folder + look::kMedium).c_str(), 19);
    if (!m_page || !m_small || !m_large || !m_text)
        return false;
    m_startedAt = SDL_GetTicks();

    m_news = SDL_RegisterEvents(1);
    m_config = m_options.loadConfig();
    if (!m_options.findFontByName(m_config.fontName))
        m_config.fontName = FontConfig().fontName;
    m_config.fontPath = m_options.getFontPathByName(m_config.fontName);
    if (!m_gui.initialize(m_window, m_renderer))
        return false;
    m_gui.setCurrentFontConfig(m_config);
    m_gui.setFontApplyCallback([this](const FontConfig& config) { applyConfig(config); });
    m_gui.setPageJumpCallback([this](int percent) {
        m_gui.closeFontMenu();
        m_book->go(percent / 100.0);
        m_unsaved = true;
        m_turnedAt = SDL_GetTicks();
    });
    openDocument();
    return true;
}

void Reader::openDocument()
{
    const char* number = getenv("MOGRIX_DOCUMENT_FD");
    const char* name = getenv("MOGRIX_DOCUMENT_NAME");
    struct stat about;

    if (!number || !*number)
        return;
    const int fd = atoi(number);
    m_name = name ? name : "";
    m_title = m_name.substr(0, m_name.rfind('.'));
    if (fstat(fd, &about) == 0)
        m_size = about.st_size;
    const Uint32 news = m_news;
    m_book = new Book(fd, m_name, loadPlace(m_name, m_size), look(), kWidth,
                          kHeight - kFooter, m_tell, [news] {
                              SDL_Event event{};
                              event.type = news;
                              SDL_PushEvent(&event);
                          });
}

/* The original's CSS, and after it what it lacks: margins and lines for a small
   screen, headings larger than text, and small raised letters. */
Look Reader::look()
{
    const Theme theme = themeOf(m_config.readingStyle);
    Look look;
    char extra[900];
    /* The titles in a book are black on orange, as in our other apps. The other
       colors give them the same room, so that a new color moves no text. */
    static const char kTitles[] =
        "h1, h2 { background-color: #ff6a1a !important; }\n"
        "h1, h2, h1 *, h2 * { color: #0e0c09 !important; }\n";
    auto size = [this](double factor) { return static_cast<int>(m_config.fontSize * factor + 0.5); };

    snprintf(extra, sizeof(extra),
             "\n@page { margin: 8pt %dpt 0pt %dpt !important; }\n"
             "body { margin: 0 !important; padding: 0 !important; }\n"
             "* { line-height: 1.25 !important; }\n"
             "h1 { font-size: %dpt !important; line-height: 1.2 !important; }\n"
             "h2 { font-size: %dpt !important; line-height: 1.2 !important; }\n"
             "h3 { font-size: %dpt !important; line-height: 1.2 !important; }\n"
             "h1, h2 { padding: 2pt 8pt !important; }\n"
             "%s"
             "sup, sub { font-size: %dpt !important; line-height: 1 !important; }\n",
             kEdge, kEdge, size(1.5), size(1.3), size(1.15),
             m_config.readingStyle == ReadingStyle::Cassette ? kTitles : "", size(0.7));
    look.css = m_options.generateCSS(m_config) + extra;
    look.size = m_config.fontSize;
    look.paper = theme.paper;
    look.ink = theme.ink;
    look.installFonts = [this](void* context) { m_options.installFontLoader(context); };
    return look;
}

bool Reader::reading()
{
    return m_book && m_book->state() == Book::State::Open;
}

void Reader::applyConfig(FontConfig config)
{
    if (!m_options.findFontByName(config.fontName))
        config.fontName = "Document Default";
    config.fontPath = m_options.getFontPathByName(config.fontName);
    m_config = config;
    m_gui.setCurrentFontConfig(config);
    if (!m_options.saveConfig(config))
        SDL_Log("the settings can't be saved");
    m_book->setLook(look());
}

void Reader::openSettings()
{
    const Progress progress = m_book->progress();
    m_gui.toggleFontMenu();
    m_gui.setPosition(static_cast<int>(progress.part * 100 + 0.5),
                      std::max(0, progress.pages));
    m_dirty = true;
}

void Reader::turn(int pages)
{
    m_book->turn(pages);
    m_unsaved = true;
    m_turnedAt = SDL_GetTicks();
}

void Reader::save()
{
    m_unsaved = false;
    /* Also of a book that failed: it is the last page that was shown. */
    if (m_shown)
        savePlace(m_name, m_size, m_book->place());
}

/* Ends without waiting for the book's thread, which may be anywhere. */
void Reader::leave()
{
    save();
    finishWriting();
    fflush(nullptr);
    _exit(0);
}

void Reader::key(SDL_Keycode code, bool down)
{
    if (m_gui.isFontMenuOpen())
        return;
    if (code == SDLK_RETURN)
    {
        if (!down && m_held && reading())
        {
            if (SDL_GetTicks() - m_heldSince < kHoldMs)
                turn(1);
            else
                openSettings();
        }
        m_held = down;
        m_heldSince = SDL_GetTicks();
    }
    else if (!down)
        return;
    else if (code == SDLK_ESCAPE)
        leave();
    else if ((code == SDLK_DOWN || code == SDLK_UP) && reading())
        turn(code == SDLK_DOWN ? 1 : -1);
}

void Reader::handle(const SDL_Event& event)
{
    if (event.type == SDL_QUIT)
        leave();
    else if (event.type == SDL_WINDOWEVENT)
    {
        const bool hidden = event.window.event == SDL_WINDOWEVENT_HIDDEN;
        if (!hidden && event.window.event != SDL_WINDOWEVENT_SHOWN)
            return;
        m_visible = !hidden;
        m_held = false;
        m_dirty = true;
        if (m_book)
            m_book->rest(hidden);
        if (hidden && m_unsaved)
            save();
    }
    else if (event.type == m_news)
    {
        const std::unique_ptr<Picture> picture = m_book->take();
        const Progress progress = m_book->progress();
        if (picture)
        {
            SDL_UpdateTexture(m_page, nullptr, picture->rgba.data(), picture->width * 4);
            m_shown = true;
            m_trouble = picture->trouble;
            if (m_turnedAt)
            {
                m_tagged = true;
                m_taggedAt = SDL_GetTicks();
            }
        }
        m_dirty = true;
        if (m_gui.isFontMenuOpen())
        {
            if (m_book->state() == Book::State::Failed)
                m_gui.closeFontMenu();
            m_gui.setPosition(static_cast<int>(progress.part * 100 + 0.5),
                              std::max(0, progress.pages));
        }
        if (progress.pages >= 0 && !m_book->busy())
            m_unsaved = true; /* the counted pages are worth keeping */
        if (picture && m_tell)
            tell(*picture);
    }
    else if ((event.type == SDL_KEYDOWN || event.type == SDL_KEYUP) && !event.key.repeat)
    {
        if (m_gui.isFontMenuOpen())
        {
            m_gui.handleEvent(event);
            m_dirty = true;
        }
        else
            key(event.key.keysym.sym, event.type == SDL_KEYDOWN);
    }
}

/* For the tests: what is on the screen, a line for each page drawn. */
void Reader::tell(const Picture& picture)
{
    const Progress progress = m_book->progress();
    std::string start = picture.start;
    for (char& c : start)
        c = c == '\n' ? ' ' : c;
    printf("page %d.%d of %d, %.4f: %s\n", picture.chapter, picture.page,
           progress.pages, progress.part, start.c_str());
    fflush(stdout);
}

void Reader::fill(int x, int y, int w, int h, int rgb)
{
    const SDL_Color ink = colour(rgb);
    const SDL_Rect at = {x, y, w, h};
    SDL_SetRenderDrawColor(m_renderer, ink.r, ink.g, ink.b, 255);
    SDL_RenderFillRect(m_renderer, &at);
}

/* Broken into lines at the width of a message. Gives the width used. */
int Reader::drawText(TTF_Font* font, const std::string& text, int ink, int x, int y)
{
    SDL_Surface* surface =
        TTF_RenderUTF8_Blended_Wrapped(font, text.c_str(), colour(ink), kMessage - 32);
    if (!surface)
        return 0;
    SDL_Texture* texture = SDL_CreateTextureFromSurface(m_renderer, surface);
    const int width = surface->w;
    const SDL_Rect to = {x, y, width, surface->h};
    SDL_RenderCopy(m_renderer, texture, nullptr, &to);
    SDL_DestroyTexture(texture);
    SDL_FreeSurface(surface);
    return width;
}

/* Whether the interface's font has them all. It has few scripts. */
bool Reader::hasLetters(const std::string& text)
{
    for (const char* at = text.c_str(); *at;)
    {
        const unsigned char c = *at++;
        Uint32 rune = c < 0x80 ? c : c < 0xe0 ? c & 0x1f : c < 0xf0 ? c & 0xf : c & 7;
        while ((*at & 0xc0) == 0x80)
            rune = rune << 6 | (*at++ & 0x3f);
        if (!TTF_GlyphIsProvided32(m_large, rune))
            return false;
    }
    return !text.empty();
}

std::string Reader::fit(TTF_Font* font, const std::string& text, int room)
{
    std::string kept = text, shown = text;
    int width = 0;
    TTF_SizeUTF8(font, shown.c_str(), &width, nullptr);
    while (width > room && !kept.empty())
    {
        while (kept.size() > 1 && (kept.back() & 0xc0) == 0x80)
            kept.pop_back();
        kept.pop_back();
        shown = kept + "...";
        TTF_SizeUTF8(font, shown.c_str(), &width, nullptr);
    }
    return shown;
}

/* How far one has read, in squares, and for a moment after a turn the page. */
void Reader::drawFooter(const Theme& theme)
{
    const Progress progress = m_book->progress();
    const int read = std::clamp(static_cast<int>(progress.part * kSquares + 0.999), 1, kSquares);
    const int top = kHeight - kFooter;
    char place[64];

    for (int i = 0; i < kSquares; ++i)
        fill(look::kEdge + i * look::kSquareStep, top + 5, look::kSquare, 8,
             i < read ? look::kOrange : theme.unread);
    if (!m_tagged)
        return;
    if (progress.pages >= 0)
        snprintf(place, sizeof(place), "%d / %d", progress.page + 1, progress.pages);
    else
        snprintf(place, sizeof(place), "%d%%", static_cast<int>(progress.part * 100 + 0.5));
    int width = 0;
    TTF_SizeUTF8(m_small, place, &width, nullptr);
    const int left = kWidth - look::kEdge - width - 16;
    fill(left - look::kGap, top, width + 16 + look::kGap, kTag, theme.paper);
    fill(left, top, width + 16, kTag, look::kOrange);
    drawText(m_small, place, look::kBack, left + 8, top - 1);
}

/* A frame of bone with its title on an orange bar. */
void Reader::drawMessage(const std::string& title, const std::string& text)
{
    constexpr int kLeft = (kWidth - kMessage) / 2, kTop = 68, kTall = 224, kBar = 52;

    fill(kLeft, kTop, kMessage, kTall, look::kBone);
    fill(kLeft + 2, kTop + 2, kMessage - 4, kTall - 4, look::kPanel);
    fill(kLeft, kTop, kMessage, kBar, look::kOrange);
    drawText(m_large, fit(m_large, hasLetters(title) ? title : "Reader", kMessage - 32),
             look::kBack, kLeft + 16, kTop + 7);
    drawText(m_text, text, look::kBone, kLeft + 16, kTop + kBar + 12);
}

void Reader::draw()
{
    const Theme theme = themeOf(m_config.readingStyle);
    const bool settings = m_gui.isFontMenuOpen();
    const bool page = m_shown && m_trouble.empty() && m_book->state() == Book::State::Open;
    const SDL_Color paper = colour(page && !settings ? theme.paper : look::kBack);

    SDL_SetRenderDrawColor(m_renderer, paper.r, paper.g, paper.b, 255);
    SDL_RenderClear(m_renderer);
    if (settings)
    {
        m_gui.newFrame();
        m_gui.render();
    }
    else if (!m_book)
        drawMessage("Reader", "No book is open.\n\nPick a book in Apps, and it opens here.");
    else if (m_book->state() == Book::State::Failed)
        drawMessage(m_title, m_book->failure());
    else if (!m_shown)
    {
        if (SDL_GetTicks() - m_startedAt >= kSlowMs)
            drawMessage(m_title, "Opening...");
    }
    else
    {
        if (page)
        {
            const SDL_Rect to = {0, 0, kWidth, kHeight - kFooter};
            SDL_RenderCopy(m_renderer, m_page, nullptr, &to);
        }
        else
            drawMessage(m_title, m_trouble);
        drawFooter(page ? theme : themeOf(ReadingStyle::Cassette));
    }
    SDL_RenderPresent(m_renderer);
    m_dirty = false;
}

/* The milliseconds until something is to be done without an event, or -1. */
int Reader::nextTime()
{
    const Uint32 now = SDL_GetTicks();
    int wait = -1;
    auto until = [&](Uint32 since, Uint32 after) {
        const int left = std::max(0, static_cast<int>(since + after - now));
        wait = wait < 0 ? left : std::min(wait, left);
    };

    if (m_held && reading())
        until(m_heldSince, kHoldMs);
    if (m_unsaved)
        until(m_turnedAt, kSaveMs);
    if (m_tagged && m_visible)
        until(m_taggedAt, kTagMs);
    if (m_book && !m_shown && m_book->state() == Book::State::Opening &&
        now - m_startedAt < kSlowMs)
        until(m_startedAt, kSlowMs);
    return wait;
}

void Reader::run()
{
    SDL_Event event;

    for (;;)
    {
        if (m_visible && m_dirty)
            draw();
        const int wait = nextTime();
        const bool opening = m_book && !m_shown;
        if (wait < 0 ? SDL_WaitEvent(&event) : SDL_WaitEventTimeout(&event, wait))
            do
                handle(event);
            while (SDL_PollEvent(&event));
        else if (opening)
            m_dirty = true;

        const Uint32 now = SDL_GetTicks();
        if (m_tagged && now - m_taggedAt >= kTagMs)
        {
            m_tagged = false;
            m_dirty = true;
        }
        if (m_held && reading() && now - m_heldSince >= kHoldMs)
        {
            m_held = false;
            openSettings();
        }
        if (m_unsaved && now - m_turnedAt >= kSaveMs && !m_book->busy())
            save();
        else if (m_unsaved && now - m_turnedAt >= kSaveMs)
            m_turnedAt = now; /* the page is still being made */
    }
}
} // namespace

int main(int, char**)
{
    static Reader reader;

    if (!reader.start())
    {
        fprintf(stderr, "Reader can't start: %s\n", SDL_GetError());
        return 1;
    }
    reader.run();
}
