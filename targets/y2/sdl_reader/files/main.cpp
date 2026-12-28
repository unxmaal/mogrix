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
constexpr int kFooter = 22;             /* under the page: title and number */
constexpr int kEdge = 16;               /* beside the text */
constexpr Uint32 kHoldMs = 500;         /* Select, for the settings */
constexpr Uint32 kSaveMs = 1500;        /* after the last turned page */
constexpr Uint32 kSlowMs = 400;         /* before it says that it is opening */

struct Theme
{
    int paper, ink;
};

/* The colours that OptionsManager::generateCSS gives to text. */
Theme themeOf(ReadingStyle style)
{
    switch (style)
    {
    case ReadingStyle::Sepia:
        return {0xf4ecd8, 0x5c4a3a};
    case ReadingStyle::DarkMode:
        return {0x1e1e1e, 0xd4d4d4};
    case ReadingStyle::PaperTexture:
        return {0xfaf8f3, 0x2c2c2c};
    case ReadingStyle::SoftGray:
        return {0xe8e8e8, 0x333333};
    case ReadingStyle::NightMode:
        return {0x0d0d0d, 0xc9c9c9};
    default:
        return {0xffffff, 0x000000};
    }
}

SDL_Color colour(int rgb)
{
    return {static_cast<Uint8>(rgb >> 16), static_cast<Uint8>(rgb >> 8),
            static_cast<Uint8>(rgb), 255};
}

/* Between the two, for what is less important than the text. */
SDL_Color between(const Theme& theme)
{
    const SDL_Color a = colour(theme.paper), b = colour(theme.ink);
    auto mix = [](int from, int to) { return static_cast<Uint8>((from * 20 + to * 80) / 100); };
    return {mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), 255};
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
    void drawMessage(const std::string& title, const std::string& text,
                     const Theme& theme);
    int drawText(TTF_Font* font, const std::string& text, SDL_Color ink, int x,
                 int y, int width, bool right = false);

    SDL_Window* m_window = nullptr;
    SDL_Renderer* m_renderer = nullptr;
    SDL_Texture* m_page = nullptr;
    TTF_Font* m_small = nullptr;
    TTF_Font* m_large = nullptr;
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
};

