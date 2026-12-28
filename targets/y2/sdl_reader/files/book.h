/* The open book. One thread of its own does all work with MuPDF: opening,
   laying out, drawing and counting pages. The caller only leaves wishes and
   takes pictures, and never waits, so that a large book or a slow card cannot
   hold up the window. Part of the mogrix port of SDL Reader; AGPL-3.0. */
#ifndef MOGRIX_BOOK_H
#define MOGRIX_BOOK_H

#include <condition_variable>
#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

/* How the text is to look. */
struct Look
{
    std::string css;
    int size = 20; /* of the letters, in pixels */
    /* The colours of paper and ink, 0xRRGGBB, for what CSS does not reach:
       the edges of a page, and a PDF. */
    int paper = 0xffffff, ink = 0x000000;
    /* Asked for the program's own fonts by MuPDF. */
    std::function<void(void*)> installFonts;
};

/* A place that is still right after a change of font, or a restart. */
struct Place
{
    int64_t mark = 0; /* MuPDF's bookmark; in a PDF, the page */
    double down = 0;  /* in a PDF, how far down the page, 0 to 1 */
    /* The pages of each chapter, as counted for the look with this sum. They
       are kept so that a book is not counted each time it is opened. */
    uint32_t countedFor = 0;
    std::vector<int> pages;
};

struct Picture
{
    int width = 0, height = 0;
    std::vector<uint8_t> rgba;
    int chapter = 0, page = 0; /* in that chapter */
    std::string start;         /* its words, if asked for */
    std::string trouble;       /* shown instead of a page that is damaged */
};

struct Progress
{
    int page = -1;  /* from 0 in the whole book, or -1 if not known yet */
    int pages = -1; /* likewise */
    double part = 0; /* how far through the book, 0 to 1 */
};

class Book
{
public:
    enum class State { Opening, Open, Failed };

    /* `wake` is called, from the other thread, whenever there is news. */
    Book(int fd, std::string name, Place place, Look look, int width,
         int height, bool wantStart, std::function<void()> wake);

    void setLook(const Look& look);
    void turn(int pages);  /* forward or back; may be asked for at any speed */
    void go(double part);  /* 0 to 1 */
    void rest(bool resting); /* no work that nobody waits for */

    State state();
    std::string failure();  /* why State::Failed, for the reader to see */
    bool busy();            /* a wish is not yet answered by a picture */
    Progress progress();
    /* The newest picture, if there is one that was not taken yet. */
    std::unique_ptr<Picture> take();
    /* Up to date with the counting too. */
    Place place();

private:
    struct Work; /* what only the thread touches */

    void run();
    void fail(const std::string& why);

    const int m_fd;
    const std::string m_name;
    const int m_width, m_height;
    const bool m_wantStart;
    const std::function<void()> m_wake;

    std::mutex m_lock;
    std::condition_variable m_wished;
    /* The wishes. */
    Look m_look;
    bool m_newLook = true;
    int m_turn = 0;
    double m_go = -1;
    bool m_resting = false;
    /* The answers. */
    State m_state = State::Opening;
    std::string m_failure;
    bool m_busy = true;
    Progress m_progress;
    std::unique_ptr<Picture> m_picture;
    Place m_place;

    Work* const m_work;
};

#endif