bool Reader::start()
{
    const char* appDir = getenv("MOGRIX_APP_DIR");
    const std::string font =
        std::string(appDir ? appDir : ".") + "/share/reader/fonts/Inter.ttf";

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
    m_small = TTF_OpenFont(font.c_str(), 14);
    m_large = TTF_OpenFont(font.c_str(), 20);
    if (!m_page || !m_small || !m_large)
        return false;
    TTF_SetFontWrappedAlign(m_large, TTF_WRAPPED_ALIGN_CENTER);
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
    char extra[600];
    auto size = [this](double factor) { return static_cast<int>(m_config.fontSize * factor + 0.5); };

    snprintf(extra, sizeof(extra),
             "\n@page { margin: 8pt %dpt 0pt %dpt !important; }\n"
             "body { margin: 0 !important; padding: 0 !important; }\n"
             "* { line-height: 1.25 !important; }\n"
             "h1 { font-size: %dpt !important; line-height: 1.2 !important; }\n"
             "h2 { font-size: %dpt !important; line-height: 1.2 !important; }\n"
             "h3 { font-size: %dpt !important; line-height: 1.2 !important; }\n"
             "sup, sub { font-size: %dpt !important; line-height: 1 !important; }\n",
             kEdge, kEdge, size(1.5), size(1.3), size(1.15), size(0.7));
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

int Reader::drawText(TTF_Font* font, const std::string& text, SDL_Color ink,
                     int x, int y, int width, bool right)
{
    SDL_Surface* surface = text.empty() ? nullptr : TTF_RenderUTF8_Blended(font, text.c_str(), ink);
    if (!surface)
        return 0;
    SDL_Texture* texture = SDL_CreateTextureFromSurface(m_renderer, surface);
    const int shown = std::min(width, surface->w);
    const SDL_Rect from = {0, 0, shown, surface->h};
    const SDL_Rect to = {right ? x + width - shown : x, y, shown, surface->h};
    SDL_RenderCopy(m_renderer, texture, &from, &to);
    SDL_DestroyTexture(texture);
    SDL_FreeSurface(surface);
    return shown;
}

void Reader::drawFooter(const Theme& theme)
{
    const Progress progress = m_book->progress();
    const SDL_Color ink = between(theme);
    const int y = kHeight - kFooter + 1;
    char place[64];

    if (progress.pages >= 0)
        snprintf(place, sizeof(place), "%d / %d", progress.page + 1, progress.pages);
    else
        snprintf(place, sizeof(place), "%d%%", static_cast<int>(progress.part * 100 + 0.5));
    const int used = drawText(m_small, place, ink, kEdge, y, kWidth - 2 * kEdge, true);

    /* A title in letters that this font has none of would be a row of boxes. */
    for (const char* at = m_title.c_str(); *at;)
    {
        const Uint32 rune = [&at] {
            const unsigned char c = *at++;
            Uint32 value = c < 0x80 ? c : c < 0xe0 ? c & 0x1f : c < 0xf0 ? c & 0xf : c & 7;
            while ((*at & 0xc0) == 0x80)
                value = value << 6 | (*at++ & 0x3f);
            return value;
        }();
        if (!TTF_GlyphIsProvided32(m_small, rune))
            return;
    }
    std::string title = m_title;
    const int room = kWidth - 2 * kEdge - used - 16;
    int width = 0;
    TTF_SizeUTF8(m_small, title.c_str(), &width, nullptr);
    while (width > room && !title.empty())
    {
        while (!title.empty() && (title.back() & 0xc0) == 0x80)
            title.pop_back();
        if (!title.empty())
            title.pop_back();
        TTF_SizeUTF8(m_small, (title + "\u2026").c_str(), &width, nullptr);
        if (width <= room)
            title += "\u2026";
    }
    drawText(m_small, title, ink, kEdge, y, room);
}

void Reader::drawMessage(const std::string& title, const std::string& text,
                         const Theme& theme)
{
    SDL_Surface* surface =
        TTF_RenderUTF8_Blended_Wrapped(m_large, text.c_str(), colour(theme.ink), kWidth - 80);
    if (surface)
    {
        SDL_Texture* texture = SDL_CreateTextureFromSurface(m_renderer, surface);
        const SDL_Rect to = {(kWidth - surface->w) / 2, (kHeight - surface->h) / 2,
                             surface->w, surface->h};
        SDL_RenderCopy(m_renderer, texture, nullptr, &to);
        SDL_DestroyTexture(texture);
        SDL_FreeSurface(surface);
    }
    drawText(m_small, title, between(theme), kEdge, 12, kWidth - 2 * kEdge);
}

void Reader::draw()
{
    const Theme theme = themeOf(m_config.readingStyle);
    const SDL_Color paper = colour(theme.paper);
    /* The settings are laid out twice: what a key changes in the first round
       is seen in all of the second. */
    const int rounds = m_gui.isFontMenuOpen() ? 2 : 1;

    for (int round = 0; round < rounds; ++round)
    {
        SDL_SetRenderDrawColor(m_renderer, paper.r, paper.g, paper.b, 255);
        SDL_RenderClear(m_renderer);
        if (m_gui.isFontMenuOpen())
        {
            m_gui.newFrame();
            m_gui.render();
        }
        else if (!m_book)
            drawMessage("Reader", "No book is open.\n\nPick a book in Apps, "
                                  "and it opens here.", theme);
        else if (m_book->state() == Book::State::Failed)
            drawMessage(m_title, m_book->failure(), theme);
        else if (!m_shown)
        {
            if (SDL_GetTicks() - m_startedAt >= kSlowMs)
                drawMessage(m_title, "Opening\u2026", theme);
        }
        else
        {
            if (m_trouble.empty())
            {
                const SDL_Rect to = {0, 0, kWidth, kHeight - kFooter};
                SDL_RenderCopy(m_renderer, m_page, nullptr, &to);
            }
            else
                drawMessage("", m_trouble, theme);
            drawFooter(theme);
        }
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
